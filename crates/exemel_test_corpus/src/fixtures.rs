//! First-party XML fixtures stored alongside the conformance suites.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

pub(crate) fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus")
}

/// Read the representative XML documents in filename order.
///
/// # Errors
/// Returns an I/O error if the corpus directory or a document cannot be read.
pub fn general_documents() -> io::Result<Vec<(String, String)>> {
    let mut documents = Vec::new();
    for entry in fs::read_dir(corpus_root().join("general"))? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("xml") {
            let name = entry.file_name().to_string_lossy().into_owned();
            documents.push((name, fs::read_to_string(path)?));
        }
    }
    documents.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(documents)
}

/// One first-party Canonical XML conformance example and its expected output.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct C14nCase {
    /// Identifier used when reporting mismatches.
    pub name: String,
    /// Source XML document.
    pub input: String,
    /// Expected canonical XML.
    pub expected: String,
    /// Mode named in the case manifest.
    pub mode: String,
    /// Whether comments are retained.
    pub comments: bool,
}

/// Read the Canonical XML manifest and the files referenced by each case.
///
/// # Errors
/// Returns an I/O error for missing or unreadable files, or invalid manifest rows.
pub fn c14n_cases() -> io::Result<Vec<C14nCase>> {
    let dir = corpus_root().join("c14n/cases");
    let manifest = fs::read_to_string(dir.join("manifest.tsv"))?;
    c14n_cases_from_manifest(&manifest, &dir)
}

fn c14n_cases_from_manifest(manifest: &str, dir: &Path) -> io::Result<Vec<C14nCase>> {
    manifest
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let columns: Vec<_> = line.split('\t').collect();
            let [name, input, mode, comments] = columns.as_slice() else {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("bad c14n manifest line: {line:?}"),
                ));
            };
            Ok(C14nCase {
                name: (*name).to_owned(),
                input: fs::read_to_string(dir.join(input))?,
                expected: fs::read_to_string(dir.join(format!("{name}.out")))?,
                mode: (*mode).to_owned(),
                comments: *comments == "yes",
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{c14n_cases_from_manifest, corpus_root};
    use std::io::ErrorKind;
    use std::path::Path;

    #[test]
    fn malformed_c14n_manifest_row_is_rejected() {
        let error = c14n_cases_from_manifest("missing\tcolumns", Path::new("."))
            .expect_err("missing manifest columns must be rejected");
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(error.to_string().contains("missing\\tcolumns"));
    }

    #[test]
    fn c14n_manifest_skips_comments_and_blank_lines_and_reads_both_comment_modes() {
        let dir = corpus_root().join("c14n/cases");
        let cases = c14n_cases_from_manifest(
            "\n  # comment without columns\n \t \nex31u\tex31.in.xml\tc14n10\tno\n\
             ex31c\tex31.in.xml\tc14n10\tyes\n",
            &dir,
        )
        .expect("manifest accepts comments and blank lines");
        assert_eq!(
            cases
                .iter()
                .map(|case| (case.name.as_str(), case.mode.as_str(), case.comments))
                .collect::<Vec<_>>(),
            [("ex31u", "c14n10", false), ("ex31c", "c14n10", true)]
        );
        assert_eq!(cases[0].input, cases[1].input);
        assert_ne!(cases[0].expected, cases[1].expected);
    }

    #[test]
    fn c14n_manifest_propagates_missing_input_and_output_errors() {
        let dir = corpus_root().join("c14n/cases");
        for manifest in [
            "ex31u\tnot-a-c14n-fixture.xml\tc14n10\tno",
            "not-a-c14n-case\tex31.in.xml\tc14n10\tno",
        ] {
            assert_eq!(
                c14n_cases_from_manifest(manifest, &dir)
                    .expect_err("missing fixture must be an I/O error")
                    .kind(),
                ErrorKind::NotFound,
                "{manifest}",
            );
        }
    }
}
