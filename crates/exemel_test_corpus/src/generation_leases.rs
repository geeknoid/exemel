use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use fs2::FileExt as _;

pub(super) const PREFIX: &str = "unpacked-sha256-";
static READERS: OnceLock<Mutex<BTreeMap<PathBuf, File>>> = OnceLock::new();

pub(super) fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn lease(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.join(".lease"))
}

/// The shared-lease registry. Nothing panics while holding its lock, so a poisoned registry
/// still holds a consistent map.
fn readers() -> MutexGuard<'static, BTreeMap<PathBuf, File>> {
    READERS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn pin(path: &Path) -> io::Result<()> {
    let path = path.canonicalize()?;
    let mut readers = readers();
    if readers.contains_key(&path) {
        return Ok(());
    }
    let file = lease(&path)?;
    fs2::FileExt::lock_shared(&file)?;
    readers.insert(path, file);
    Ok(())
}

pub(super) fn try_remove(path: &Path) -> io::Result<bool> {
    let identity = path.canonicalize()?;
    if readers().contains_key(&identity) {
        return Ok(false);
    }
    let file = lease(path)?;
    if !acquired(file.try_lock_exclusive())? {
        return Ok(false);
    }
    drop(file);
    fs::remove_dir_all(path)?;
    Ok(true)
}

/// Whether a non-blocking lock attempt took the lock: `false` when another holder has it, and
/// the error of any other failure.
fn acquired(attempt: io::Result<()>) -> io::Result<bool> {
    match attempt {
        Ok(()) => Ok(true),
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

pub(super) fn reclaim(base: &Path, current: &Path) -> io::Result<()> {
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(suffix) = name.strip_prefix(PREFIX) else {
            continue;
        };
        let staging = suffix.ends_with(".staging");
        let digest = suffix.strip_suffix(".staging").unwrap_or(suffix);
        if !valid_digest(digest) || !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        if path == current {
            continue;
        }
        if staging {
            fs::remove_dir_all(&path)?;
            continue;
        }
        let stamp = match fs::read_to_string(path.join(".stamp")) {
            Ok(stamp) => stamp,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if stamp != digest {
            continue;
        }
        try_remove(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::acquired;
    use std::io;

    #[test]
    fn only_contention_means_the_lock_is_held_elsewhere() {
        assert!(acquired(Ok(())).expect("taken"));
        assert!(!acquired(Err(fs2::lock_contended_error())).expect("contended"));
        let error = acquired(Err(io::Error::from_raw_os_error(9))).expect_err("other failure");
        assert_eq!(error.raw_os_error(), Some(9));
    }
}
