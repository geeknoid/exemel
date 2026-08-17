#![expect(clippy::unwrap_used, reason = "filesystem regression tests")]

#[cfg(unix)]
use std::process;

#[cfg(unix)]
#[test]
fn scratch_directories_skip_preplanted_links_without_writing_through_them() {
    use crate::scratch_dir::ScratchDir;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let parent = ScratchDir::new();
    let victim = parent.path().join("victim");
    fs::create_dir(&victim).unwrap();
    fs::write(victim.join("doc.xml"), "untouched").unwrap();
    for counter in 0..4 {
        symlink(
            &victim,
            parent
                .path()
                .join(format!("exemel-test-{}-{counter}", process::id())),
        )
        .unwrap();
    }
    let scratch = ScratchDir::new_in(parent.path());
    assert_eq!(
        scratch.path().file_name().unwrap(),
        format!("exemel-test-{}-4", process::id()).as_str()
    );
    assert_eq!(
        fs::metadata(scratch.path()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    fs::write(scratch.path().join("doc.xml"), "replacement").unwrap();
    assert_eq!(
        fs::read_to_string(victim.join("doc.xml")).unwrap(),
        "untouched"
    );
}
