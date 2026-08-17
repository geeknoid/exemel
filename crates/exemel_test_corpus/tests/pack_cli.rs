#![expect(missing_docs, clippy::unwrap_used, reason = "test code")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".test-output")
            .join(format!("pack-cli-{name}-{}", process::id()));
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

#[test]
fn pack_cli_uses_args_and_reports_archive_summary() {
    let scratch = Scratch::new("args");
    let src = scratch.path.join("raw");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("case.xml"), "<doc/>").unwrap();
    let out = scratch.path.join("suite.tar.zst");

    let output = Command::new(env!("CARGO_BIN_EXE_pack"))
        .arg(&src)
        .arg(&out)
        .arg("arc")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("packed "), "{stdout}");
    assert!(stdout.contains("arcname arc"), "{stdout}");

    let file = fs::File::open(out).unwrap();
    let decoder = zstd::stream::read::Decoder::new(file).unwrap();
    let mut archive = tar::Archive::new(decoder);
    let names: Vec<_> = archive
        .entries()
        .unwrap()
        .map(|entry| {
            entry
                .unwrap()
                .path()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(names.iter().any(|name| name == "arc/case.xml"), "{names:?}");
}

#[test]
fn pack_cli_publishes_a_bare_output_name_in_the_working_directory() {
    let scratch = Scratch::new("bare-output");
    fs::create_dir_all(scratch.path.join("raw")).unwrap();
    fs::write(scratch.path.join("raw/case.xml"), "<doc/>").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pack"))
        .args(["raw", "suite.tar.zst"])
        .current_dir(&scratch.path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("-> suite.tar.zst"), "{stdout}");
    assert!(stdout.contains("arcname raw"), "{stdout}");
    let names: Vec<_> = fs::read_dir(&scratch.path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().any(|name| name == "suite.tar.zst"),
        "{names:?}"
    );
    assert!(
        !names.iter().any(|name| name.starts_with(".exemel-pack-")),
        "{names:?}"
    );
}
