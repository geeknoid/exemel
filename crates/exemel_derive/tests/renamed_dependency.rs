//! Compile and run derives without an `exemel` dependency binding.

use std::env;
use std::path::Path;
use std::process::Command;

#[test]
fn renamed_dependency() {
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/renamed_dependency/Cargo.toml");
    let target = env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .into_os_string()
    });
    let output = Command::new(env!("CARGO"))
        .args(["test", "--offline", "--manifest-path"])
        .arg(manifest)
        .env("CARGO_TARGET_DIR", target)
        .output()
        .expect("run renamed dependency fixture");
    assert!(
        output.status.success(),
        "renamed dependency fixture failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
