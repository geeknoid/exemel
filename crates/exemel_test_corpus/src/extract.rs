//! Lazily unpacks a vendored conformance-suite archive into a working directory.

use std::env;
use std::ffi::OsString;

use std::fs;
use std::io;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use fs2::FileExt as _;
use sha2::{Digest as _, Sha256};

use crate::Suite;
use crate::fixtures::corpus_root;
use crate::generation_leases;

/// Ensure the suite's data is unpacked and return the path to its extracted tree.
///
/// Returns `None` if the suite is unavailable (a vendored archive is missing, or OASIS has not been
/// fetched) — callers treat `None` as "skip this conformance run".
///
/// # Panics
/// If `EXEMEL_REQUIRE_CORPUS` is set and the suite is unavailable.
///
/// For a vendored suite this decompresses `crates/exemel_test_corpus/corpus/<suite>/<suite>.tar.zst` into
/// a content-keyed `crates/exemel_test_corpus/corpus/<suite>/unpacked-sha256-<digest>/` tree on first use.
/// Shared leases keep returned paths valid for the calling process. Unused content generations are
/// reclaimed under the extraction lock. Existing legacy trees stay untouched. For OASIS it returns
/// the fetched `unpacked/` tree when present.
#[must_use]
pub fn ensure(suite: Suite) -> Option<PathBuf> {
    ensure_with_policy(suite, &corpus_root(), require_corpora())
}

/// [`ensure`] with its two ambient inputs — the corpus root and the requirement policy — passed
/// explicitly, so the requirement can be tested without setting a process-wide environment
/// variable from a parallel test harness.
fn ensure_with_policy(suite: Suite, root: &Path, require: bool) -> Option<PathBuf> {
    let (found, diagnostic) = match ensure_in_root_with_diagnostics(suite, root) {
        Ok(found) => (found, None),
        Err(diagnostic) => (None, Some(diagnostic)),
    };
    assert!(
        !(found.is_none() && require),
        "{suite:?} is unavailable, but EXEMEL_REQUIRE_CORPUS is set.{detail}\n\
             \n\
             {how}\n\
             \n\
             Skipping is deliberately not an option here. A conformance oracle that skips passes \
             identically before and after a regression, so where the corpus is supposed to be \
             present its absence must be an error rather than a quiet note on stderr.",
        detail = diagnostic
            .as_deref()
            .map_or_else(String::new, |message| format!("\n\n{message}")),
        how = if suite.is_vendored() {
            format!(
                "This suite is vendored as crates/exemel_test_corpus/corpus/{dir}/{dir}.tar.zst via Git LFS. If the \
                 file is a ~130-byte text blob beginning \"version \
                 https://git-lfs.github.com/spec/v1\", the LFS content was never pulled and the \
                 archive is a pointer, not an archive: run `git lfs pull`, or check out with \
                 `actions/checkout` and `lfs: true`.",
                dir = suite.dir_name()
            )
        } else {
            format!(
                "This suite is fetched rather than vendored, because its license grants \
                 redistribution to OASIS only. Run `crates/exemel_test_corpus/corpus/{dir}/fetch.sh`, which downloads a \
                 Wayback-pinned archive and verifies its SHA-256. In CI this is a job step; if you \
                 are seeing this there, the fetch step failed or was removed.",
                dir = suite.dir_name()
            )
        }
    );
    found
}

/// Whether a missing vendored corpus must fail the run rather than skip it.
///
/// Off by default, so a contributor without Git LFS still gets a usable `cargo test`. CI sets it,
/// because there the corpora are supposed to be present and a skip is indistinguishable from a
/// pass.
///
/// This also applies to OASIS, whose license requires fetching it from a pinned Wayback capture
/// rather than vendoring it.
fn require_corpora() -> bool {
    require_corpora_from(env::var_os("EXEMEL_REQUIRE_CORPUS"))
}

fn require_corpora_from(value: Option<OsString>) -> bool {
    value.is_some_and(|v| v != "0")
}

#[cfg(test)]
fn ensure_in_root(suite: Suite, root: &Path) -> Option<PathBuf> {
    ensure_in_root_with_diagnostics(suite, root).ok().flatten()
}

fn ensure_in_root_with_diagnostics(suite: Suite, root: &Path) -> Result<Option<PathBuf>, String> {
    let base = root.join(suite.dir_name());
    if !suite.is_vendored() {
        let unpacked = base.join("unpacked");
        let current = unpacked.join("current");
        match fs::symlink_metadata(&current) {
            Ok(_) => match current.canonicalize() {
                Ok(tree) if tree.join("testsuite/TESTS/catalog.xml").is_file() => {
                    return Ok(Some(tree));
                }
                result => {
                    return Err(format!(
                        "exemel_test_corpus: unusable OASIS publication {}: {result:?}",
                        current.display()
                    ));
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "exemel_test_corpus: cannot inspect {}: {error}",
                    current.display()
                ));
            }
        }
        let tree = unpacked.join(suite.dir_name());
        return Ok(tree
            .join("testsuite/TESTS/catalog.xml")
            .is_file()
            .then_some(tree));
    }

    let archive = base.join(format!("{}.tar.zst", suite.dir_name()));
    if !archive.is_file() {
        return Ok(None);
    }

    match ensure_vendored(&archive, &base, suite.dir_name()) {
        Ok(tree) => Ok(Some(tree)),
        Err(e) => Err(format!(
            "exemel_test_corpus: failed to unpack {} ({e}); the {} conformance run will be skipped",
            archive.display(),
            suite.dir_name(),
        )),
    }
}

fn ensure_vendored(archive: &Path, base: &Path, suite: &str) -> io::Result<PathBuf> {
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(base.join(".extract.lock"))?;
    lock.lock_exclusive()?;
    #[cfg(test)]
    tests::pause_after_lock_acquisition()?;
    let mut file = fs::File::open(archive)?;
    let fingerprint = file_fingerprint(&file)?;
    let cache = base.join(".archive.sha256");
    let digest = if let Some(digest) = cached_digest(&cache, &fingerprint)? {
        digest
    } else {
        let digest = content_digest(&mut file)?;
        #[cfg(test)]
        tests::reach("hashed");
        if file_fingerprint(&file)? != fingerprint {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "corpus archive changed during hashing",
            ));
        }
        write_digest_cache(&cache, &fingerprint, &digest)?;
        digest
    };
    let dest = base.join(format!("{}{digest}", generation_leases::PREFIX));
    extract_file_if_stale(file, &dest, &digest, &fingerprint)?;
    let tree = dest.join(suite);
    if !fs::symlink_metadata(&tree)?.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "corpus archive has no real suite directory",
        ));
    }
    generation_leases::pin(&dest)?;
    generation_leases::reclaim(base, &dest)?;
    Ok(tree)
}

/// Metadata used only to invalidate the cached content digest.
#[cfg(test)]
fn archive_fingerprint(archive: &Path) -> io::Result<String> {
    metadata_fingerprint(&fs::metadata(archive)?)
}

fn metadata_fingerprint(meta: &fs::Metadata) -> io::Result<String> {
    let mtime = meta.modified()?;
    let mtime = match mtime.duration_since(UNIX_EPOCH) {
        Ok(duration) => format!("after-{}", duration.as_nanos()),
        Err(error) => format!("before-{}", error.duration().as_nanos()),
    };
    Ok(format!("{}-{}", meta.len(), mtime))
}

fn file_fingerprint(file: &fs::File) -> io::Result<String> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as _;

    let meta = file.metadata()?;
    let fingerprint = metadata_fingerprint(&meta)?;
    #[cfg(unix)]
    let fingerprint = format!("{fingerprint}-{}-{}", meta.dev(), meta.ino());
    #[cfg(not(unix))]
    let _ = meta;
    Ok(fingerprint)
}

fn content_digest(file: &mut (impl io::Read + io::Seek)) -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    #[cfg(test)]
    tests::record_digest();
    let mut digest = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(bytes) => digest.update(&buffer[..bytes]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    file.rewind()?;
    let mut text = String::with_capacity(64);
    for &byte in &digest.finalize() {
        text.push(char::from(HEX[usize::from(byte >> 4)]));
        text.push(char::from(HEX[usize::from(byte & 15)]));
    }
    Ok(text)
}

fn cached_digest(cache: &Path, fingerprint: &str) -> io::Result<Option<String>> {
    let text = match fs::read_to_string(cache) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some((metadata, digest)) = text.split_once('\n') else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid corpus digest cache",
        ));
    };
    if metadata != fingerprint {
        return Ok(None);
    }
    if !generation_leases::valid_digest(digest) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid cached corpus digest",
        ));
    }
    Ok(Some(digest.to_owned()))
}

fn write_digest_cache(cache: &Path, fingerprint: &str, digest: &str) -> io::Result<()> {
    let temporary = cache.with_extension("sha256.tmp");
    match fs::remove_file(&temporary) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = fs::File::options()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    file.write_all(format!("{fingerprint}\n{digest}").as_bytes())?;
    file.flush()?;
    drop(file);
    fs::rename(temporary, cache)
}

/// Decompress `archive` into its versioned destination. The caller holds the inter-process lock;
/// no published destination is removed or replaced while readers may still hold its path.
#[cfg(test)]
fn extract_if_stale(archive: &Path, dest: &Path) -> io::Result<()> {
    let mut file = fs::File::open(archive)?;
    let version = file_fingerprint(&file)?;
    let fingerprint = content_digest(&mut file)?;
    extract_file_if_stale(file, dest, &fingerprint, &version)
}

fn extract_file_if_stale(
    file: fs::File,
    dest: &Path,
    fingerprint: &str,
    version: &str,
) -> io::Result<()> {
    if file_fingerprint(&file)? != version {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "corpus archive changed before extraction",
        ));
    }
    let exists = match fs::symlink_metadata(dest) {
        Ok(metadata) if metadata.file_type().is_dir() => true,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "corpus generation is not a real directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    let stamp = dest.join(".stamp");
    match fs::read_to_string(&stamp) {
        Ok(stored) if stored == fingerprint => return Ok(()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "published corpus has an unexpected stamp: {}",
                    dest.display()
                ),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    // Recover only an incomplete destination; a stamped tree is immutable after publication.
    if exists && !generation_leases::try_remove(dest)? {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "incomplete corpus generation is still in use",
        ));
    }
    let staging = dest.with_extension("staging");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;

    let observation = file.try_clone()?;
    let result = (|| {
        let decoder = zstd::stream::read::Decoder::new(io::BufReader::new(file))?;
        let mut tar = tar::Archive::new(decoder);
        tar.set_preserve_permissions(false);
        tar.unpack(&staging)?;
        #[cfg(test)]
        tests::reach("unpacked");
        if file_fingerprint(&observation)? != version {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "corpus archive changed during extraction",
            ));
        }
        fs::write(staging.join(".stamp"), fingerprint)
    })();
    if let Err(e) = result {
        return Err(cleanup_failed_extraction(e, &staging));
    }
    fs::rename(&staging, dest)?;
    Ok(())
}

fn cleanup_failed_extraction(error: io::Error, staging: &Path) -> io::Error {
    if let Err(cleanup) = fs::remove_dir_all(staging) {
        return io::Error::new(
            error.kind(),
            format!(
                "{error}; failed to remove staging {}: {cleanup}",
                staging.display()
            ),
        );
    }
    error
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::{
        archive_fingerprint, cleanup_failed_extraction, content_digest, corpus_root,
        ensure_in_root, ensure_with_policy, extract_if_stale, require_corpora_from,
    };
    use crate::Suite;
    use std::cell::Cell;
    use std::cell::RefCell;
    use std::env;
    use std::fs;
    use std::io::{self, Read as _, Write as _};
    #[cfg(unix)]
    use std::iter;
    use std::net::{TcpListener, TcpStream};
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::process::{self, Command};
    use std::thread;
    use std::time::UNIX_EPOCH;
    use std::time::{Duration, Instant};

    type Hook = (&'static str, Box<dyn FnOnce()>);

    std::thread_local! {
        static DIGESTS: Cell<usize> = const { Cell::new(0) };
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(super) fn record_digest() {
        DIGESTS.with(|value| value.set(value.get() + 1));
    }

    /// Runs the hook that a test installed for `stage`, once.
    pub(super) fn reach(stage: &str) {
        if let Some((_, hook)) = HOOK.with(|hook| hook.borrow_mut().take_if(|(at, _)| *at == stage))
        {
            hook();
        }
    }

    pub(super) fn pause_after_lock_acquisition() -> io::Result<()> {
        let Some(address) = env::var_os("EXEMEL_CORPUS_LOCK_RENDEZVOUS") else {
            return Ok(());
        };
        rendezvous(address.to_str().unwrap())
    }

    fn rendezvous(address: &str) -> io::Result<()> {
        let mut connection = TcpStream::connect(address)?;
        connection.set_read_timeout(Some(Duration::from_secs(30)))?;
        connection.set_write_timeout(Some(Duration::from_secs(30)))?;
        connection.write_all(&[1])?;
        let mut release = [0];
        connection.read_exact(&mut release)?;
        if release != [2] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected extraction-lock release signal",
            ));
        }
        Ok(())
    }

    struct ChildGuard(process::Child);

    impl ChildGuard {
        fn wait(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    assert!(status.success(), "extraction child failed: {status}");
                    return;
                }
                assert!(Instant::now() < deadline, "extraction child timed out");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[expect(
        clippy::panic,
        reason = "test rendezvous must report unexpected socket errors"
    )]
    fn accept_child(listener: &TcpListener, child: &mut ChildGuard) -> TcpStream {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match listener.accept() {
                Ok((connection, _)) => return connection,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    assert!(
                        child.0.try_wait().unwrap().is_none(),
                        "child exited before rendezvous"
                    );
                    assert!(Instant::now() < deadline, "lock rendezvous timed out");
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("lock rendezvous failed: {error}"),
            }
        }
    }

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".test-output")
                .join(format!("{name}-{}", process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_archive(path: &Path, arcname: &str) {
        write_archive_data(path, arcname, b"hello");
    }

    fn write_archive_data(path: &Path, arcname: &str, bytes: &[u8]) {
        write_archive_entry(path, &format!("{arcname}/file.txt"), bytes);
    }

    fn write_archive_entry(path: &Path, entry: &str, bytes: &[u8]) {
        let file = fs::File::create(path).unwrap();
        let encoder = zstd::stream::write::Encoder::new(file, 1)
            .unwrap()
            .auto_finish();
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, entry, bytes).unwrap();
        tar.finish().unwrap();
    }

    fn archive_version(path: &Path, version: u64) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(version)))
            .unwrap();
    }

    fn content_generations(base: &Path) -> Vec<PathBuf> {
        fs::read_dir(base)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| {
                entry.file_type().unwrap().is_dir()
                    && entry
                        .file_name()
                        .to_str()
                        .and_then(|name| name.strip_prefix(crate::generation_leases::PREFIX))
                        .is_some_and(crate::generation_leases::valid_digest)
            })
            .map(|entry| entry.path())
            .collect()
    }

    #[test]
    fn metadata_only_changes_reuse_content_and_unchanged_metadata_reuses_the_digest() {
        let scratch = Scratch::new("content-digest-cache");
        let base = scratch.path.join("merlin");
        fs::create_dir_all(&base).unwrap();
        let archive = base.join("merlin.tar.zst");
        write_archive(&archive, "merlin");
        archive_version(&archive, 1);
        let before = DIGESTS.with(Cell::get);
        let first = ensure_in_root(Suite::Merlin, &scratch.path).unwrap();
        let cache = fs::read_to_string(base.join(".archive.sha256")).unwrap();
        assert_eq!(DIGESTS.with(Cell::get), before + 1);
        let sentinel = first.join("keep.txt");
        fs::write(&sentinel, "published data").unwrap();
        assert_eq!(
            ensure_in_root(Suite::Merlin, &scratch.path),
            Some(first.clone())
        );
        assert_eq!(DIGESTS.with(Cell::get), before + 1);
        archive_version(&archive, 2);
        assert_eq!(ensure_in_root(Suite::Merlin, &scratch.path), Some(first));
        assert_eq!(DIGESTS.with(Cell::get), before + 2);
        assert_eq!(fs::read_to_string(sentinel).unwrap(), "published data");
        let refreshed = fs::read_to_string(base.join(".archive.sha256")).unwrap();
        assert_ne!(cache, refreshed);
        assert_eq!(
            cache.split_once('\n').unwrap().1,
            refreshed.split_once('\n').unwrap().1
        );
        assert_eq!(content_generations(&base).len(), 1);
    }

    #[test]
    fn relative_generation_roots_keep_distinct_leases_after_changing_directory() {
        let name = format!("unpacked-sha256-{}", "c".repeat(64));
        if let Some(root) = env::var_os("EXEMEL_CORPUS_RELATIVE_LEASE_ROOT") {
            env::set_current_dir(Path::new(&root).join("a")).unwrap();
            crate::generation_leases::pin(Path::new(&name)).unwrap();
            env::set_current_dir(Path::new(&root).join("b")).unwrap();
            crate::generation_leases::pin(Path::new(&name)).unwrap();
            rendezvous(&env::var("EXEMEL_CORPUS_RELATIVE_LEASE_RENDEZVOUS").unwrap()).unwrap();
            return;
        }
        let scratch = Scratch::new("content-generation-relative-roots");
        let first = scratch.path.join("a").join(&name);
        let second = scratch.path.join("b").join(&name);
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut reader = ChildGuard(
            Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "extract::tests::relative_generation_roots_keep_distinct_leases_after_changing_directory",
                    "--nocapture",
                ])
                .env("EXEMEL_CORPUS_RELATIVE_LEASE_ROOT", &scratch.path)
                .env(
                    "EXEMEL_CORPUS_RELATIVE_LEASE_RENDEZVOUS",
                    listener.local_addr().unwrap().to_string(),
                )
                .spawn()
                .unwrap(),
        );
        let mut connection = accept_child(&listener, &mut reader);
        connection
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        connection
            .set_write_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut ready = [0];
        connection.read_exact(&mut ready).unwrap();
        assert_eq!(ready, [1]);
        assert!(!crate::generation_leases::try_remove(&first).unwrap());
        assert!(!crate::generation_leases::try_remove(&second).unwrap());
        connection.write_all(&[2]).unwrap();
        reader.wait();
    }

    #[test]
    fn active_generation_readers_pin_old_paths_and_two_refreshes_reclaim_unused_trees() {
        if let Some(root) = env::var_os("EXEMEL_CORPUS_LEASE_ROOT") {
            let tree = ensure_in_root(Suite::Merlin, Path::new(&root)).unwrap();
            assert_eq!(
                fs::read_to_string(tree.join("file.txt")).unwrap(),
                env::var("EXEMEL_CORPUS_LEASE_EXPECTED").unwrap()
            );
            if let Ok(address) = env::var("EXEMEL_CORPUS_LEASE_RENDEZVOUS") {
                rendezvous(&address).unwrap();
            }
            return;
        }
        let scratch = Scratch::new("content-generation-readers");
        let base = scratch.path.join("merlin");
        fs::create_dir_all(&base).unwrap();
        let legacy = base.join("unpacked-legacy");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join(".stamp"), "legacy").unwrap();
        let unknown = base.join("unpacked-sha256-not-a-digest");
        fs::create_dir(&unknown).unwrap();
        let staging = base.join(format!(
            "{}{}.staging",
            crate::generation_leases::PREFIX,
            "a".repeat(64)
        ));
        fs::create_dir(&staging).unwrap();
        #[cfg(unix)]
        let outside = {
            let path = scratch.path.join("outside");
            fs::create_dir(&path).unwrap();
            fs::write(path.join("keep"), "outside").unwrap();
            symlink(
                &path,
                base.join(format!(
                    "{}{}",
                    crate::generation_leases::PREFIX,
                    "b".repeat(64)
                )),
            )
            .unwrap();
            path
        };
        let spawn = |expected: &str, hold: Option<String>| {
            let mut command = Command::new(env::current_exe().unwrap());
            command.args(["--exact",
                "extract::tests::active_generation_readers_pin_old_paths_and_two_refreshes_reclaim_unused_trees",
                "--nocapture"])
                .env("EXEMEL_CORPUS_LEASE_ROOT", &scratch.path)
                .env("EXEMEL_CORPUS_LEASE_EXPECTED", expected);
            if let Some(address) = hold {
                command.env("EXEMEL_CORPUS_LEASE_RENDEZVOUS", address);
            } else {
                command.env_remove("EXEMEL_CORPUS_LEASE_RENDEZVOUS");
            }
            ChildGuard(command.spawn().unwrap())
        };
        let archive = base.join("merlin.tar.zst");
        write_archive_data(&archive, "merlin", b"one");
        archive_version(&archive, 1);
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut reader = spawn("one", Some(listener.local_addr().unwrap().to_string()));
        let mut connection = accept_child(&listener, &mut reader);
        connection
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        connection
            .set_write_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut ready = [0];
        connection.read_exact(&mut ready).unwrap();
        assert_eq!(ready, [1]);
        let first = content_generations(&base).pop().unwrap();
        write_archive_data(&archive, "merlin", b"two");
        archive_version(&archive, 2);
        spawn("two", None).wait();
        assert_eq!(content_generations(&base).len(), 2);
        assert_eq!(
            fs::read_to_string(first.join("merlin/file.txt")).unwrap(),
            "one"
        );
        connection.write_all(&[2]).unwrap();
        reader.wait();
        write_archive_data(&archive, "merlin", b"three");
        archive_version(&archive, 3);
        spawn("three", None).wait();
        assert_eq!(content_generations(&base).len(), 1);
        assert!(!first.exists());
        assert!(!staging.exists());
        assert!(legacy.join(".stamp").is_file());
        assert!(unknown.is_dir());
        #[cfg(unix)]
        assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "outside");
    }

    #[test]
    fn changed_archive_version_is_rejected_before_publication() {
        let scratch = Scratch::new("changed-archive-version");
        let archive = scratch.path.join("suite.tar.zst");
        write_archive_data(&archive, "suite", b"one");
        archive_version(&archive, 1);
        let mut file = fs::File::open(&archive).unwrap();
        let version = super::file_fingerprint(&file).unwrap();
        let digest = content_digest(&mut file).unwrap();
        archive_version(&archive, 2);
        let destination = scratch.path.join("destination");
        let error =
            super::extract_file_if_stale(file, &destination, &digest, &version).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(!destination.exists());
    }

    #[test]
    fn archive_changes_while_hashing_or_extracting_abort_before_publication() {
        for (stage, message) in [
            ("hashed", "corpus archive changed during hashing"),
            ("unpacked", "corpus archive changed during extraction"),
        ] {
            let scratch = Scratch::new(&format!("changed-while-{stage}"));
            let base = scratch.path.join("merlin");
            fs::create_dir_all(&base).unwrap();
            let archive = base.join("merlin.tar.zst");
            write_archive(&archive, "merlin");
            archive_version(&archive, 1);
            let changed = archive.clone();
            HOOK.with(|hook| {
                *hook.borrow_mut() = Some((stage, Box::new(move || archive_version(&changed, 2))));
            });
            let error = super::ensure_vendored(&archive, &base, "merlin").unwrap_err();
            assert!(HOOK.with(|hook| hook.borrow().is_none()), "{stage}");
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            assert_eq!(error.to_string(), message);
            assert_eq!(base.join(".archive.sha256").exists(), stage == "unpacked");
            assert!(content_generations(&base).is_empty(), "{stage}");
        }
    }

    #[test]
    fn an_archive_whose_suite_root_is_a_file_is_rejected() {
        let scratch = Scratch::new("suite-root-file");
        let base = scratch.path.join("merlin");
        fs::create_dir_all(&base).unwrap();
        let archive = base.join("merlin.tar.zst");
        write_archive_entry(&archive, "merlin", b"not a directory");
        let error = super::ensure_vendored(&archive, &base, "merlin").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            error.to_string(),
            "corpus archive has no real suite directory"
        );
        assert_eq!(ensure_in_root(Suite::Merlin, &scratch.path), None);
    }

    /// A reader that fails with each scripted error before reading its data.
    struct Scripted {
        failures: Vec<io::ErrorKind>,
        data: io::Cursor<&'static [u8]>,
    }

    impl io::Read for Scripted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.failures.pop() {
                Some(kind) => Err(kind.into()),
                None => self.data.read(buf),
            }
        }
    }

    impl io::Seek for Scripted {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            self.data.seek(pos)
        }
    }

    #[test]
    fn content_digest_retries_interrupted_reads_and_reports_other_failures() {
        let mut interrupted = Scripted {
            failures: vec![io::ErrorKind::Interrupted, io::ErrorKind::Interrupted],
            data: io::Cursor::new(&b"abc"[..]),
        };
        assert_eq!(
            content_digest(&mut interrupted).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut failing = Scripted {
            failures: vec![io::ErrorKind::PermissionDenied],
            data: io::Cursor::new(&b"abc"[..]),
        };
        assert_eq!(
            content_digest(&mut failing).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn digest_cache_rejects_unreadable_or_malformed_entries_and_replaces_stale_temporaries() {
        let scratch = Scratch::new("digest-cache-errors");
        let cache = scratch.path.join(".archive.sha256");
        let digest = "a".repeat(64);
        fs::create_dir(&cache).unwrap();
        super::cached_digest(&cache, "v1").unwrap_err();
        fs::remove_dir(&cache).unwrap();
        for (text, message) in [
            ("v1", "invalid corpus digest cache"),
            ("v1\nnot-a-digest", "invalid cached corpus digest"),
        ] {
            fs::write(&cache, text).unwrap();
            let error = super::cached_digest(&cache, "v1").unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), message);
        }
        let temporary = cache.with_extension("sha256.tmp");
        fs::write(&temporary, "partial").unwrap();
        super::write_digest_cache(&cache, "v1", &digest).unwrap();
        assert!(!temporary.exists());
        assert_eq!(
            super::cached_digest(&cache, "v1").unwrap(),
            Some(digest.clone())
        );
        fs::create_dir_all(temporary.join("keep")).unwrap();
        assert!(super::write_digest_cache(&cache, "v2", &digest).is_err());
        assert!(temporary.join("keep").is_dir());
        assert_eq!(super::cached_digest(&cache, "v1").unwrap(), Some(digest));
    }

    #[test]
    fn extraction_rejects_destinations_that_are_not_directories_or_cannot_be_inspected() {
        let scratch = Scratch::new("extract-destination-errors");
        let archive = scratch.path.join("suite.tar.zst");
        write_archive(&archive, "suite");
        let file = scratch.path.join("file");
        fs::write(&file, "not a directory").unwrap();
        let error = extract_if_stale(&archive, &file).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            "corpus generation is not a real directory"
        );
        assert_eq!(
            extract_if_stale(&archive, &file.join("dest"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotADirectory
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "not a directory");
        let dest = scratch.path.join("unpacked");
        fs::create_dir_all(dest.join(".stamp")).unwrap();
        assert!(extract_if_stale(&archive, &dest).is_err());
        assert!(dest.join(".stamp").is_dir());
        assert!(!dest.join("suite").exists());
    }

    #[test]
    fn reclaim_keeps_unstamped_or_mismatched_generations_and_reports_unreadable_stamps() {
        let scratch = Scratch::new("reclaim-stamps");
        let generation = |digest: &str| {
            scratch.path.join(format!(
                "{}{}",
                crate::generation_leases::PREFIX,
                digest.repeat(64)
            ))
        };
        let current = generation("a");
        let unstamped = generation("b");
        let mismatched = generation("c");
        let stale = generation("d");
        for path in [&current, &unstamped, &mismatched, &stale] {
            fs::create_dir(path).unwrap();
        }
        fs::write(mismatched.join(".stamp"), "e".repeat(64)).unwrap();
        fs::write(stale.join(".stamp"), "d".repeat(64)).unwrap();
        crate::generation_leases::reclaim(&scratch.path, &current).unwrap();
        assert!(current.is_dir());
        assert!(unstamped.is_dir());
        assert!(mismatched.is_dir());
        assert!(!stale.exists());
        let unreadable = generation("f");
        fs::create_dir_all(unreadable.join(".stamp")).unwrap();
        assert!(crate::generation_leases::reclaim(&scratch.path, &current).is_err());
        assert!(unreadable.join(".stamp").is_dir());
    }

    #[test]
    fn content_digest_uses_sha256_and_rewinds_the_archive() {
        let scratch = Scratch::new("digest-and-rewind");
        let archive = scratch.path.join("data");
        fs::write(&archive, b"abc").unwrap();
        let mut file = fs::File::open(archive).unwrap();
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(content_digest(&mut file).unwrap(), expected);
        assert_eq!(content_digest(&mut file).unwrap(), expected);
    }

    #[test]
    fn a_missing_stamp_never_allows_removing_a_pinned_generation() {
        let scratch = Scratch::new("pinned-missing-stamp");
        let base = scratch.path.join("merlin");
        fs::create_dir_all(&base).unwrap();
        write_archive(&base.join("merlin.tar.zst"), "merlin");
        let tree = ensure_in_root(Suite::Merlin, &scratch.path).unwrap();
        fs::remove_file(tree.parent().unwrap().join(".stamp")).unwrap();
        assert!(ensure_in_root(Suite::Merlin, &scratch.path).is_none());
        assert_eq!(fs::read_to_string(tree.join("file.txt")).unwrap(), "hello");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_replacement_with_identical_metadata_invalidates_the_digest_cache() {
        let scratch = Scratch::new("digest-file-identity");
        let base = scratch.path.join("merlin");
        fs::create_dir_all(&base).unwrap();
        let archive = base.join("merlin.tar.zst");
        write_archive(&archive, "merlin");
        archive_version(&archive, 1);
        let tree = ensure_in_root(Suite::Merlin, &scratch.path).unwrap();
        let before = DIGESTS.with(Cell::get);
        let replacement = base.join("replacement");
        fs::copy(&archive, &replacement).unwrap();
        archive_version(&replacement, 1);
        fs::rename(replacement, &archive).unwrap();
        assert_eq!(ensure_in_root(Suite::Merlin, &scratch.path), Some(tree));
        assert_eq!(DIGESTS.with(Cell::get), before + 1);
        assert_eq!(content_generations(&base).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn extraction_consumes_the_hashed_file_not_an_atomic_replacement() {
        let scratch = Scratch::new("digest-open-inode");
        let archive = scratch.path.join("suite.tar.zst");
        write_archive_data(&archive, "suite", b"one");
        let mut file = fs::File::open(&archive).unwrap();
        let version = super::file_fingerprint(&file).unwrap();
        let digest = content_digest(&mut file).unwrap();
        let replacement = scratch.path.join("replacement");
        write_archive_data(&replacement, "suite", b"two");
        fs::rename(replacement, archive).unwrap();
        let destination = scratch.path.join("old-content");
        super::extract_file_if_stale(file, &destination, &digest, &version).unwrap();
        assert_eq!(
            fs::read_to_string(destination.join("suite/file.txt")).unwrap(),
            "one"
        );
    }

    #[test]
    fn ensure_reports_unavailable_oasis_and_missing_vendored_archive() {
        let scratch = Scratch::new("ensure-missing");
        assert_eq!(ensure_with_policy(Suite::Oasis, &scratch.path, false), None);
        assert_eq!(ensure_in_root(Suite::Oasis, &scratch.path), None);
        assert_eq!(ensure_in_root(Suite::Xmlconf, &scratch.path), None);

        let oasis_tree = scratch.path.join("oasis/unpacked/oasis");
        fs::create_dir_all(&oasis_tree).unwrap();
        assert_eq!(ensure_in_root(Suite::Oasis, &scratch.path), None);
        fs::create_dir_all(oasis_tree.join("testsuite/TESTS")).unwrap();
        fs::write(oasis_tree.join("testsuite/TESTS/catalog.xml"), "<catalog/>").unwrap();
        assert_eq!(
            ensure_in_root(Suite::Oasis, &scratch.path),
            Some(oasis_tree)
        );
    }

    #[test]
    fn unusable_oasis_publications_are_reported_unavailable() {
        let scratch = Scratch::new("oasis-unusable");
        let unpacked = scratch.path.join("oasis/unpacked");
        fs::create_dir_all(unpacked.join("current")).unwrap();
        let legacy = unpacked.join("oasis/testsuite/TESTS");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("catalog.xml"), "<catalog/>").unwrap();
        let diagnostic = super::ensure_in_root_with_diagnostics(Suite::Oasis, &scratch.path)
            .expect_err("incomplete current publication returns a diagnostic");
        assert!(
            diagnostic.contains("unusable OASIS publication"),
            "{diagnostic}"
        );
        assert_eq!(ensure_in_root(Suite::Oasis, &scratch.path), None);
        fs::remove_dir_all(&unpacked).unwrap();
        fs::write(&unpacked, "not a directory").unwrap();
        let diagnostic = super::ensure_in_root_with_diagnostics(Suite::Oasis, &scratch.path)
            .expect_err("uninspectable publication path returns a diagnostic");
        assert!(diagnostic.contains("cannot inspect"), "{diagnostic}");
        assert_eq!(ensure_in_root(Suite::Oasis, &scratch.path), None);

        let merlin_root = scratch.path.join("merlin");
        fs::create_dir_all(&merlin_root).unwrap();
        fs::write(merlin_root.join("merlin.tar.zst"), b"not a valid archive").unwrap();
        let diagnostic = super::ensure_in_root_with_diagnostics(Suite::Merlin, &scratch.path)
            .expect_err("corrupt vendored archive returns a diagnostic");
        assert!(diagnostic.contains("failed to unpack"), "{diagnostic}");
    }

    #[cfg(unix)]
    #[test]
    fn oasis_refresh_publishes_only_complete_trees_and_pins_readers() {
        use std::env;
        use std::os::unix::fs::PermissionsExt as _;

        let version = process::Command::new("mv").arg("--version").output();
        if !version.is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("GNU coreutils")
        }) {
            eprintln!("skipping OASIS publication check: GNU mv -T is required");
            return;
        }
        let scratch = Scratch::new("oasis-publication");
        let base = scratch.path.join("oasis");
        let old = base.join("unpacked/oasis");
        fs::create_dir_all(old.join("testsuite/TESTS")).unwrap();
        fs::write(old.join("testsuite/TESTS/catalog.xml"), "<old/>").unwrap();
        let script = base.join("fetch.sh");
        fs::write(&script, include_str!("../corpus/oasis/fetch.sh")).unwrap();
        let bin = scratch.path.join("bin");
        fs::create_dir(&bin).unwrap();
        for (name, body) in [
            (
                "curl",
                "#!/bin/sh\nfail=0\nconnect=0\ntime=0\nout=\nwhile [ \"$#\" -gt 0 ]; do\ncase \"$1\" in\n--fail) fail=1 ;;\n--connect-timeout) shift; connect=$1 ;;\n--max-time) shift; time=$1 ;;\n-o) shift; out=$1 ;;\nesac\nshift\ndone\n[ \"$connect\" -gt 0 ] && [ \"$time\" -gt 0 ] || exit 2\nif [ \"$FAIL_EXTRACTION\" = download ] && [ \"$fail\" = 1 ]; then exit 22; fi\nprintf archive > \"$out\"\n",
            ),
            ("sha256sum", "#!/bin/sh\ncat > /dev/null\n"),
            (
                "unzip",
                "#!/bin/sh\nmkdir -p \"$4/testsuite/TESTS\"\nprintf '<new/>' > \"$4/testsuite/TESTS/catalog.xml\"\n[ \"$FAIL_EXTRACTION\" = 0 ]\n",
            ),
        ] {
            let path = bin.join(name);
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path =
            env::join_paths(iter::once(bin).chain(env::split_paths(&env::var_os("PATH").unwrap())))
                .unwrap();
        let refresh_stage = |fail: &str| {
            process::Command::new("bash")
                .arg(&script)
                .env("PATH", &path)
                .env("FAIL_EXTRACTION", fail)
                .output()
                .unwrap()
        };
        let refresh = |fail: bool| refresh_stage(if fail { "1" } else { "0" });
        assert!(!refresh_stage("download").status.success());
        assert_eq!(
            ensure_in_root(Suite::Oasis, &scratch.path),
            Some(old.clone())
        );
        assert!(!refresh(true).status.success());
        assert_eq!(
            ensure_in_root(Suite::Oasis, &scratch.path),
            Some(old.clone())
        );
        assert_eq!(
            fs::read_to_string(old.join("testsuite/TESTS/catalog.xml")).unwrap(),
            "<old/>"
        );
        let output = refresh(false);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let pinned = ensure_in_root(Suite::Oasis, &scratch.path).unwrap();
        assert_ne!(pinned, old);
        assert_eq!(
            fs::read_to_string(pinned.join("testsuite/TESTS/catalog.xml")).unwrap(),
            "<new/>"
        );
        assert!(!refresh(true).status.success());
        assert_eq!(
            ensure_in_root(Suite::Oasis, &scratch.path),
            Some(pinned.clone())
        );
        assert!(refresh(false).status.success());
        assert_ne!(ensure_in_root(Suite::Oasis, &scratch.path).unwrap(), pinned);
        assert_eq!(
            fs::read_to_string(pinned.join("testsuite/TESTS/catalog.xml")).unwrap(),
            "<new/>"
        );
        assert_eq!(
            fs::read_to_string(old.join("testsuite/TESTS/catalog.xml")).unwrap(),
            "<old/>"
        );
    }

    #[test]
    fn corpus_root_and_requirement_policy_are_exact() {
        assert!(corpus_root().ends_with("crates/exemel_test_corpus/corpus"));
        assert!(!require_corpora_from(None));
        assert!(!require_corpora_from(Some("0".into())));
        assert!(require_corpora_from(Some("1".into())));
    }

    #[test]
    fn ensure_extracts_archive_and_skips_when_stamp_is_fresh() {
        let scratch = Scratch::new("ensure-extract");
        let base = scratch.path.join("schxslt");
        fs::create_dir_all(&base).unwrap();
        let archive = base.join("schxslt.tar.zst");
        write_archive(&archive, "schxslt");

        let tree = ensure_in_root(Suite::SchXslt, &scratch.path).unwrap();
        assert_eq!(fs::read_to_string(tree.join("file.txt")).unwrap(), "hello");
        let unpacked = tree.parent().unwrap();
        let stamp = unpacked.join(".stamp");
        let first_stamp = fs::read_to_string(&stamp).unwrap();
        assert_eq!(
            content_digest(&mut fs::File::open(&archive).unwrap()).unwrap(),
            first_stamp
        );

        let stale_file = tree.join("keep.txt");
        fs::File::create(&stale_file)
            .unwrap()
            .write_all(b"still here")
            .unwrap();
        assert_eq!(ensure_in_root(Suite::SchXslt, &scratch.path), Some(tree));
        assert_eq!(fs::read_to_string(stale_file).unwrap(), "still here");
    }

    #[test]
    fn stale_extraction_removes_previous_staging_directory() {
        let scratch = Scratch::new("extract-staging");
        let archive = scratch.path.join("suite.tar.zst");
        write_archive(&archive, "suite");
        let dest = scratch.path.join("unpacked");
        let staging = dest.with_extension("staging");
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("leftover.txt"), "old").unwrap();

        extract_if_stale(&archive, &dest).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("suite/file.txt")).unwrap(),
            "hello"
        );
        assert!(
            !staging.exists(),
            "staging should be atomically renamed away"
        );
    }

    #[test]
    fn invalid_archive_preserves_previously_published_tree() {
        let scratch = Scratch::new("extract-errors");
        let suite_root = scratch.path.join("merlin");
        fs::create_dir_all(&suite_root).unwrap();
        let archive = suite_root.join("merlin.tar.zst");
        write_archive(&archive, "merlin");
        let old_tree = ensure_in_root(Suite::Merlin, &scratch.path).unwrap();
        fs::write(&archive, b"not zstd").unwrap();
        assert_eq!(ensure_in_root(Suite::Merlin, &scratch.path), None);
        assert_eq!(
            fs::read_to_string(old_tree.join("file.txt")).unwrap(),
            "hello"
        );
    }

    #[test]
    fn an_archive_without_the_suite_root_preserves_the_previous_generation() {
        let scratch = Scratch::new("extract-wrong-suite-root");
        let base = scratch.path.join("merlin");
        fs::create_dir_all(&base).unwrap();
        let archive = base.join("merlin.tar.zst");
        write_archive(&archive, "merlin");
        archive_version(&archive, 1);
        let previous = ensure_in_root(Suite::Merlin, &scratch.path).unwrap();
        write_archive(&archive, "wrong");
        archive_version(&archive, 2);
        assert!(ensure_in_root(Suite::Merlin, &scratch.path).is_none());
        assert_eq!(
            fs::read_to_string(previous.join("file.txt")).unwrap(),
            "hello"
        );
    }

    #[test]
    fn archive_fingerprint_handles_pre_epoch_mtime() {
        let scratch = Scratch::new("fingerprint-before-epoch");
        let archive = scratch.path.join("old.tar.zst");
        let file = fs::File::create(&archive).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH - Duration::from_secs(1)))
            .unwrap();
        assert_eq!(
            archive_fingerprint(&archive).unwrap(),
            "0-before-1000000000"
        );
    }

    #[test]
    fn changed_archive_does_not_replace_a_stamped_tree() {
        let scratch = Scratch::new("changed-stamped-tree");
        let archive = scratch.path.join("suite.tar.zst");
        write_archive(&archive, "suite");
        let dest = scratch.path.join("unpacked");
        extract_if_stale(&archive, &dest).unwrap();
        fs::write(dest.join(".stamp"), "unexpected").unwrap();

        let error = extract_if_stale(&archive, &dest).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read_to_string(dest.join("suite/file.txt")).unwrap(),
            "hello"
        );
    }

    #[test]
    fn invalid_archive_cleans_unpublished_staging_tree() {
        let scratch = Scratch::new("invalid-staging");
        let archive = scratch.path.join("suite.tar.zst");
        fs::write(&archive, b"not zstd").unwrap();
        let dest = scratch.path.join("unpacked");

        assert!(extract_if_stale(&archive, &dest).is_err());
        assert!(!dest.exists());
        assert!(!dest.with_extension("staging").exists());
    }

    #[test]
    fn failed_extraction_reports_a_failed_cleanup_without_losing_the_original_error() {
        let scratch = Scratch::new("cleanup-error");
        let not_a_directory = scratch.path.join("staging");
        fs::write(&not_a_directory, b"file, not directory").unwrap();
        let original = io::Error::new(io::ErrorKind::InvalidData, "invalid archive");

        let error = cleanup_failed_extraction(original, &not_a_directory);
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("invalid archive"));
        assert!(error.to_string().contains("failed to remove staging"));
        assert!(not_a_directory.exists());
    }

    #[test]
    fn extraction_lock_excludes_other_processes_until_publication() {
        use fs2::FileExt as _;

        if let Some(root) = env::var_os("EXEMEL_CORPUS_LOCK_ROOT") {
            let tree = ensure_in_root(Suite::Merlin, Path::new(&root)).unwrap();
            assert_eq!(fs::read_to_string(tree.join("file.txt")).unwrap(), "hello");
            return;
        }

        let root = Scratch::new("extract-lock-rendezvous");
        let base = root.path.join("merlin");
        fs::create_dir_all(&base).unwrap();
        write_archive(&base.join("merlin.tar.zst"), "merlin");
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut child = ChildGuard(
            Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "extract::tests::extraction_lock_excludes_other_processes_until_publication",
                    "--nocapture",
                ])
                .env("EXEMEL_CORPUS_LOCK_ROOT", &root.path)
                .env(
                    "EXEMEL_CORPUS_LOCK_RENDEZVOUS",
                    listener.local_addr().unwrap().to_string(),
                )
                .spawn()
                .unwrap(),
        );
        let mut connection = accept_child(&listener, &mut child);
        connection
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        connection
            .set_write_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut ready = [0];
        connection.read_exact(&mut ready).unwrap();
        assert_eq!(ready, [1]);

        let contender = fs::File::options()
            .read(true)
            .write(true)
            .open(base.join(".extract.lock"))
            .unwrap();
        assert_eq!(
            contender.try_lock_exclusive().unwrap_err().raw_os_error(),
            fs2::lock_contended_error().raw_os_error()
        );
        connection.write_all(&[2]).unwrap();
        child.wait();
        contender.try_lock_exclusive().unwrap();
        let tree = base.join(format!(
            "{}{}",
            crate::generation_leases::PREFIX,
            content_digest(&mut fs::File::open(base.join("merlin.tar.zst")).unwrap()).unwrap()
        ));
        assert_eq!(
            fs::read_to_string(tree.join("merlin/file.txt")).unwrap(),
            "hello"
        );
        assert!(tree.join(".stamp").is_file());
    }

    #[test]
    fn simultaneous_processes_publish_one_complete_tree() {
        let root = if let Some(root) = env::var_os("EXEMEL_CORPUS_TEST_ROOT") {
            let tree = ensure_in_root(Suite::Merlin, Path::new(&root)).unwrap();
            assert_eq!(fs::read_to_string(tree.join("file.txt")).unwrap(), "hello");
            println!("EXEMEL_CORPUS_CHILD_VERIFIED");
            return;
        } else {
            Scratch::new("extract-multiprocess")
        };
        let base = root.path.join("merlin");
        fs::create_dir_all(&base).unwrap();
        write_archive(&base.join("merlin.tar.zst"), "merlin");
        let executable = env::current_exe().unwrap();
        let children: Vec<_> = (0..2)
            .map(|_| {
                Command::new(&executable)
                    .arg("--exact")
                    .arg("extract::tests::simultaneous_processes_publish_one_complete_tree")
                    .arg("--nocapture")
                    .env("EXEMEL_CORPUS_TEST_ROOT", &root.path)
                    .stdout(process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in children {
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success());
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("EXEMEL_CORPUS_CHILD_VERIFIED"),
                "corpus child selected no test: {}",
                String::from_utf8_lossy(&output.stdout),
            );
        }
        let tree = ensure_in_root(Suite::Merlin, &root.path).unwrap();
        assert_eq!(fs::read_to_string(tree.join("file.txt")).unwrap(), "hello");
    }

    /// A required vendored corpus must fail rather than skip.
    #[test]
    #[should_panic(expected = "EXEMEL_REQUIRE_CORPUS")]
    fn a_missing_vendored_corpus_panics_when_required() {
        let scratch = Scratch::new("require-vendored");
        let _ = ensure_with_policy(Suite::Merlin, &scratch.path, true);
    }

    /// A Git LFS pointer is a file but not a usable archive.
    #[test]
    #[should_panic(expected = "git lfs pull")]
    fn an_lfs_pointer_left_in_place_of_an_archive_panics_when_required() {
        let scratch = Scratch::new("require-pointer");
        let suite_root = scratch.path.join("merlin");
        fs::create_dir_all(&suite_root).unwrap();
        fs::write(
            suite_root.join("merlin.tar.zst"),
            b"version https://git-lfs.github.com/spec/v1\noid sha256:0\nsize 1\n",
        )
        .unwrap();
        let _ = ensure_with_policy(Suite::Merlin, &scratch.path, true);
    }

    /// Off by default, so a contributor without Git LFS still gets a usable `cargo test`.
    #[test]
    fn a_missing_vendored_corpus_only_skips_when_not_required() {
        let scratch = Scratch::new("require-off");
        assert_eq!(
            ensure_with_policy(Suite::Merlin, &scratch.path, false),
            None
        );
    }

    /// A required fetched corpus must fail rather than skip.
    #[test]
    #[should_panic(expected = "EXEMEL_REQUIRE_CORPUS is set")]
    fn a_missing_non_vendored_corpus_is_also_required() {
        let scratch = Scratch::new("require-oasis");
        let _ = ensure_with_policy(Suite::Oasis, &scratch.path, true);
    }

    /// The two suite kinds need different remedies, so the panic must name the right one.
    #[test]
    #[should_panic(expected = "fetch.sh")]
    fn a_missing_fetched_corpus_names_the_fetch_script() {
        let scratch = Scratch::new("require-oasis-msg");
        let _ = ensure_with_policy(Suite::Oasis, &scratch.path, true);
    }
}
