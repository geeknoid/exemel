//! Guards the security claim that every first-party library crate forbids `unsafe`.
//!
//! `crates/exemel/docs/SECURITY.md` and `crates/exemel/docs/DESIGN.md` both state this unconditionally, and it is one of the
//! headline properties of the stack. It must hold for every workspace member, including the
//! proc-macro crate and the corpus helper.
//! Nothing catches that drift at compile time, because a crate without the attribute simply
//! compiles — so assert it here instead, over the workspace source itself.
use std::fs;
use std::path::{Path, PathBuf};

/// Every workspace member's crate-root source file, relative to `crates/`.
///
/// Binary and library crates alike: the claim in the docs is not qualified.
fn crate_roots() -> Vec<(String, PathBuf)> {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/exemel has a parent")
        .to_path_buf();

    let mut roots = Vec::new();
    let entries = fs::read_dir(&crates_dir).expect("crates/ is readable");
    for entry in entries {
        let entry = entry.expect("directory entry is readable");
        let dir = entry.path();
        if !dir.join("Cargo.toml").is_file() {
            continue;
        }
        let name = dir
            .file_name()
            .expect("crate directory has a name")
            .to_string_lossy()
            .into_owned();

        // A crate root is `src/lib.rs`, `src/main.rs`, or both.
        for root in ["lib.rs", "main.rs"] {
            let path = dir.join("src").join(root);
            if path.is_file() {
                roots.push((format!("{name}/src/{root}"), path));
            }
        }
    }
    roots.sort();
    roots
}

#[test]
fn every_first_party_crate_forbids_unsafe_code() {
    let roots = crate_roots();
    assert_eq!(
        roots
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "exemel/src/lib.rs",
            "exemel_derive/src/lib.rs",
            "exemel_derive_impl/src/lib.rs",
            "exemel_test_corpus/src/lib.rs",
        ],
        "every first-party crate must be included in the unsafe-code guard"
    );

    let mut missing = Vec::new();
    for (name, path) in &roots {
        let src = fs::read_to_string(path).expect("crate root is readable");
        if !src.contains("#![forbid(unsafe_code)]") {
            missing.push(name.clone());
        }
    }

    assert!(
        missing.is_empty(),
        "SECURITY.md claims every first-party crate is `#![forbid(unsafe_code)]`, \
         but these crate roots do not carry the attribute: {missing:?}"
    );
}

#[test]
fn no_first_party_crate_contains_unsafe() {
    // `#![forbid(unsafe_code)]` already makes this a compile error, so this is a belt-and-braces
    // check that also covers any source file the attribute could be removed from.
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/exemel has a parent")
        .to_path_buf();

    let mut offenders = Vec::new();
    let mut stack = vec![crates_dir.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                // Skip build artefacts and vendored corpora.
                let skip = path
                    .file_name()
                    .is_some_and(|n| n == "target" || n == "corpus" || n == "vendor");
                if !skip {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                // Only library and binary source counts. Integration tests under `tests/` use
                // `unsafe` for the libxml2 differential harness (`dlopen` and `extern "C"`), the
                // counting global allocators, and the inotify probe in the XSD security tests.
                // `#![forbid(unsafe_code)]` on the crate root does not apply to them.
                let Ok(rel) = path.strip_prefix(&crates_dir) else {
                    continue;
                };
                if !rel.components().any(|c| c.as_os_str() == "src") {
                    continue;
                }
                let Ok(src) = fs::read_to_string(&path) else {
                    continue;
                };
                for (i, line) in src.lines().enumerate() {
                    let trimmed = line.trim_start();
                    // Ignore comments and the `forbid`/`deny` attributes themselves.
                    if trimmed.starts_with("//") || trimmed.starts_with("#!") {
                        continue;
                    }
                    if trimmed.starts_with("unsafe ") || trimmed.contains(" unsafe ") {
                        offenders.push(format!(
                            "{}:{}: {}",
                            path.strip_prefix(&crates_dir).unwrap_or(&path).display(),
                            i + 1,
                            trimmed
                        ));
                    }
                }
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "first-party source must contain no `unsafe`: {offenders:#?}"
    );
}
