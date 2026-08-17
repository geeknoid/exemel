//! Compile and round-trip generated XSD types in a downstream crate.
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;

use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::generate;
use std::fs;
use std::path::Path;
use std::process::Command;

const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="my-record">
    <xs:complexType><xs:sequence>
      <xs:element name="first-name" type="xs:string"/>
      <xs:element name="type" type="xs:string"/>
      <xs:element name="count" type="xs:long"/>
      <xs:element name="tag" type="xs:string" minOccurs="0" maxOccurs="unbounded"/>
    </xs:sequence></xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn generated_types_compile_and_round_trip_downstream() {
    let xsd = Document::parse(StringEventReader::from_str(XSD))
        .and_then(|doc| generate(&doc))
        .expect("generate XSD type");
    assert!(xsd.is_complete(), "{:?}", xsd.issues);
    let artifacts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/xsd-generated-code");
    let fixtures = artifacts.join("fixtures");
    fs::create_dir_all(&fixtures).expect("create fixture source root");
    let fixture = scratch_dir::ScratchDir::new_in(&fixtures);
    run_fixture(fixture.path(), &artifacts.join("build"), &xsd.source)
        .expect("generated downstream types compile and round-trip");
}

fn run_fixture(fixture: &Path, target: &Path, xsd: &str) -> Result<(), String> {
    fs::create_dir(fixture.join("src")).map_err(|e| e.to_string())?;
    fs::create_dir(fixture.join("tests")).map_err(|e| e.to_string())?;
    let package = env!("CARGO_MANIFEST_DIR");
    let workspace_lock = Path::new(package).join("../../Cargo.lock");
    if workspace_lock.is_file() {
        fs::copy(&workspace_lock, fixture.join("Cargo.lock")).map_err(|e| e.to_string())?;
    }
    fs::write(
        fixture.join("Cargo.toml"),
        format!(
            "[workspace]\n\n[package]\nname = \"exemel_xsd_compile_fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\
             [dependencies]\nexemel = {{ path = {package:?}, default-features = false, features = [\"std\", \"readwrite-dom\", \"derive\"] }}\n"
        ),
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        fixture.join("src/lib.rs"),
        format!("pub mod xsd {{\n{xsd}\n}}\n"),
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        fixture.join("tests/round_trip.rs"),
        include_str!("data/fixture_round_trip.rs"),
    )
    .map_err(|e| e.to_string())?;

    let output = Command::new("cargo")
        .args(["test", "--offline", "--quiet", "--manifest-path"])
        .arg(fixture.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", target)
        .output()
        .map_err(|e| format!("run downstream fixture: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "downstream generated-code test failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}
