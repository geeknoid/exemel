//! Write XML from events, with character escaping, namespaces, and optional formatting.
//!
//! With `std`, `IoEventWriter` writes to a `std::io::Write` destination.
//! [`EventWriter`] produces encoded byte chunks, including on `no_std` targets.
//! Use [`WriterOptions`] to configure declarations, indentation, encoding, and byte-order marks.
//!
//! [`EventWriter`] accepts borrowed [`crate::model::XmlEvent`] values.
//! Its scoped operations yield owned [`bytesbuf::BytesView`] chunks.
//! Drain each operation through `None`, then collect the final partial chunk from `finish`.
//! Push operations emit full chunks and retain partial output across events.
//! `EventWriter::flush` returns a partial chunk without completing the document.
//! Abandoning an operation cancels the session. The first failure remains available.
//! By default, this path requires a complete document from `StartDocument` through `EndDocument`.
//!
//! `WriterOptions::with_fragments(true)` enables balanced fragments for all event writers.
//! `IoEventWriter::finish(&mut self)` checks completeness and flushes without consuming the writer.
//! After success, `into_inner` returns the destination.
//! All event writers use [`crate::Error`]. Native destination errors remain available as sources.
//! [`crate::serialization`] provides configurable byte and blocking-I/O mapping conveniences.
//! Writers serialize events. They do not parse XML or load referenced resources.
//!
//! ```
//! # #[cfg(feature = "std")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::{EventKind, XmlEvent, XmlName};
//! use exemel::stream::adapters::IoEventWriter;
//!
//! let name = XmlName::new("greeting");
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let mut writer = IoEventWriter::new(Vec::new(), &memory);
//! writer.push(&XmlEvent::new(EventKind::StartDocument { declaration: None }))?;
//! writer.push(&XmlEvent::start_element(name))?;
//! writer.push(&XmlEvent::text("hello & welcome"))?;
//! writer.push(&XmlEvent::end_element(name))?;
//! writer.push(&XmlEvent::new(EventKind::EndDocument))?;
//! writer.finish()?;
//!
//! // Text is escaped on the way out.
//! let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
//! assert_eq!(
//!     String::from_utf8(output)?,
//!     r#"<?xml version="1.0"?><greeting>hello &amp; welcome</greeting>"#
//! );
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
//! ```

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "internal-bench")]
#[path = "../../benches/support/internal/writer/mod.rs"]
mod benchmarks;
#[cfg(feature = "internal-bench")]
pub(crate) use benchmarks::prevalidated as bench_prevalidated;
mod checked_text;
pub(crate) mod emit;
pub(crate) mod event_structure;
mod event_writer;
pub(crate) mod event_writer_backend;
pub(crate) mod event_writer_core;
mod options;
pub(crate) mod output_chunk;
#[cfg(any(
    feature = "readwrite-dom",
    feature = "readonly-dom",
    feature = "internal-bench",
    test
))]
mod prevalidated_push_writer;
mod public_input;
mod push_writer;
#[cfg(feature = "std")]
pub(crate) mod scoped_element;

mod validate;
pub(crate) mod writer_backend;
mod writer_chunks;

#[cfg(feature = "dom")]
pub(crate) use emit::{ChunkBuffer, Emitter};

#[doc(inline)]
pub use event_writer::EventWriter;
#[doc(inline)]
pub use options::{OutputEncoding, WriterOptions};
#[cfg(any(
    feature = "internal-bench",
    feature = "readwrite-dom",
    feature = "readonly-dom",
    test
))]
pub(crate) use prevalidated_push_writer::PrevalidatedPushWriter;
pub(crate) use push_writer::PushWriter;
#[doc(inline)]
pub use writer_chunks::WriterChunks;

#[cfg(all(test, feature = "std"))]
mod test_io_event_writer {
    #![expect(
        clippy::unwrap_used,
        clippy::too_many_lines,
        clippy::assertions_on_result_states,
        reason = "test code"
    )]
    //! `PushWriter` unit tests, including reader → writer round-trips.

    use crate::Error;
    use crate::ErrorCategory;
    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::stream::adapters::StringEventReader;
    use exemel::model::Declaration;
    use exemel::{
        stream::{OutputEncoding, WriterOptions},
        writer::PushWriter,
    };
    use std::prelude::rust_2024::*;
    use std::vec;

    fn xml(writer: PushWriter) -> String {
        String::from_utf8(writer.into_pending()).unwrap()
    }

    fn serialize(build: impl FnOnce(&mut PushWriter) -> exemel::Result<()>) -> String {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false),
        );
        build(&mut w).unwrap();
        xml(w)
    }

    #[test]
    fn comment_and_pi_reject_illegal_chars() {
        // Comment and PI content are Char data; an illegal XML control character must be
        // rejected rather than written into malformed output (as text/attribute values are).
        let mut w = PushWriter::new();
        assert!(Sink::comment(&mut w, "ok").is_ok());
        assert!(Sink::comment(&mut w, "bad \u{1}").is_err());
        assert!(Sink::processing_instruction(&mut w, "t", "ok").is_ok());
        assert!(Sink::processing_instruction(&mut w, "t", "bad \u{1}").is_err());
    }

    fn validation_message(error: &Error) -> &str {
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        error.context().unwrap()
    }

    #[test]
    fn validation_errors_keep_specific_diagnostics_and_boundaries() {
        let error = |result: exemel::Result<()>| {
            let error = result.unwrap_err();
            validation_message(&error).to_owned()
        };

        let mut writer = PushWriter::new();
        assert_eq!(
            error(writer.comment("bad--comment")),
            "comment text must not contain '--' or end with '-'"
        );
        assert_eq!(
            error(writer.processing_instruction("xml", "")),
            "processing-instruction target must be an XML NCName other than 'xml'"
        );
        assert_eq!(
            error(writer.processing_instruction("ok", "bad?>data")),
            "processing-instruction data must not contain '?>'"
        );
        assert_eq!(
            error(writer.doctype("bad name", None, None)),
            "DOCTYPE name is not an XML Name"
        );
        assert_eq!(
            error(writer.doctype("root", Some("\""), Some("system"))),
            "DOCTYPE public identifier contains a character that is not a PubidChar"
        );
        assert_eq!(
            error(writer.doctype("root", None, Some("'\""))),
            "DOCTYPE system identifier contains both quote characters, so it cannot be written as a SystemLiteral"
        );

        for version in ["1.", "1", "2.0", "1.a"] {
            let declaration = Declaration {
                version: Some(version.into()),
                encoding: None,
                standalone: None,
            };
            assert_eq!(
                error(writer.start_document(Some(&declaration))),
                "XML declaration version must match VersionNum ('1.' [0-9]+)"
            );
        }
        let valid = Declaration {
            version: Some("1.23".into()),
            encoding: Some("Utf-8".into()),
            standalone: None,
        };
        writer.start_document(Some(&valid)).unwrap();
        let bad_encoding = Declaration {
            version: None,
            encoding: Some("1utf".into()),
            standalone: None,
        };
        assert_eq!(
            error(writer.start_document(Some(&bad_encoding))),
            "XML declaration encoding must match EncName ([A-Za-z] ([A-Za-z0-9._] | '-')*)"
        );

        for local in ["", "1name", "a:b", "a name", "\u{301}name"] {
            let mut writer = PushWriter::new();
            assert_eq!(
                error(writer.start_element(None, local, &[], &[])),
                "local name is not an XML NCName",
                "{local:?}"
            );
        }
        let mut writer = PushWriter::new();
        assert_eq!(
            error(writer.start_element(None, "éa!", &[], &[])),
            "local name is not an XML NCName"
        );
        let invalid_namespace = [SinkNs {
            prefix: Some("bad:name"),
            uri: "urn:test",
        }];
        assert_eq!(
            error(writer.start_element(None, "root", &[], &invalid_namespace)),
            "namespace prefix is not an XML NCName"
        );
        let mut writer = PushWriter::new();
        assert_eq!(
            error(writer.start_element(Some("missing"), "root", &[], &[])),
            "element prefix is not bound to a namespace"
        );
        writer.start_element(None, "root", &[], &[]).unwrap();
        let attribute = [SinkAttr {
            prefix: Some("missing"),
            local: "value",
            value: "x",
        }];
        assert_eq!(
            error(writer.start_element(None, "child", &attribute, &[])),
            "attribute prefix is not bound to a namespace"
        );
        assert_eq!(
            error(writer.end_element(Some("missing"), "root")),
            "end-element prefix is not bound to a namespace"
        );
        assert_eq!(
            error(writer.text("\u{1}")),
            "text contains a character illegal in XML"
        );
        assert_eq!(
            error(writer.text("\u{ffff}")),
            "text contains a character illegal in XML"
        );

        let mut xml_prefix =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        xml_prefix
            .start_element(Some("xml"), "root", &[], &[])
            .unwrap();
        xml_prefix.end_element(Some("xml"), "root").unwrap();
        assert_eq!(xml(xml_prefix), "<xml:root></xml:root>");

        let mut reserved = PushWriter::new();
        assert_eq!(
            error(reserved.start_element(Some("xmlns"), "root", &[], &[])),
            "the xmlns prefix is reserved for namespace declarations"
        );
        let xml_and_plain = [
            SinkAttr {
                prefix: Some("xml"),
                local: "lang",
                value: "en",
            },
            SinkAttr {
                prefix: None,
                local: "lang",
                value: "plain",
            },
        ];
        reserved
            .start_element(None, "root", &xml_and_plain, &[])
            .unwrap();

        let namespaces = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:p",
            },
            SinkNs {
                prefix: Some("q"),
                uri: "urn:q",
            },
        ];
        let mut writer = PushWriter::new();
        writer
            .start_element(Some("p"), "root", &[], &namespaces)
            .unwrap();
        assert_eq!(
            error(writer.end_element(Some("p"), "xxxx")),
            "end tag does not match the innermost open element"
        );
        assert_eq!(
            error(writer.end_element(Some("q"), "root")),
            "end tag does not match the innermost open element"
        );
    }

    #[test]
    fn prefixed_end_tag_with_matching_separator_but_shorter_name_is_rejected() {
        let mut writer = PushWriter::new();
        let namespaces = [SinkNs {
            prefix: Some("a"),
            uri: "urn:a",
        }];
        writer
            .start_element(Some("a"), "bc", &[], &namespaces)
            .unwrap();
        let error = writer.end_element(Some("a"), "c").unwrap_err();
        assert_eq!(
            validation_message(&error),
            "end tag does not match the innermost open element"
        );
    }

    #[test]
    fn basic_element_with_attr_and_text() {
        let s = serialize(|w| {
            w.start_element(
                None,
                "a",
                &[SinkAttr {
                    prefix: None,
                    local: "x",
                    value: "1",
                }],
                &[],
            )?;
            w.text("hi & <there>")?;
            w.end_element(None, "a")
        });
        assert_eq!(s, r#"<a x="1">hi &amp; &lt;there&gt;</a>"#);
    }

    #[test]
    fn attribute_escaping() {
        let s = serialize(|w| {
            w.start_element(
                None,
                "a",
                &[SinkAttr {
                    prefix: None,
                    local: "v",
                    value: "a\"b<c>&\td",
                }],
                &[],
            )?;
            w.end_element(None, "a")
        });
        assert_eq!(s, r#"<a v="a&quot;b&lt;c&gt;&amp;&#9;d"></a>"#);
    }

    #[test]
    fn namespaces_written() {
        let s = serialize(|w| {
            w.start_element(
                Some("p"),
                "a",
                &[],
                &[SinkNs {
                    prefix: Some("p"),
                    uri: "urn:x",
                }],
            )?;
            w.end_element(Some("p"), "a")
        });
        assert_eq!(s, r#"<p:a xmlns:p="urn:x"></p:a>"#);
    }

    #[test]
    fn cdata_split_on_terminator() {
        let s = serialize(|w| {
            w.start_element(None, "a", &[], &[])?;
            w.cdata("x]]>y")?;
            w.end_element(None, "a")
        });
        assert_eq!(s, "<a><![CDATA[x]]]]><![CDATA[>y]]></a>");
    }

    #[test]
    fn indentation() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(Some("  ".into()))
                .with_write_declaration(false),
        );
        w.start_element(None, "r", &[], &[]).unwrap();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.end_element(None, "a").unwrap();
        w.start_element(None, "b", &[], &[]).unwrap();
        w.text("t").unwrap();
        w.end_element(None, "b").unwrap();
        w.end_element(None, "r").unwrap();
        let s = xml(w);
        assert_eq!(s, "<r>\n  <a></a>\n  <b>t</b>\n</r>");
    }

    #[test]
    fn round_trip_via_reader() {
        // Parse then re-serialize; the result must itself re-parse to the same events.
        let input = r#"<r xmlns:p="urn:x"><p:a k="v">t&amp;t</p:a><!--c--><?pi d?><b/></r>"#;
        let mut reader = StringEventReader::from_str(input);
        let mut writer = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false),
        );
        crate::reader::drive(&mut reader, &mut writer).unwrap();
        let out = xml(writer);
        assert_eq!(
            out,
            r#"<r xmlns:p="urn:x"><p:a k="v">t&amp;t</p:a><!--c--><?pi d?><b></b></r>"#
        );
    }

    #[test]
    fn round_trip_is_idempotent() {
        let input = "<r><a>1</a><a>2</a></r>";
        let once = reserialize(input);
        let twice = reserialize(&once);
        assert_eq!(once, twice);
    }

    fn reserialize(input: &str) -> String {
        let mut reader = StringEventReader::from_str(input);
        let mut writer = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false),
        );
        crate::reader::drive(&mut reader, &mut writer).unwrap();
        xml(writer)
    }

    #[test]
    fn numeric_text_uses_round_trippable_fast_formatters() {
        let mut w =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        w.start_element(None, "n", &[], &[]).unwrap();
        w.text_i64(-9_223_372_036_854_775_808).unwrap();
        w.text(" ").unwrap();
        w.text_u64(18_446_744_073_709_551_615).unwrap();
        w.text(" ").unwrap();
        w.text_f64(1.25e-10).unwrap();
        w.end_element(None, "n").unwrap();

        let out = xml(w);
        assert_eq!(
            out,
            "<n>-9223372036854775808 18446744073709551615 1.25e-10</n>"
        );
        let body = out
            .strip_prefix("<n>")
            .unwrap()
            .strip_suffix("</n>")
            .unwrap();
        let mut parts = body.split(' ');
        assert_eq!(parts.next().unwrap().parse::<i64>().unwrap(), i64::MIN);
        assert_eq!(parts.next().unwrap().parse::<u64>().unwrap(), u64::MAX);
        assert_eq!(parts.next().unwrap().parse::<f64>().unwrap(), 1.25e-10);
        assert!(parts.next().is_none());
    }

    #[test]
    fn bom_and_encoding_options() {
        let mut utf8 = PushWriter::with_options(
            &WriterOptions::default()
                .with_write_declaration(false)
                .with_write_bom(true),
        );
        utf8.start_element(None, "r", &[], &[]).unwrap();
        utf8.end_element(None, "r").unwrap();
        assert_eq!(utf8.into_pending(), b"\xEF\xBB\xBF<r></r>");

        let mut utf16 = PushWriter::with_options(
            &WriterOptions::default()
                .with_write_declaration(false)
                .with_write_bom(true)
                .with_encoding(OutputEncoding::Utf16Le),
        );
        utf16.start_element(None, "r", &[], &[]).unwrap();
        utf16.text("é").unwrap();
        utf16.end_element(None, "r").unwrap();
        assert_eq!(
            utf16.into_pending(),
            vec![
                0xFF, 0xFE, b'<', 0, b'r', 0, b'>', 0, 0xE9, 0, b'<', 0, b'/', 0, b'r', 0, b'>', 0,
            ]
        );

        let mut utf16be = PushWriter::with_options(
            &WriterOptions::default()
                .with_write_declaration(false)
                .with_write_bom(true)
                .with_encoding(OutputEncoding::Utf16Be),
        );
        utf16be.start_element(None, "r", &[], &[]).unwrap();
        utf16be.text("é").unwrap();
        utf16be.end_element(None, "r").unwrap();
        assert_eq!(
            utf16be.into_pending(),
            vec![
                0xFE, 0xFF, 0, b'<', 0, b'r', 0, b'>', 0, 0xE9, 0, b'<', 0, b'/', 0, b'r', 0, b'>',
            ]
        );
    }

    #[test]
    fn duplicate_namespace_declarations_can_be_omitted() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_write_declaration(false)
                .with_omit_duplicate_namespaces(true),
        );
        let ns = [SinkNs {
            prefix: Some("p"),
            uri: "urn:x",
        }];
        w.start_element(Some("p"), "r", &[], &ns).unwrap();
        w.start_element(Some("p"), "a", &[], &ns).unwrap();
        w.end_element(Some("p"), "a").unwrap();
        w.end_element(Some("p"), "r").unwrap();
        assert_eq!(xml(w), r#"<p:r xmlns:p="urn:x"><p:a></p:a></p:r>"#);
    }

    #[test]
    fn namespace_duplicate_omission_respects_shadowing() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_write_declaration(false)
                .with_omit_duplicate_namespaces(true),
        );
        let x = [SinkNs {
            prefix: Some("p"),
            uri: "urn:x",
        }];
        let y = [SinkNs {
            prefix: Some("p"),
            uri: "urn:y",
        }];
        w.start_element(Some("p"), "r", &[], &x).unwrap();
        w.start_element(Some("p"), "a", &[], &y).unwrap();
        w.start_element(Some("p"), "b", &[], &x).unwrap();
        w.end_element(Some("p"), "b").unwrap();
        w.end_element(Some("p"), "a").unwrap();
        w.start_element(Some("p"), "c", &[], &x).unwrap();
        w.end_element(Some("p"), "c").unwrap();
        w.end_element(Some("p"), "r").unwrap();
        assert_eq!(
            xml(w),
            r#"<p:r xmlns:p="urn:x"><p:a xmlns:p="urn:y"><p:b xmlns:p="urn:x"></p:b></p:a><p:c></p:c></p:r>"#
        );
    }

    #[test]
    fn duplicate_default_namespace_omission_tracks_scope_uri() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_write_declaration(false)
                .with_omit_duplicate_namespaces(true),
        );
        let x = [SinkNs {
            prefix: None,
            uri: "urn:x",
        }];
        let y = [SinkNs {
            prefix: None,
            uri: "urn:y",
        }];

        w.start_element(None, "r", &[], &x).unwrap();
        w.start_element(None, "same", &[], &x).unwrap();
        w.end_element(None, "same").unwrap();
        w.start_element(None, "changed", &[], &y).unwrap();
        w.end_element(None, "changed").unwrap();
        w.end_element(None, "r").unwrap();

        assert_eq!(
            xml(w),
            r#"<r xmlns="urn:x"><same></same><changed xmlns="urn:y"></changed></r>"#
        );
    }

    #[test]
    fn prefix_scope_validation_uses_current_and_new_namespace_bindings() {
        let mut w =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        let ns = [SinkNs {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        w.start_element(Some("p"), "root", &[], &ns).unwrap();
        w.start_element(Some("p"), "child", &[], &[]).unwrap();
        w.end_element(Some("p"), "child").unwrap();
        w.start_element(Some("xml"), "lang", &[], &[]).unwrap();
        w.end_element(Some("xml"), "lang").unwrap();
        w.end_element(Some("p"), "root").unwrap();
        assert_eq!(
            xml(w),
            r#"<p:root xmlns:p="urn:p"><p:child></p:child><xml:lang></xml:lang></p:root>"#
        );

        let mut bad =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        assert!(bad.start_element(Some("p"), "missing", &[], &[]).is_err());
        assert!(bad.end_element(Some("p"), "missing").is_err());
    }

    #[test]
    fn mixed_content_is_not_reformatted() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(Some("  ".into()))
                .with_write_declaration(false),
        );
        w.start_element(None, "p", &[], &[]).unwrap();
        w.text("hello ").unwrap();
        w.start_element(None, "b", &[], &[]).unwrap();
        w.text("world").unwrap();
        w.end_element(None, "b").unwrap();
        w.comment("c").unwrap();
        w.processing_instruction("pi", "d").unwrap();
        w.text("!").unwrap();
        w.end_element(None, "p").unwrap();
        assert_eq!(xml(w), "<p>hello <b>world</b><!--c--><?pi d?>!</p>");
    }
    #[test]
    fn convenience_constructors_and_declaration() {
        // default options write a declaration
        let mut w = PushWriter::new();
        let decl = Declaration {
            version: Some("1.0".into()),
            encoding: Some("UTF-8".into()),
            standalone: Some(true),
        };
        w.start_document(Some(&decl)).unwrap();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.end_element(None, "a").unwrap();
        w.end_document().unwrap();
        let out = xml(w);
        assert!(out.starts_with(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#));

        // A fresh byte-vector writer has no output.
        let sw = PushWriter::new();
        assert_eq!(sw.into_pending(), [] as [u8; 0]);
        let vw = PushWriter::new();
        assert_eq!(vw.into_pending(), [] as [u8; 0]);

        // default options via WriterOptions::default()
        let _ = WriterOptions::default();
    }

    #[test]
    fn doctype_comment_pi_standalone_no() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(true),
        );
        let decl = Declaration {
            version: None,
            encoding: None,
            standalone: Some(false),
        };
        w.start_document(Some(&decl)).unwrap();
        w.doctype("html", Some("-//W3C//DTD"), Some("x.dtd"))
            .unwrap();
        w.doctype("only", None, Some("sys.dtd")).unwrap();
        w.doctype("bare", None, None).unwrap();
        w.start_element(None, "r", &[], &[]).unwrap();
        w.comment("a comment").unwrap();
        w.processing_instruction("target", "data").unwrap();
        w.processing_instruction("empty", "").unwrap();
        w.cdata("plain").unwrap();
        w.end_element(None, "r").unwrap();
        w.end_document().unwrap();
        let out = xml(w);
        assert!(out.contains(r#"standalone="no""#));
        assert!(out.contains("<!DOCTYPE html PUBLIC"));
        assert!(out.contains("<!DOCTYPE only SYSTEM"));
        assert!(out.contains("<!DOCTYPE bare>"));
        assert!(out.contains("<!--a comment-->"));
        assert!(out.contains("<?target data?>"));
        assert!(out.contains("<?empty?>"));
    }

    #[test]
    fn public_doctype_without_system_id_is_rejected() {
        let mut w = PushWriter::new();
        let err = w.doctype("html", Some("-//W3C//DTD"), None).unwrap_err();
        assert_eq!(
            validation_message(&err),
            "a PUBLIC DOCTYPE requires a system identifier"
        );
    }

    #[test]
    fn element_prefix_that_is_not_an_ncname_is_rejected() {
        let mut w = PushWriter::new();
        let err = w.start_element(Some("p:x"), "local", &[], &[]).unwrap_err();
        assert_eq!(validation_message(&err), "name prefix is not an XML NCName");
    }

    #[test]
    fn attribute_prefix_that_is_not_an_ncname_is_rejected() {
        let mut w = PushWriter::new();
        let attrs = [SinkAttr {
            prefix: Some("a:b"),
            local: "x",
            value: "v",
        }];
        let err = w.start_element(None, "root", &attrs, &[]).unwrap_err();
        assert_eq!(validation_message(&err), "name prefix is not an XML NCName");
    }

    #[test]
    fn indented_comment_and_pi() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(Some("  ".into()))
                .with_write_declaration(false),
        );
        w.start_element(None, "r", &[], &[]).unwrap();
        w.comment("c").unwrap();
        w.processing_instruction("p", "d").unwrap();
        w.end_element(None, "r").unwrap();
        let out = xml(w);
        assert!(out.contains("\n  <!--c-->"));
        assert!(out.contains("\n  <?p d?>"));
    }

    #[test]
    fn declaration_omitted_when_disabled() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false),
        );
        w.start_document(None).unwrap();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.end_element(None, "a").unwrap();
        assert_eq!(xml(w), "<a></a>");
    }

    #[test]
    fn escaping_edge_bytes_and_default_ns_and_toplevel_pi() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(true),
        );
        // declaration with no standalone (covers the skipped-standalone continuation)
        let decl = Declaration {
            version: Some("1.0".into()),
            encoding: Some("UTF-8".into()),
            standalone: None,
        };
        w.start_document(Some(&decl)).unwrap();
        // top-level PI and comment (empty element stack)
        w.processing_instruction("pi", "d").unwrap();
        w.comment("top-level").unwrap();
        // default-namespace declaration + attribute with tab/newline/carriage-return
        let ns = [SinkNs {
            prefix: None,
            uri: "urn:x",
        }];
        let attrs = [SinkAttr {
            prefix: None,
            local: "a",
            value: "x\ty\nz\rw",
        }];
        w.start_element(None, "r", &attrs, &ns).unwrap();
        // text with carriage return
        w.text("line\rmore").unwrap();
        // cdata containing a terminator to force the split path
        w.cdata("a]]>b").unwrap();
        w.end_element(None, "r").unwrap();
        w.end_document().unwrap();
        let out = xml(w);
        assert!(out.contains(r#"xmlns="urn:x""#));
        assert!(out.contains("&#9;"));
        assert!(out.contains("&#10;"));
        assert!(out.contains("&#13;"));
        assert!(out.contains("]]]]><![CDATA[>b"));
        assert!(!out.contains("standalone"));
    }

    #[test]
    fn illegal_control_characters_are_rejected() {
        let mut w = PushWriter::new();
        w.start_element(None, "r", &[], &[]).unwrap();
        assert!(w.text("bad\u{1}char").is_err(), "control char in text");
        assert!(w.cdata("bad\u{0}").is_err(), "NUL in cdata");
        assert!(w.text("ok\ttab\nnewline").is_ok());
        let mut w2 = PushWriter::new();
        assert!(
            w2.start_element(
                None,
                "r",
                &[SinkAttr {
                    prefix: None,
                    local: "a",
                    value: "x\u{8}y"
                }],
                &[]
            )
            .is_err(),
            "control char in attribute value"
        );
    }

    #[test]
    fn namespace_uri_control_characters_are_rejected() {
        let bad_ns = [SinkNs {
            prefix: Some("p"),
            uri: "urn:\u{1}",
        }];

        let mut sync = PushWriter::new();
        assert!(
            sync.start_element(Some("p"), "r", &[], &bad_ns).is_err(),
            "sync writer emitted an invalid namespace URI"
        );
    }

    #[test]
    fn invalid_comment_and_pi_are_rejected() {
        let mut w = PushWriter::new();
        w.start_element(None, "r", &[], &[]).unwrap();
        assert!(w.comment("a--b").is_err(), "double hyphen in comment");
        assert!(w.comment("ends-").is_err(), "trailing hyphen in comment");
        assert!(w.comment("ok fine").is_ok());
        assert!(
            w.processing_instruction("t", "data ?> more").is_err(),
            "'?>' in PI data"
        );
        assert!(
            w.processing_instruction("xml", "data").is_err(),
            "'xml' PI target"
        );
        assert!(
            w.processing_instruction("1bad", "data").is_err(),
            "non-Name PI target"
        );
        assert!(w.processing_instruction("t", "clean").is_ok());
    }

    #[test]
    fn unbound_element_and_attribute_prefixes_are_rejected() {
        let mut w =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        assert!(
            w.start_element(Some("p"), "r", &[], &[]).is_err(),
            "unbound element prefix"
        );
        assert!(
            w.end_element(Some("p"), "r").is_err(),
            "unbound end-element prefix"
        );
        assert!(
            w.start_element(
                None,
                "r",
                &[SinkAttr {
                    prefix: Some("p"),
                    local: "a",
                    value: "v",
                }],
                &[],
            )
            .is_err(),
            "unbound attribute prefix"
        );

        let ns = [SinkNs {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        assert!(w.start_element(Some("p"), "r", &[], &ns).is_ok());
        assert!(w.end_element(Some("p"), "r").is_ok());
    }

    #[test]
    fn reserved_prefix_validation_matches_xml_namespace_rules() {
        let mut w =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        assert!(
            w.start_element(
                None,
                "r",
                &[SinkAttr {
                    prefix: Some("xml"),
                    local: "lang",
                    value: "en",
                }],
                &[],
            )
            .is_ok(),
            "xml attribute prefix is implicitly bound"
        );
        w.end_element(None, "r").unwrap();

        let mut xml_elem =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        assert!(
            xml_elem.start_element(Some("xml"), "r", &[], &[]).is_ok(),
            "xml element prefix is implicitly bound"
        );
        assert!(
            xml_elem.end_element(Some("xml"), "r").is_ok(),
            "xml end-element prefix is implicitly bound"
        );
        assert_eq!(xml(xml_elem), "<xml:r></xml:r>");

        let mut bad_start = PushWriter::new();
        assert!(
            bad_start
                .start_element(Some("xmlns"), "r", &[], &[])
                .is_err(),
            "xmlns element prefix is reserved and must not be used"
        );
        assert!(
            bad_start
                .start_element(
                    None,
                    "r",
                    &[SinkAttr {
                        prefix: Some("xmlns"),
                        local: "a",
                        value: "v",
                    }],
                    &[],
                )
                .is_err(),
            "xmlns attribute prefix is reserved and must not be used"
        );

        let mut bad_end = PushWriter::new();
        bad_end.start_element(None, "r", &[], &[]).unwrap();
        assert!(
            bad_end.end_element(Some("xmlns"), "r").is_err(),
            "xmlns end-element prefix is reserved and must not be used"
        );
    }

    #[test]
    fn empty_namespace_uri_does_not_bind_prefix() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default().with_omit_duplicate_namespaces(true),
        );
        w.start_document(Some(&crate::Declaration {
            version: Some("1.1".into()),
            ..Default::default()
        }))
        .unwrap();
        let empty = [SinkNs {
            prefix: Some("p"),
            uri: "",
        }];

        w.start_element(None, "r", &[], &empty).unwrap();
        assert!(
            w.start_element(Some("p"), "child", &[], &[]).is_err(),
            "an empty namespace URI declaration must not bind a prefix"
        );
        assert!(
            w.end_element(Some("p"), "r").is_err(),
            "an empty namespace URI declaration must not bind an end prefix"
        );
        w.start_element(None, "same", &[], &empty).unwrap();
        w.end_element(None, "same").unwrap();
        w.end_element(None, "r").unwrap();

        assert_eq!(
            xml(w),
            r#"<?xml version="1.1"?><r xmlns:p=""><same></same></r>"#
        );
    }

    #[test]
    fn indentation_stops_once_an_element_has_direct_text() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(Some("  ".into()))
                .with_write_declaration(false),
        );
        w.start_element(None, "p", &[], &[]).unwrap();
        w.start_element(None, "b", &[], &[]).unwrap();
        w.end_element(None, "b").unwrap();
        w.text("tail").unwrap();
        w.end_element(None, "p").unwrap();
        // The writer cannot look ahead, so the break before `<b>` is already committed when the text
        // arrives; from that point on `<p>` is left alone and its end tag is not moved onto its own
        // line. Indentation is deliberately not content-preserving (see `WriterOptions::with_indent`).
        assert_eq!(xml(w), "<p>\n  <b></b>tail</p>");
    }

    #[test]
    fn text_carriage_return_is_escaped_not_emitted_raw() {
        // Escape CR even without other special characters so parsing does not normalize it to LF.
        let out = serialize(|w| {
            w.start_element(None, "r", &[], &[])?;
            w.text("line\rmore")?;
            w.end_element(None, "r")
        });
        assert_eq!(out, "<r>line&#13;more</r>");
        assert!(
            !out.contains('\r'),
            "literal CR leaked into output: {out:?}"
        );
    }

    #[test]
    fn omit_duplicate_namespaces_dedups_within_one_element() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default().with_omit_duplicate_namespaces(true),
        );
        w.start_element(
            Some("p"),
            "r",
            &[],
            &[
                SinkNs {
                    prefix: Some("p"),
                    uri: "urn:x",
                },
                SinkNs {
                    prefix: Some("p"),
                    uri: "urn:x",
                },
            ],
        )
        .unwrap();
        w.end_element(Some("p"), "r").unwrap();
        let out = xml(w);
        assert_eq!(out.matches("xmlns:p").count(), 1, "{out}");
    }

    #[test]
    fn numeric_write_helpers() {
        let mut w = PushWriter::new();
        w.start_element(None, "n", &[], &[]).unwrap();
        w.text_i64(-7).unwrap();
        w.text_u64(8).unwrap();
        w.text_f64(1.5).unwrap();
        w.end_element(None, "n").unwrap();
        assert_eq!(xml(w), "<n>-781.5</n>");
    }

    fn serialize_with(
        options: &WriterOptions,
        build: impl FnOnce(&mut PushWriter) -> exemel::Result<()>,
    ) -> String {
        let mut w = PushWriter::with_options(options);
        build(&mut w).unwrap();
        xml(w)
    }

    #[test]
    fn end_document_starts_and_drains_empty_document() {
        // On an otherwise-empty document, end_document must still "start" it (emitting the configured
        // BOM) and drain those bytes to the sink.
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false)
                .with_write_bom(true)
                .with_encoding(OutputEncoding::Utf8),
        );
        Sink::end_document(&mut w).unwrap();
        assert_eq!(w.into_pending(), vec![0xEF, 0xBB, 0xBF]);
    }

    #[test]
    fn redundant_namespace_is_emitted_when_not_omitting_duplicates() {
        // With omit_duplicate_namespaces = false, a redundant in-scope namespace declaration on a
        // descendant must still be written: omission requires the option to be enabled, not merely
        // that the binding is already in scope.
        let s = serialize_with(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false)
                .with_omit_duplicate_namespaces(false),
            |w| {
                let ns = [SinkNs {
                    prefix: Some("p"),
                    uri: "urn:p",
                }];
                w.start_element(Some("p"), "a", &[], &ns)?;
                w.start_element(Some("p"), "b", &[], &ns)?;
                w.end_element(Some("p"), "b")?;
                w.end_element(Some("p"), "a")
            },
        );
        assert_eq!(
            s.matches(r#"xmlns:p="urn:p""#).count(),
            2,
            "redundant declaration wrongly dropped: {s}"
        );
    }

    #[test]
    fn within_element_dedup_requires_both_prefix_and_uri_to_match() {
        // With omit_duplicate_namespaces = true, two DISTINCT prefixes bound to the SAME uri on one
        // element are both genuine declarations. The within-element duplicate check must compare
        // prefix AND uri together, not either one alone.
        let s = serialize_with(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false)
                .with_omit_duplicate_namespaces(true),
            |w| {
                let ns = [
                    SinkNs {
                        prefix: Some("p"),
                        uri: "urn:x",
                    },
                    SinkNs {
                        prefix: Some("q"),
                        uri: "urn:x",
                    },
                ];
                w.start_element(Some("p"), "a", &[], &ns)?;
                w.end_element(Some("p"), "a")
            },
        );
        assert!(
            s.contains(r#"xmlns:p="urn:x""#),
            "missing first declaration: {s}"
        );
        assert!(
            s.contains(r#"xmlns:q="urn:x""#),
            "second distinct-prefix declaration wrongly deduped: {s}"
        );
    }

    #[test]
    fn indentation_nests_one_unit_per_level() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(Some("  ".into()))
                .with_write_declaration(false),
        );
        w.start_element(None, "a", &[], &[]).unwrap();
        w.start_element(None, "b", &[], &[]).unwrap();
        w.start_element(None, "c", &[], &[]).unwrap();
        w.text("t").unwrap();
        w.end_element(None, "c").unwrap();
        w.end_element(None, "b").unwrap();
        w.end_element(None, "a").unwrap();
        assert_eq!(xml(w), "<a>\n  <b>\n    <c>t</c>\n  </b>\n</a>");
    }

    #[test]
    fn indentation_is_absent_by_default() {
        // The default must stay byte-exact, since indentation is not content-preserving.
        let mut w =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        w.start_element(None, "a", &[], &[]).unwrap();
        w.start_element(None, "b", &[], &[]).unwrap();
        w.end_element(None, "b").unwrap();
        w.end_element(None, "a").unwrap();
        assert_eq!(xml(w), "<a><b></b></a>");
    }

    #[test]
    fn indentation_covers_comments_and_processing_instructions_between_elements() {
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(Some("  ".into()))
                .with_write_declaration(false),
        );
        w.start_element(None, "r", &[], &[]).unwrap();
        w.comment("c").unwrap();
        w.processing_instruction("pi", "d").unwrap();
        w.start_element(None, "e", &[], &[]).unwrap();
        w.end_element(None, "e").unwrap();
        w.end_element(None, "r").unwrap();
        assert_eq!(xml(w), "<r>\n  <!--c-->\n  <?pi d?>\n  <e></e>\n</r>");
    }

    // Prefix resolution walks out through enclosing elements. Bindings are stored flat, with one
    // start mark per open element, so this pins both directions of that: a binding declared at the
    // root is still found many levels down, and unwinding past its declaring element takes it back
    // out of scope.
    #[test]
    fn a_root_binding_stays_in_scope_at_depth_and_leaves_scope_when_it_closes() {
        let mut w =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        let ns = [SinkNs {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        w.start_element(None, "doc", &[], &[]).unwrap();
        w.start_element(Some("p"), "root", &[], &ns).unwrap();
        for _ in 0..64 {
            let attrs = [SinkAttr {
                prefix: Some("p"),
                local: "id",
                value: "v",
            }];
            w.start_element(Some("p"), "level", &attrs, &[]).unwrap();
        }
        for _ in 0..64 {
            w.end_element(Some("p"), "level").unwrap();
        }
        w.end_element(Some("p"), "root").unwrap();

        assert!(
            w.start_element(Some("p"), "after", &[], &[]).is_err(),
            "the prefix must not outlive the element that declared it"
        );

        let xml = xml(w);
        assert_eq!(xml.matches(r#"<p:level p:id="v">"#).count(), 64);
        assert_eq!(xml.matches("xmlns:p=").count(), 1);
    }
}

#[cfg(all(test, feature = "std"))]
mod test_io_robustness {
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        reason = "test code"
    )]
    //! Robustness tests for `exemel-writer`: DOCTYPE serialization and validated name/prefix/
    //! declaration output.
    //!
    //! * A *well-formed* input whose `SYSTEM` literal is single-quoted and contains a `"` must not
    //!   re-serialize into a **live** internal DTD subset.
    //! * Element/attribute local names, namespace prefixes and XML-declaration fields are validated
    //!   so the writer cannot produce non-well-formed XML.

    use crate::sink::{SinkAttr, SinkNs};
    use crate::stream::adapters::StringEventReader;
    use exemel::Error;
    use exemel::model::Declaration;
    use exemel::{stream::WriterOptions, writer::PushWriter};
    use std::format;
    use std::prelude::rust_2024::*;

    fn writer() -> PushWriter {
        PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false),
        )
    }

    /// Drive `input` through the reader into the writer, exactly as a parse → serialize pipeline does.
    fn reserialize(input: &str) -> Result<String, Error> {
        let mut reader = StringEventReader::from_str(input);
        let mut w = PushWriter::with_options(
            &WriterOptions::default()
                .with_indent(None)
                .with_write_declaration(false),
        );
        while let Some(event) = reader.next_raw_event().transpose()? {
            crate::sink::forward_event(&event, reader.interner(), &mut w)?;
        }
        Ok(String::from_utf8(w.into_pending()).unwrap())
    }

    // ---------------------------------------------------------------------------------------------
    // StringEventReader → writer DOCTYPE injection
    // ---------------------------------------------------------------------------------------------

    /// **Attack.** The input below is *well-formed*: `SystemLiteral` allows any character except
    /// the delimiting quote, so a single-quoted literal may legally contain `"`. If the writer
    /// emitted every system identifier inside `"…"` unconditionally, re-serializing this document
    /// would close the literal early and turn the remainder of the attacker's string into **live
    /// markup** — manufacturing an `<!ENTITY xxe SYSTEM "file:///etc/passwd">` internal-subset
    /// declaration that was never present in the input. The writer must instead choose a quote that
    /// keeps the literal intact, so a parse → serialize pipeline cannot *create* an XXE payload.
    #[test]
    fn reader_to_writer_cannot_manufacture_an_internal_dtd_subset() {
        const PAYLOAD: &str = r#"ok.dtd"><!ENTITY xxe SYSTEM "file:///etc/passwd"#;
        let input = format!("<!DOCTYPE doc SYSTEM '{PAYLOAD}'><doc/>");

        let out = reserialize(&input).expect("a well-formed document must re-serialize");

        // The re-serialized document must still declare exactly one thing: the DOCTYPE. Any `<!ENTITY`
        // that has escaped the literal is a manufactured declaration.
        let doctype_end = out.find('>').expect("a DOCTYPE was emitted");
        let after_doctype = &out[..=doctype_end];
        assert!(
            !after_doctype.contains("<!ENTITY"),
            "the SYSTEM literal escaped its quotes and became live markup: {out}"
        );

        // End-to-end: re-parsing must recover the *same* system identifier, with no entity declared.
        let round_tripped =
            reserialize(&out).expect("the emitted document must itself be well-formed");
        assert_eq!(round_tripped, out, "round trip is not stable: {out}");
        assert!(
            out.contains(PAYLOAD),
            "the system identifier must survive verbatim: {out}"
        );
    }

    /// The direct writer API must apply the same quote selection.
    #[test]
    fn doctype_system_literal_with_a_double_quote_is_single_quoted() {
        let mut w = writer();
        w.doctype("doc", None, Some(r#"a"b"#))
            .expect("a double quote is legal in a single-quoted SystemLiteral");
        let out = String::from_utf8(w.into_pending()).unwrap();
        assert!(out.contains(r#"SYSTEM 'a"b'"#), "out: {out}");
    }

    /// A `SystemLiteral` can be delimited by `'` **or** `"`, so a literal containing both is not
    /// representable at all — the writer must refuse it rather than emit broken markup.
    #[test]
    fn doctype_system_literal_with_both_quote_kinds_is_rejected() {
        let mut w = writer();
        assert!(w.doctype("doc", None, Some("a\"b'c")).is_err());
    }

    /// `PubidLiteral` excludes `"` entirely (XML 1.0 §2.3), and a public identifier containing `'`
    /// must be double-quoted. Anything outside `PubidChar` must be refused.
    #[test]
    fn doctype_public_identifier_is_validated_and_quoted() {
        let mut w = writer();
        assert!(
            w.doctype("doc", Some("-//W3C//DTD\"evil"), Some("x.dtd"))
                .is_err(),
            "a double quote is not a PubidChar"
        );

        let mut w = writer();
        assert!(
            w.doctype("doc", Some("-//W3C//DTD<evil>"), Some("x.dtd"))
                .is_err(),
            "'<' and '>' are not PubidChars"
        );

        let mut w = writer();
        w.doctype("doc", Some("it's"), Some("x.dtd"))
            .expect("an apostrophe is a PubidChar");
        let out = String::from_utf8(w.into_pending()).unwrap();
        assert!(out.contains(r#"PUBLIC "it's" "x.dtd""#), "out: {out}");
    }

    /// The DOCTYPE root-element name is a `Name`; anything else escapes the declaration.
    #[test]
    fn doctype_name_is_validated() {
        let mut w = writer();
        assert!(
            w.doctype("doc><!ENTITY xxe SYSTEM \"x\"", None, None)
                .is_err()
        );
    }

    // ---------------------------------------------------------------------------------------------
    // Unvalidated names, prefixes and XML-declaration fields
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn element_and_attribute_names_are_validated() {
        let mut w = writer();
        assert!(
            w.start_element(None, "a b", &[], &[]).is_err(),
            "a space is not a NameChar"
        );

        let mut w = writer();
        assert!(
            w.start_element(None, "a:b", &[], &[]).is_err(),
            "the local part of a name is an NCName, so it cannot contain ':'"
        );

        let mut w = writer();
        assert!(
            w.start_element(None, "", &[], &[]).is_err(),
            "an empty local name is not a Name"
        );

        let mut w = writer();
        assert!(
            w.start_element(
                None,
                "a",
                &[SinkAttr {
                    prefix: None,
                    local: r#"x" onload="evil"#,
                    value: "v",
                }],
                &[],
            )
            .is_err(),
            "an attribute name must not be able to inject a second attribute"
        );
    }

    #[test]
    fn end_element_names_are_validated() {
        let mut w = writer();
        w.start_element(None, "a", &[], &[]).unwrap();
        assert!(w.end_element(None, "a b").is_err());
    }

    #[test]
    fn namespace_prefixes_are_validated() {
        let mut w = writer();
        assert!(
            w.start_element(
                None,
                "a",
                &[],
                &[SinkNs {
                    prefix: Some(r#"p" xmlns:q="urn:evil"#),
                    uri: "urn:x",
                }],
            )
            .is_err(),
            "a namespace prefix must not be able to inject a second declaration"
        );

        let mut w = writer();
        assert!(
            w.start_element(
                None,
                "a",
                &[],
                &[SinkNs {
                    prefix: Some("p q"),
                    uri: "urn:x"
                }]
            )
            .is_err()
        );
    }

    #[test]
    fn xml_declaration_fields_are_validated() {
        let mut w = PushWriter::new();
        assert!(
            w.start_document(Some(&Declaration {
                version: Some(r#"1.0"?><evil x=""#.to_string()),
                encoding: None,
                standalone: None,
            }))
            .is_err(),
            "the version pseudo-attribute must not be able to close the declaration"
        );

        let mut w = PushWriter::new();
        assert!(
            w.start_document(Some(&Declaration {
                version: None,
                encoding: Some(r#"utf-8"?><evil/><?x y="#.to_string()),
                standalone: None,
            }))
            .is_err(),
            "the encoding pseudo-attribute must not be able to close the declaration"
        );

        // Legal values still work.
        let mut w = PushWriter::new();
        w.start_document(Some(&Declaration {
            version: Some("1.1".to_string()),
            encoding: Some("UTF-8".to_string()),
            standalone: Some(true),
        }))
        .unwrap();
        assert!(
            String::from_utf8(w.into_pending())
                .unwrap()
                .contains(r#"<?xml version="1.1" encoding="UTF-8" standalone="yes"?>"#)
        );
    }

    /// Whatever the writer accepts must re-parse; whatever it cannot represent must be an error.
    #[test]
    fn every_accepted_document_re_parses() {
        let mut w = writer();
        w.doctype("doc", None, Some(r#"a"b"#)).unwrap();
        w.start_element(None, "doc", &[], &[]).unwrap();
        w.end_element(None, "doc").unwrap();
        let out = String::from_utf8(w.into_pending()).unwrap();
        assert!(
            reserialize(&out).is_ok(),
            "emitted document does not re-parse: {out}"
        );
    }

    // ---------------------------------------------------------------------------------------------
    // Structural well-formedness checks.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn an_end_tag_naming_a_different_element_is_rejected() {
        let mut w = writer();
        w.start_element(None, "a", &[], &[]).unwrap();
        let err = w.end_element(None, "b").unwrap_err();
        assert!(
            format!("{err}").contains("does not match the innermost open element"),
            "{err}"
        );

        // A prefixed name must match on both halves, and matching names still work.
        let ns = [SinkNs {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        let mut w = writer();
        w.start_element(Some("p"), "a", &[], &ns).unwrap();
        assert!(w.end_element(Some("p"), "b").is_err());
        assert!(w.end_element(Some("p"), "a").is_ok());
        assert_eq!(
            String::from_utf8(w.into_pending()).unwrap(),
            r#"<p:a xmlns:p="urn:p"></p:a>"#
        );
    }

    #[test]
    fn an_end_tag_with_no_open_element_is_rejected() {
        let mut w = writer();
        let err = w.end_element(None, "a").unwrap_err();
        assert!(format!("{err}").contains("no open element"), "{err}");
    }

    #[test]
    fn two_attributes_with_the_same_expanded_name_are_rejected() {
        let mut w = writer();
        let dup = [
            SinkAttr {
                prefix: None,
                local: "x",
                value: "1",
            },
            SinkAttr {
                prefix: None,
                local: "x",
                value: "2",
            },
        ];
        let err = w.start_element(None, "e", &dup, &[]).unwrap_err();
        assert!(format!("{err}").contains("duplicate attribute"), "{err}");
    }

    #[test]
    fn two_attributes_collide_by_expanded_name_not_by_qualified_name() {
        let ns = [
            SinkNs {
                prefix: Some("a"),
                uri: "urn:same",
            },
            SinkNs {
                prefix: Some("b"),
                uri: "urn:same",
            },
            SinkNs {
                prefix: Some("c"),
                uri: "urn:other",
            },
        ];
        let attr = |prefix| SinkAttr {
            prefix: Some(prefix),
            local: "x",
            value: "v",
        };

        // Different prefixes, same URI: a collision the qualified names do not reveal.
        let mut w = writer();
        assert!(
            w.start_element(None, "e", &[attr("a"), attr("b")], &ns)
                .is_err()
        );

        // Different URIs: not a collision, despite the identical local names.
        let mut w = writer();
        w.start_element(None, "e", &[attr("a"), attr("c")], &ns)
            .unwrap();
        w.end_element(None, "e").unwrap();
        assert!(reserialize(&String::from_utf8(w.into_pending()).unwrap()).is_ok());
    }

    #[test]
    fn an_unprefixed_attribute_does_not_collide_with_a_prefixed_one_bound_to_the_default_namespace()
    {
        // Unprefixed attributes are in no namespace whatever the default declaration says, so these two
        // have distinct expanded names and both must be accepted.
        let ns = [
            SinkNs {
                prefix: None,
                uri: "urn:d",
            },
            SinkNs {
                prefix: Some("d"),
                uri: "urn:d",
            },
        ];
        let mut w = writer();
        w.start_element(
            None,
            "e",
            &[
                SinkAttr {
                    prefix: None,
                    local: "x",
                    value: "1",
                },
                SinkAttr {
                    prefix: Some("d"),
                    local: "x",
                    value: "2",
                },
            ],
            &ns,
        )
        .unwrap();
        w.end_element(None, "e").unwrap();
        assert!(reserialize(&String::from_utf8(w.into_pending()).unwrap()).is_ok());
    }

    #[test]
    fn a_second_root_or_trailing_text_is_rejected_once_a_document_has_been_declared() {
        let mut w = writer();
        w.start_document(None).unwrap();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.end_element(None, "a").unwrap();
        let err = w.start_element(None, "b", &[], &[]).unwrap_err();
        assert!(format!("{err}").contains("exactly one root"), "{err}");

        let mut w = writer();
        w.start_document(None).unwrap();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.end_element(None, "a").unwrap();
        assert!(w.text("trailing").is_err());
        assert!(w.cdata("trailing").is_err());
    }

    #[test]
    fn a_writer_never_told_it_is_writing_a_document_still_serializes_a_forest() {
        // Fragment serialization — a subtree for c14n, an XSLT result fragment — is a supported use, so
        // the one-root rule must not apply to a writer that was never given `start_document`.
        let mut w = writer();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.end_element(None, "a").unwrap();
        w.start_element(None, "b", &[], &[]).unwrap();
        w.end_element(None, "b").unwrap();
        assert_eq!(
            String::from_utf8(w.into_pending()).unwrap(),
            "<a></a><b></b>"
        );
    }
}

#[cfg(all(test, feature = "std"))]
mod test_push_round_trip {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
    //! Composing the two sans-I/O cores into a byte-in/byte-out pipeline.
    //!
    //! This is the end-to-end proof that neither core has a hidden "wait for the whole document" step:
    //! bytes are pushed into the reader a chunk at a time, each event is handed straight to the writer,
    //! and the writer is drained after every chunk. If either side buffered the document, peak memory
    //! would track the document size instead of the chunk size.

    use std::fmt::Write;
    use std::panic;
    use std::prelude::rust_2024::*;

    use crate::reader::{PushReader, PushReaderStep};
    use crate::sink::forward_event;
    use crate::writer::PushWriter;

    /// Feed `doc` through reader core to writer core in `chunk`-byte steps, returning the serialized
    /// output and the peak bytes held in the two buffers at any moment.
    fn round_trip(doc: &str, chunk: usize) -> (String, usize) {
        let mut reader = PushReader::new();
        let mut writer = PushWriter::new();

        let mut input = String::new();
        let mut output: Vec<u8> = Vec::new();
        let mut rest = doc;
        let mut high_water = 0;

        loop {
            let complete = rest.is_empty();
            loop {
                match reader.next_owned_event(&input, complete) {
                    PushReaderStep::Event(event) => {
                        // The shared forwarder, so this pipeline cannot drift from any other.
                        forward_event(&event, reader.interner(), &mut writer).unwrap();
                        let consumed = reader.consumed();
                        if consumed > 0 {
                            reader.release_consumed(&input, consumed);
                            input.drain(..consumed);
                        }
                    }
                    PushReaderStep::NeedResource(_) => panic!("reader suspended without opting in"),
                    PushReaderStep::NeedMore => break,
                    PushReaderStep::Eof => {
                        writer.end_document().unwrap();
                        writer.drain_into(&mut output).unwrap();
                        return (String::from_utf8(output).unwrap(), high_water);
                    }
                    PushReaderStep::Error(e) => panic!("chunk {chunk}: {e}"),
                }
            }
            assert!(!complete, "a complete input must end in Eof or Error");

            writer.drain_into(&mut output).unwrap();

            let mut take = chunk.min(rest.len());
            while take < rest.len() && !rest.is_char_boundary(take) {
                take += 1;
            }
            let (next, remainder) = rest.split_at(take);
            input.push_str(next);
            rest = remainder;

            high_water = high_water.max(input.len() + writer.pending().len());
        }
    }

    /// A round-trip must be independent of where the caller split the input.
    #[test]
    fn a_chunk_wise_round_trip_is_independent_of_chunk_size() {
        let doc = "<catalog count=\"2\"><item id=\"1\">a &amp; b</item>\
               <!-- note --><item id=\"2\"><![CDATA[<raw>]]></item></catalog>";

        let (whole, _) = round_trip(doc, doc.len());
        assert!(whole.contains("a &amp; b"), "{whole}");

        for chunk in [1, 2, 3, 7, 16, 64] {
            let (chunked, _) = round_trip(doc, chunk);
            assert_eq!(chunked, whole, "chunk size {chunk} changed the output");
        }
    }

    /// The composed pipeline must run in memory set by the chunk size, not the document size.
    #[test]
    fn a_chunk_wise_round_trip_runs_in_bounded_memory() {
        let mut doc = String::from("<catalog>");
        for i in 0..30_000 {
            write!(doc, "<item id=\"{i}\">value {i}</item>").unwrap();
        }
        doc.push_str("</catalog>");

        let (output, high_water) = round_trip(&doc, 4096);

        assert!(
            output.len() > 800_000,
            "expected a large document, got {}",
            output.len()
        );
        assert!(
            high_water < 64 * 1024,
            "peak buffered bytes ({high_water}) should track the 4 KiB chunk size, \
         not the {} byte document",
            doc.len()
        );
    }
}

#[cfg(all(test, feature = "std"))]
mod test_push_writer {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
    //! The sans-I/O writer core.
    //!
    //! [`PushWriter`] shares serialization with `IoEventWriter`, so these tests pin the
    //! properties that only matter once it is driven by hand: the caller owning the buffer, and a
    //! terminator that refuses to produce a truncated document.

    use crate::sink::{Sink, SinkAttr, SinkNs};
    use core::str;
    use exemel::{stream::WriterOptions, stream::adapters::IoEventWriter, writer::PushWriter};
    use std::io::{self, Write};
    use std::prelude::rust_2024::*;
    use std::{format, panic};

    fn text_of(w: &PushWriter) -> &str {
        str::from_utf8(w.pending()).expect("utf-8 output")
    }

    #[test]
    fn out_of_range_consumption_preserves_pending_bytes() {
        let mut writer = PushWriter::new();
        writer.start_element(None, "root", &[], &[]).unwrap();
        writer.text("a&b").unwrap();
        writer.end_element(None, "root").unwrap();
        let expected = writer.pending().to_vec();
        assert!(writer.consume_pending(expected.len() + 1).is_err());
        assert_eq!(writer.pending(), expected);
    }

    #[test]
    fn failed_drain_preserves_exact_unwritten_suffix_for_retry() {
        struct PartialThenFail {
            written: Vec<u8>,
            first: bool,
        }

        impl Write for PartialThenFail {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if !self.first {
                    return Err(io::Error::other("temporary output failure"));
                }
                self.first = false;
                let count = buf.len().min(3);
                self.written.extend_from_slice(&buf[..count]);
                Ok(count)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut writer = PushWriter::new();
        writer.start_document(None).unwrap();
        writer.start_element(None, "root", &[], &[]).unwrap();
        writer.text("a&b").unwrap();
        writer.end_element(None, "root").unwrap();
        let expected = writer.pending().to_vec();
        let mut destination = PartialThenFail {
            written: Vec::new(),
            first: true,
        };
        assert!(writer.drain_into(&mut destination).is_err());
        assert_eq!(destination.written, expected[..3]);
        assert_eq!(writer.pending(), &expected[3..]);
        let mut rest = Vec::new();
        writer.drain_into(&mut rest).unwrap();
        destination.written.extend_from_slice(&rest);
        assert_eq!(destination.written, expected);
        assert_eq!(writer.pending(), b"");
        assert_eq!(writer.into_pending(), [] as [u8; 0]);
    }

    #[test]
    fn interrupted_drain_retries_without_duplicating_output() {
        #[derive(Default)]
        struct InterruptedWrites {
            written: Vec<u8>,
            interrupt: bool,
        }

        impl Write for InterruptedWrites {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.interrupt = !self.interrupt;
                if self.interrupt {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let count = buf.len().min(3);
                self.written.extend_from_slice(&buf[..count]);
                Ok(count)
            }

            fn flush(&mut self) -> io::Result<()> {
                panic!("draining must not flush");
            }
        }

        let mut writer = PushWriter::new();
        writer.text("hello & goodbye").unwrap();
        let expected = writer.pending().to_vec();
        let mut destination = InterruptedWrites::default();
        writer.drain_into(&mut destination).unwrap();
        assert_eq!(destination.written, expected);
        assert_eq!(writer.pending(), b"");
    }

    #[test]
    fn partial_consumption_survives_new_events_and_into_pending() {
        let mut writer = PushWriter::new();
        writer.start_element(None, "root", &[], &[]).unwrap();
        let first = writer.pending().to_vec();
        writer.consume_pending(2).unwrap();
        writer.text("hello").unwrap();
        let expected = [first[2..].to_vec(), b"hello".to_vec()].concat();
        assert_eq!(writer.pending(), expected);
        assert_eq!(writer.into_pending(), expected);
    }

    #[test]
    fn zero_length_write_does_not_lose_pending_output() {
        struct WriteZero;
        impl Write for WriteZero {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Ok(0)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut writer = PushWriter::new();
        writer.text("hello").unwrap();
        let error = writer.drain_into(&mut WriteZero).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert_eq!(writer.pending(), b"hello");
    }

    // ---- Terminating a document ------------------------------------------------------------

    /// Without this check a forgotten `end_element` yields a silently truncated document, which is
    /// well-formed-looking prefix bytes that no parser will accept.
    #[test]
    fn finish_rejects_a_document_with_unclosed_elements() {
        let mut w = PushWriter::new();
        w.start_document(None).unwrap();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.start_element(None, "b", &[], &[]).unwrap();

        let error = w
            .end_document()
            .expect_err("unclosed elements must be rejected");
        let message = error.context().unwrap();
        assert!(message.contains('b'), "{message}");
        assert!(message.contains('a'), "{message}");
        assert!(
            message.find('b') < message.find('a'),
            "the innermost element should be named first: {message}"
        );
    }

    #[test]
    fn finish_accepts_a_balanced_document() {
        let mut w = PushWriter::new();
        w.start_document(None).unwrap();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.text("x").unwrap();
        w.end_element(None, "a").unwrap();

        w.end_document().unwrap();
        assert_eq!(text_of(&w), r#"<?xml version="1.0"?><a>x</a>"#);
    }

    /// An empty document has nothing open, so terminating it is not an error.
    #[test]
    fn finish_accepts_a_document_with_no_elements() {
        let mut w = PushWriter::new();
        w.start_document(None).unwrap();
        w.end_document().unwrap();
    }

    #[test]
    fn push_writer_default_forwards_sink_events() {
        let mut w = PushWriter::default();

        Sink::start_document(&mut w, None).unwrap();
        Sink::doctype(&mut w, "root", None, None).unwrap();
        Sink::start_element(&mut w, None, "root", &[], &[]).unwrap();
        Sink::text(&mut w, "&\r>").unwrap();
        Sink::processing_instruction(&mut w, "pi", "data").unwrap();
        Sink::end_element(&mut w, None, "root").unwrap();
        Sink::end_document(&mut w).unwrap();

        assert_eq!(
            text_of(&w),
            "<?xml version=\"1.0\"?>\n<!DOCTYPE root><root>&amp;&#13;&gt;<?pi data?></root>"
        );
    }

    #[test]
    fn numeric_and_markup_content_control_indentation_state() {
        for (kind, expected) in [(0, "1"), (1, "1"), (2, "1.0")] {
            let mut writer = PushWriter::with_options(
                &WriterOptions::default()
                    .with_write_declaration(false)
                    .with_indent(Some("  ".into())),
            );
            writer.start_element(None, "root", &[], &[]).unwrap();
            match kind {
                0 => writer.text_i64(1),
                1 => writer.text_u64(1),
                _ => writer.text_f64(1.0),
            }
            .unwrap();
            writer.start_element(None, "inline", &[], &[]).unwrap();
            writer.end_element(None, "inline").unwrap();
            writer.end_element(None, "root").unwrap();
            assert_eq!(
                str::from_utf8(writer.pending()).unwrap(),
                format!("<root>{expected}<inline></inline></root>")
            );
        }

        let mut writer = PushWriter::with_options(
            &WriterOptions::default()
                .with_write_declaration(false)
                .with_indent(Some("  ".into())),
        );
        writer.start_element(None, "root", &[], &[]).unwrap();
        writer.cdata("x").unwrap();
        writer.comment("c").unwrap();
        writer.processing_instruction("p", "").unwrap();
        writer.end_element(None, "root").unwrap();
        assert_eq!(writer.pending(), b"<root><![CDATA[x]]><!--c--><?p?></root>");

        for processing_instruction in [false, true] {
            let mut writer = PushWriter::with_options(
                &WriterOptions::default()
                    .with_write_declaration(false)
                    .with_indent(Some("  ".into())),
            );
            writer.start_element(None, "root", &[], &[]).unwrap();
            if processing_instruction {
                writer.processing_instruction("p", "").unwrap();
            } else {
                writer.comment("c").unwrap();
            }
            writer.end_element(None, "root").unwrap();
            let markup = if processing_instruction {
                "<?p?>"
            } else {
                "<!--c-->"
            };
            assert_eq!(
                str::from_utf8(writer.pending()).unwrap(),
                format!("<root>\n  {markup}\n</root>")
            );
        }

        let mut carriage_returns =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        carriage_returns.text("\r<&\r").unwrap();
        assert_eq!(carriage_returns.pending(), b"&#13;&lt;&amp;&#13;");
    }

    #[test]
    fn finish_error_lists_every_open_element_with_exact_punctuation() {
        let mut writer = PushWriter::new();
        writer.start_element(None, "outer", &[], &[]).unwrap();
        writer.start_element(None, "middle", &[], &[]).unwrap();
        writer.start_element(None, "inner", &[], &[]).unwrap();
        assert_eq!(
            writer.end_document().unwrap_err().context().unwrap(),
            "document ends with unclosed elements: inner, middle, outer"
        );
    }

    #[test]
    fn open_elements_reports_the_current_depth() {
        let mut w = PushWriter::new();
        assert_eq!(w.open_elements().len(), 0);

        w.start_element(
            Some("p"),
            "outer",
            &[],
            &[SinkNs {
                prefix: Some("p"),
                uri: "urn:x",
            }],
        )
        .unwrap();
        w.start_element(None, "inner", &[], &[]).unwrap();
        assert_eq!(w.open_elements().collect::<Vec<_>>(), ["p:outer", "inner"]);

        w.end_element(None, "inner").unwrap();
        assert_eq!(w.open_elements().collect::<Vec<_>>(), ["p:outer"]);
    }

    // ---- The caller owns the buffer ---------------------------------------------------------

    /// Nothing drains implicitly. This is the property that lets a caller serialize a document of any
    /// size in bounded memory, so it is worth pinning: if the core ever started draining or discarding
    /// on its own, a caller reading `pending()` would silently lose output.
    #[test]
    fn nothing_is_drained_until_the_caller_drains_it() {
        let mut w = PushWriter::new();
        w.start_document(None).unwrap();
        w.start_element(None, "a", &[], &[]).unwrap();

        let after_start = w.pending().len();
        assert!(after_start > 0);

        w.text("some text").unwrap();
        assert!(
            w.pending().len() > after_start,
            "output must accumulate, not be dropped"
        );

        w.end_element(None, "a").unwrap();
        w.end_document().unwrap();
        assert_eq!(text_of(&w), r#"<?xml version="1.0"?><a>some text</a>"#);
    }

    #[test]
    fn clearing_pending_keeps_serializer_state_intact() {
        let mut w = PushWriter::new();
        w.start_element(None, "a", &[], &[]).unwrap();
        w.clear_pending();
        assert_eq!(w.pending(), b"");

        // The element is still open even though its bytes are gone, so the end tag still matches.
        w.text("x").unwrap();
        w.end_element(None, "a").unwrap();
        w.end_document().unwrap();
        assert_eq!(text_of(&w), "x</a>");
    }

    #[test]
    fn draining_into_a_sink_empties_the_buffer() {
        let mut w = PushWriter::new();
        let mut out = Vec::new();

        w.start_element(None, "a", &[], &[]).unwrap();
        w.drain_into(&mut out).unwrap();
        assert_eq!(w.pending(), b"");

        w.end_element(None, "a").unwrap();
        w.end_document().unwrap();
        w.drain_into(&mut out).unwrap();

        assert_eq!(out, b"<a></a>");
    }

    /// Draining nothing must not be an error, so callers can drain unconditionally after every event.
    #[test]
    fn draining_an_empty_buffer_is_a_no_op() {
        let mut w = PushWriter::new();
        let mut out = Vec::new();
        w.drain_into(&mut out).unwrap();
        assert_eq!(out, [] as [u8; 0]);
    }

    #[test]
    fn draining_empty_output_does_not_touch_the_sink() {
        struct RejectEveryCall;
        impl Write for RejectEveryCall {
            fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("sink must not be called"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut writer = PushWriter::new();
        writer.drain_into(&mut RejectEveryCall).unwrap();
    }

    /// A writer that fails before accepting bytes must not consume the pending bytes.
    #[test]
    fn a_failing_drain_leaves_the_output_intact() {
        let mut w = PushWriter::new();
        w.start_element(None, "a", &[], &[]).unwrap();
        let before = w.pending().to_vec();

        w.drain_into(&mut crate::io_failure::FailingWrite::new(
            io::ErrorKind::Other,
            "sink is full",
        ))
        .expect_err("sink failure surfaces");
        assert_eq!(w.pending(), before.as_slice());
    }

    #[test]
    fn short_write_then_error_keeps_only_unwritten_bytes() {
        struct ShortWriter(Vec<u8>);

        impl Write for ShortWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if !self.0.is_empty() {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "disconnected"));
                }
                self.0.push(buf[0]);
                Ok(1)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut writer = PushWriter::new();
        writer.text("hello").unwrap();
        let mut destination = ShortWriter(Vec::new());
        let error = writer.drain_into(&mut destination).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(destination.0, b"h");
        assert_eq!(writer.pending(), b"ello");
        writer.drain_into(&mut destination.0).unwrap();
        assert_eq!(destination.0, b"hello");
    }

    // ---- Bounded memory ---------------------------------------------------------------------

    /// The point of a push core: serializing a large document while draining as you go must not grow
    /// the buffer with the document. A core that buffered the whole document would fail this.
    #[test]
    fn serializing_a_large_document_runs_in_bounded_memory() {
        let mut w = PushWriter::new();
        let mut out: Vec<u8> = Vec::new();
        let mut high_water = 0;

        w.start_document(None).unwrap();
        w.start_element(None, "catalog", &[], &[]).unwrap();
        for i in 0..20_000 {
            w.start_element(
                None,
                "item",
                &[SinkAttr {
                    prefix: None,
                    local: "id",
                    value: "x",
                }],
                &[],
            )
            .unwrap();
            w.text_u64(i).unwrap();
            w.end_element(None, "item").unwrap();
            high_water = high_water.max(w.pending().len());
            w.drain_into(&mut out).unwrap();
        }
        w.end_element(None, "catalog").unwrap();
        w.end_document().unwrap();
        w.drain_into(&mut out).unwrap();

        assert!(
            out.len() > 400_000,
            "expected a large document, got {}",
            out.len()
        );
        assert!(
            high_water < 1024,
            "peak buffered bytes ({high_water}) should track the drain interval, not the document"
        );
    }

    // ---- The facades add nothing of their own -----------------------------------------------

    #[test]
    fn the_sink_facade_produces_exactly_what_the_core_produces() {
        let mut core = PushWriter::new();
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut facade = IoEventWriter::new(Vec::new(), &memory);
        let mut events = crate::stream::adapters::StringEventReader::from_str(
            r#"<!DOCTYPE root PUBLIC "pub" "sys"><p:root xmlns:p="urn:x" a="1 &lt; 2"><!-- note -->a &amp; b<![CDATA[<raw>]]><?pi data?></p:root>"#,
        );
        while let Some(event) = events.next_raw_event() {
            let event = event.unwrap();
            crate::sink::forward_event(&event, events.interner(), &mut core).unwrap();
            facade
                .push(&crate::model::XmlEvent::borrow_raw(
                    &event,
                    events.interner(),
                ))
                .unwrap();
        }
        facade.finish().unwrap();
        assert_eq!(core.pending(), facade.into_inner().unwrap());
    }

    /// Validation belongs to the core, so a hand-driven caller gets exactly the same rejections the
    /// facade has always given.
    #[test]
    fn the_core_validates_what_the_facade_validates() {
        let mut w = PushWriter::new();
        assert!(w.comment("bad -- comment").is_err());
        assert!(w.text("\u{0}").is_err());
        assert!(w.start_element(None, "1bad", &[], &[]).is_err());
        assert!(w.end_element(Some("undeclared"), "x").is_err());
        assert!(w.processing_instruction("xml", "x").is_err());
    }

    #[test]
    fn push_writer_sink_methods_forward_cdata_comment_and_finish_errors() {
        let mut writer =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        Sink::start_element(&mut writer, None, "root", &[], &[]).unwrap();
        Sink::cdata(&mut writer, "raw").unwrap();
        Sink::comment(&mut writer, "comment").unwrap();
        assert_eq!(writer.pending(), b"<root><![CDATA[raw]]><!--comment-->");
        assert_eq!(
            Sink::end_document(&mut writer)
                .unwrap_err()
                .context()
                .unwrap(),
            "document ends with unclosed elements: root"
        );
    }

    #[test]
    fn duplicate_xml_attributes_share_the_implicit_namespace() {
        let attrs = [
            SinkAttr {
                prefix: Some("xml"),
                local: "lang",
                value: "en",
            },
            SinkAttr {
                prefix: Some("xml"),
                local: "lang",
                value: "fr",
            },
        ];
        let mut w = PushWriter::new();

        let error = w
            .start_element(None, "root", &attrs, &[])
            .expect_err("xml:lang attributes have the same expanded name");
        assert!(error.context().unwrap().contains("duplicate attribute"));
    }

    #[test]
    fn large_attribute_sets_reject_duplicate_expanded_names() {
        let names = (0..33)
            .map(|index| format!("field{index}"))
            .collect::<Vec<_>>();
        let mut attrs = names
            .iter()
            .map(|local| SinkAttr {
                prefix: None,
                local,
                value: "value",
            })
            .collect::<Vec<_>>();
        PushWriter::new()
            .start_element(None, "root", &attrs, &[])
            .unwrap();

        attrs[32].local = attrs[0].local;
        let error = PushWriter::new()
            .start_element(None, "root", &attrs, &[])
            .unwrap_err();
        assert!(error.context().unwrap().contains("duplicate attribute"));
    }

    #[test]
    fn typed_write_errors_preserve_sink_failures() {
        use exemel::serialization::StreamWriteError;
        use std::error::Error as _;

        let sink = StreamWriteError::Sink(io::Error::other("destination failed"));
        assert_eq!(sink.to_string(), "destination failed");
        assert!(sink.source().is_none());
        assert_eq!(sink.sink_error().unwrap().to_string(), "destination failed");

        let mapping = StreamWriteError::<io::Error>::Encode(crate::serialization::Error::mapping(
            "unsupported value",
        ));
        assert_eq!(mapping.to_string(), "unsupported value");
        assert!(mapping.source().is_none());
        assert_eq!(
            mapping.encoding_error().unwrap().to_string(),
            "unsupported value"
        );
        assert!(sink.encoding_error().is_none());
    }

    #[test]
    fn excess_pending_consumption_explains_the_contract() {
        assert_eq!(
            crate::sink::PendingBytesError.to_string(),
            "consumed more bytes than are pending"
        );
    }

    #[test]
    fn push_writer_accepts_owned_string_inputs() {
        let mut writer = PushWriter::new();
        writer
            .start_element(None, String::from("root"), &[], &[])
            .unwrap();
        writer.text(Box::<str>::from("hello & goodbye")).unwrap();
        writer.comment(String::from("note")).unwrap();
        writer.cdata(String::from("raw")).unwrap();
        writer
            .processing_instruction(String::from("target"), String::from("data"))
            .unwrap();
        writer.end_element(None, String::from("root")).unwrap();
        writer.end_document().unwrap();
        assert_eq!(
            String::from_utf8(writer.into_pending()).unwrap(),
            "<root>hello &amp; goodbye<!--note--><![CDATA[raw]]><?target data?></root>"
        );
    }

    #[test]
    fn numeric_text_uses_validation_and_preserves_recoverable_buffer_state() {
        use crate::ErrorCategory;
        for kind in 0..3 {
            let mut writer = PushWriter::new();
            writer.start_document(None).unwrap();
            writer.start_element(None, "r", &[], &[]).unwrap();
            writer.end_element(None, "r").unwrap();
            let before = writer.pending().to_vec();
            let error = match kind {
                0 => writer.text_i64(-1),
                1 => writer.text_u64(1),
                _ => writer.text_f64(1.0),
            }
            .unwrap_err();
            assert_eq!(error.category(), ErrorCategory::InvalidInput);
            assert_eq!(writer.pending(), before);
            writer.comment("still valid").unwrap();
            writer.finish().unwrap();
        }
    }

    #[test]
    fn consuming_finish_checks_balance_and_returns_only_unacknowledged_bytes() {
        let mut writer = PushWriter::new();
        writer.start_element(None, "r", &[], &[]).unwrap();
        writer.finish().unwrap_err();
        let mut writer = PushWriter::new();
        writer.text("fragment").unwrap();
        writer.consume_pending(4).unwrap();
        assert_eq!(writer.finish().unwrap(), b"ment");
    }
}
