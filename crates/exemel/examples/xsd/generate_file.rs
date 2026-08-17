//! Generate Rust structs from an XSD file and print them.
//! The generator reports unsupported or approximated constructs on standard error.
//!
//! Run with `cargo run -p exemel --features xsd --example xsd_generate_file -- schema.xsd`.

use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::IoEventReader;
use exemel::xsd;
use exemel::xsd::GeneratedCode;
use std::env;
use std::process::ExitCode;

fn run(args: &[String]) -> Result<GeneratedCode, String> {
    let [path] = args else {
        return Err("usage: xsd_generate_file <schema-file>".to_string());
    };
    let doc = IoEventReader::from_file(path)
        .and_then(ReadOnlyDocument::parse)
        .map_err(|e| format!("error reading {path}: {e}"))?;
    xsd::generate(&doc).map_err(|e| format!("error generating from {path}: {e}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(generated) => {
            for issue in &generated.issues {
                eprintln!("{:?} at {}: {}", issue.kind, issue.path, issue.reason);
            }
            print!("{}", generated.source);
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[path = "../../tests/support/scratch_dir.rs"]
mod scratch_dir;

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::{run, scratch_dir::ScratchDir};
    use std::fs::File;
    use std::io::Write;
    use std::path::PathBuf;

    fn temp_file(name: &str, contents: &str) -> (ScratchDir, PathBuf) {
        let scratch = ScratchDir::new();
        let path = scratch.path().join(name);
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        (scratch, path)
    }

    #[test]
    fn no_arguments_reports_usage() {
        let err = run(&[]).unwrap_err();
        assert!(err.contains("usage"));
    }

    #[test]
    fn missing_file_reports_read_error() {
        let err = run(&["/no/such/schema.xsd".to_string()]).unwrap_err();
        assert!(err.contains("error reading"));
    }

    #[test]
    fn run_succeeds() {
        let (_scratch, good) = temp_file(
            "s.xsd",
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root"><xs:complexType><xs:sequence><xs:element name="value" type="xs:string"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#,
        );
        assert!(
            run(&[good.display().to_string()])
                .unwrap()
                .source
                .contains("pub struct Root")
        );
    }

    #[test]
    fn generation_errors_are_reported() {
        let (_scratch, bad) = temp_file("bad.xsd", "<root/>");
        let err = run(&[bad.display().to_string()]).unwrap_err();
        assert!(err.contains("error generating"));
    }

    #[test]
    fn extra_arguments_report_usage() {
        let err = run(&["schema.xsd".to_string(), "--dtd".to_string()]).unwrap_err();
        assert!(err.contains("usage"));
    }
}
