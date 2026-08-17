use alloc::string::String;
use alloc::vec::Vec;

use super::{Navigator, NodeRef};
use crate::stream::{OutputEncoding, WriterOptions};
use crate::{Error, Position, Result};
#[cfg(all(
    feature = "std",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
use core::error;
#[cfg(all(
    feature = "std",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
use std::io;

pub(super) fn validate_document(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    options: &WriterOptions,
) -> Result<()> {
    let mut roots = 0;
    let mut doctype = false;
    for child in node.children() {
        match child.kind() {
            crate::NodeKind::Element => {
                roots += 1;
                if roots > 1 && !options.fragments() {
                    return Err(Error::not_single_root(Position::START));
                }
            }
            crate::NodeKind::DocumentType => {
                if options.fragments() || doctype || roots != 0 {
                    return Err(Error::malformed_doctype(Position::START)
                        .with_context("duplicate, misplaced, or fragment doctype"));
                }
                doctype = true;
            }
            crate::NodeKind::Text if !options.fragments() => {
                if !child
                    .string_value()
                    .bytes()
                    .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    return Err(Error::not_single_root(Position::START));
                }
            }
            crate::NodeKind::CData if !options.fragments() => {
                return Err(Error::not_single_root(Position::START));
            }
            _ => {}
        }
    }
    if roots == 0 && !options.fragments() {
        return Err(Error::not_single_root(Position::START));
    }
    Ok(())
}

#[cfg(all(
    feature = "std",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
pub(super) fn into_io_error(error: Error) -> io::Error {
    let original =
        error::Error::source(&error).and_then(|source| source.downcast_ref::<io::Error>());
    if let Some(code) = original.and_then(io::Error::raw_os_error) {
        return io::Error::from_raw_os_error(code);
    }
    io::Error::new(
        error.io_error_kind().unwrap_or(io::ErrorKind::InvalidInput),
        error,
    )
}

fn require_utf8(options: &WriterOptions) -> Result<()> {
    if options.encoding() != OutputEncoding::Utf8 {
        return Err(Error::invalid_encoding(Position::START).with_context(
            "XML string output requires UTF-8; use byte output for other encodings",
        ));
    }
    Ok(())
}

/// Returns the output of `write` as a string, after checking that `options` select UTF-8.
pub(super) fn utf8_string(
    options: &WriterOptions,
    write: impl FnOnce(&WriterOptions) -> Result<Vec<u8>>,
) -> Result<String> {
    require_utf8(options)?;
    Ok(String::from_utf8(write(options)?)
        .expect("UTF-8 serialization encodes only Rust strings, which are valid UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn non_utf8_string_output_explains_the_byte_output_alternative_before_writing() {
        for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
            let called = Cell::new(false);
            let options = WriterOptions::new().with_encoding(encoding);
            let error = utf8_string(&options, |_| {
                called.set(true);
                Ok(Vec::new())
            })
            .expect_err("strings cannot hold UTF-16 output");
            assert!(!called.get());
            assert_eq!(
                error.context(),
                Some("XML string output requires UTF-8; use byte output for other encodings")
            );
        }
        assert_eq!(
            utf8_string(&WriterOptions::new(), |_| Ok(b"valid".to_vec())).expect("UTF-8 string"),
            "valid"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn validate_document_enforces_root_doctype_text_and_cdata_rules() {
        use crate::dom::Document;
        use crate::dom::node_data::DoctypeData;
        use crate::stream::adapters::StringEventReader;
        use compact_str::CompactString;

        let doc_opts = WriterOptions::new();
        let frag_opts = WriterOptions::new().with_fragments(true);

        // Zero roots rejected in document mode, allowed in fragments.
        let empty = Document::new().expect("empty doc");
        validate_document(empty.root().as_node(), &doc_opts).expect_err("0 roots in doc mode");
        validate_document(empty.root().as_node(), &frag_opts).expect("0 roots in fragment mode");

        // Single root valid; two roots rejected in document mode, allowed in fragments.
        let mut two_roots = Document::parse(StringEventReader::from_str("<a/>")).expect("doc");
        let b = two_roots.create_element("b").expect("b").handle().as_node();
        let root = two_roots.root_handle().as_node();
        two_roots.append_child(root, b);
        validate_document(two_roots.root().as_node(), &doc_opts).expect_err("2 roots in doc mode");
        validate_document(two_roots.root().as_node(), &frag_opts).expect("2 roots in frag mode");

        // Single root with leading doctype is valid; duplicate doctype or misplaced doctype or
        // fragment doctype all return the exact diagnostic context.
        let mut with_dt =
            Document::parse(StringEventReader::from_str("<!DOCTYPE a><a/>")).expect("doc");
        validate_document(with_dt.root().as_node(), &doc_opts).expect("leading doctype valid");
        let frag_err =
            validate_document(with_dt.root().as_node(), &frag_opts).expect_err("fragment doctype");
        assert_eq!(
            frag_err.context(),
            Some("duplicate, misplaced, or fragment doctype")
        );

        let dt2 = with_dt
            .alloc_doctype(DoctypeData {
                name: CompactString::const_new("b"),
                public_id: None,
                system_id: None,
            })
            .expect("second doctype");
        let a = with_dt
            .document_element_handle()
            .expect("root element")
            .as_node();
        with_dt.insert_before(a, dt2);
        let dup_err =
            validate_document(with_dt.root().as_node(), &doc_opts).expect_err("duplicate doctype");
        assert_eq!(
            dup_err.context(),
            Some("duplicate, misplaced, or fragment doctype")
        );

        let mut after_root = Document::parse(StringEventReader::from_str("<a/>")).expect("doc");
        let dt_after = after_root
            .alloc_doctype(DoctypeData {
                name: CompactString::const_new("a"),
                public_id: None,
                system_id: None,
            })
            .expect("dt after root");
        let root = after_root.root_handle().as_node();
        after_root.append_child(root, dt_after);
        let misplaced_err = validate_document(after_root.root().as_node(), &doc_opts)
            .expect_err("misplaced doctype");
        assert_eq!(
            misplaced_err.context(),
            Some("duplicate, misplaced, or fragment doctype")
        );

        // Top-level whitespace text is valid; mixed whitespace + non-whitespace fails in doc mode
        // (killing all_to_any), succeeds in fragment mode.
        let mut text_doc = Document::parse(StringEventReader::from_str("<a/>")).expect("doc");
        let ws = text_doc
            .create_text(" \t\r\n")
            .expect("ws")
            .handle()
            .as_node();
        let root = text_doc.root_handle().as_node();
        text_doc.append_child(root, ws);
        validate_document(text_doc.root().as_node(), &doc_opts).expect("ws text valid");
        let mixed = text_doc
            .create_text(" x")
            .expect("mixed")
            .handle()
            .as_node();
        text_doc.append_child(root, mixed);
        validate_document(text_doc.root().as_node(), &doc_opts).expect_err("non-ws text invalid");
        validate_document(text_doc.root().as_node(), &frag_opts).expect("text valid in fragment");

        // Top-level CDATA fails in doc mode, succeeds in fragment mode.
        let mut cdata_doc = Document::parse(StringEventReader::from_str("<a/>")).expect("doc");
        let cd = cdata_doc
            .create_cdata(" ")
            .expect("cdata")
            .handle()
            .as_node();
        let root = cdata_doc.root_handle().as_node();
        cdata_doc.append_child(root, cd);
        validate_document(cdata_doc.root().as_node(), &doc_opts).expect_err("cdata invalid in doc");
        validate_document(cdata_doc.root().as_node(), &frag_opts).expect("cdata valid in fragment");
    }
}
