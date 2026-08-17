#![expect(clippy::panic, reason = "test fixture setup and cleanup failures")]

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::panic;
use std::path::{Path, PathBuf};
use std::process;
use std::{eprintln, format};

#[derive(Debug)]
pub(crate) struct ScratchDir(PathBuf);

impl ScratchDir {
    pub(crate) fn new() -> Self {
        let parent = option_env!("CARGO_TARGET_TMPDIR").map_or_else(env::temp_dir, PathBuf::from);
        fs::create_dir_all(&parent).expect("create Cargo test scratch root");
        Self::new_in(&parent)
    }

    pub(crate) fn new_in(parent: &Path) -> Self {
        for counter in 0..10_000 {
            let path = parent.join(format!("exemel-test-{}-{counter}", process::id()));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                builder.mode(0o700)
            };
            match builder.create(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => panic!("cannot create test directory {}: {error}", path.display()),
            }
        }
        panic!("no available test directory in {}", parent.display());
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove test directory {}: {error}", self.0.display());
        }
    }
}

#[test]
fn panic_removes_the_directory_without_a_second_panic() {
    let mut path = None;
    let failure = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        let directory = ScratchDir::new();
        fs::write(directory.path().join("partial.xml"), b"<r>").expect("write the partial fixture");
        path = Some(directory.path().to_path_buf());
        panic!("test interrupted after creating a fixture");
    }));
    assert!(failure.is_err());
    assert!(
        !path
            .expect("the fixture was created before the panic")
            .exists()
    );
}
