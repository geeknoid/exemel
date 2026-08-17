//! Known-XML-exploit regression suite for the streaming reader.
//!
//! Each test names a documented attack class and asserts that the reader neutralizes it —
//! rejected with a specific [`ErrorKind`], or bounded so no external content is injected and no
//! unbounded work occurs. These tests are the executable proof behind the crate's secure-by-default
//! posture: if a future change reopened one of these holes, the corresponding test fails loudly.
//!
//! Vectors are drawn from the OWASP "XML External Entity (XXE) Prevention" and "XML Security" cheat
//! sheets and the classic `billion-laughs` / quadratic-blowup literature.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    clippy::assertions_on_result_states,
    reason = "test code"
)]
#![allow(
    clippy::renamed_function_params,
    reason = "the lint fires only with some Cargo features"
)]

use crate::resource_reader::ResourceReader;
use crate::support::error_kind::ErrorKind;
use crate::support::events::events;
#[cfg(feature = "std")]
use crate::support::recording::{byte_events, io_events, string_events};
#[cfg(feature = "std")]
use exemel::Position;
use exemel::model::EventKind;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
#[cfg(feature = "std")]
use exemel::{Error, stream::ReaderItem};
use exemel::{ErrorCategory, stream::ByteReader};
use exemel::{
    stream::adapters::StringEventReader,
    stream::{DtdPolicy, ReaderOptions},
};
#[cfg(feature = "std")]
use std::fmt::Write as _;
#[cfg(feature = "std")]
use std::io;

/// Drive a reader to completion, returning the first error kind (if any) and the concatenated
/// text content produced. A well-behaved reader must always terminate.
fn run(xml: &str, opts: ReaderOptions) -> (Option<ErrorKind>, String) {
    let mut r = StringEventReader::from_str_with_options(xml, &opts);
    let mut text = String::new();
    let mut guard = 0usize;
    while let Some(ev) = r.next_event() {
        match ev {
            Ok(event) => {
                if let EventKind::Text(value) = event.kind() {
                    text.push_str(value);
                }
            }
            Err(e) => return (Some(ErrorKind::from(&e)), text),
        }
        guard += 1;
        assert!(guard < 5_000_000, "reader did not terminate — possible DoS");
    }
    (None, text)
}

fn first_error(xml: &str, opts: ReaderOptions) -> Option<ErrorKind> {
    run(xml, opts).0
}

#[test]
#[cfg(feature = "std")]
fn lexical_limits_bound_complete_and_incremental_tag_and_outer_text_scans() {
    let options = ReaderOptions::default().with_max_lexical_len(64);
    let long = " ".repeat(96);
    for xml in [
        format!("<r a='{long}"),
        format!("<r a='{long}'/>"),
        format!("<r{long}"),
        format!("<r{long}/>"),
        format!("<r a{long}='x'/>"),
        format!("<r a={long}'x'/>"),
        format!("{long}<r/>"),
        format!("<r/>{long}"),
    ] {
        let chunks: Vec<_> = xml.as_bytes().chunks(8).collect();
        for error in [
            string_events(&xml, options).unwrap_err(),
            byte_events(&chunks, options).unwrap_err(),
            io_events(&chunks, options).unwrap_err(),
        ] {
            assert_eq!(error.category(), ErrorCategory::ResourceLimit, "{xml:?}");
        }
    }
}

#[test]
fn attribute_limits_apply_to_normalized_values_and_reused_fast_paths() {
    let options = ReaderOptions::default().with_max_text_len(1);
    for xml in [
        "<r a='xx'/>",
        "<r><c a='x'/><c a='xx'/></r>",
        "<r a='&amp;&amp;'/>",
        "<r xmlns='long'/>",
    ] {
        assert_eq!(
            first_error(xml, options),
            Some(ErrorKind::ResourceLimit),
            "{xml}"
        );
    }
    let xml = "<r a='&amp;'/>";
    assert_eq!(
        first_error(xml, options.with_max_lexical_len(xml.len())),
        None
    );
    assert_eq!(
        first_error(xml, options.with_max_lexical_len(xml.len() - 1)),
        Some(ErrorKind::ResourceLimit)
    );
}

#[test]
#[cfg(feature = "std")]
fn preserved_entity_reference_tokens_obey_text_limits_before_another_refill() {
    let options = ReaderOptions::default()
        .with_entity_references_as_events(true)
        .with_max_text_len(64);
    for ending in ["", ";</r>"] {
        let xml = format!("<r>&{}{ending}", "a".repeat(128));
        let chunks: Vec<_> = xml.as_bytes().chunks(8).collect();
        for error in [
            string_events(&xml, options).unwrap_err(),
            byte_events(&chunks, options).unwrap_err(),
            io_events(&chunks, options).unwrap_err(),
        ] {
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        }
    }
}

#[test]
fn entity_reference_events_preserve_every_reference_after_literal_text_and_cdata() {
    let xml = "<!DOCTYPE r [<!ENTITY e 'entity'>]><r>a&amp;b&#65;c&#x42;d&lt;e&gt;f&apos;g&quot;h<![CDATA[i]]>&e;j</r>";
    for coalesce in [false, true] {
        let options = ReaderOptions::default()
            .with_entity_references_as_events(true)
            .with_coalesce_character_data(coalesce);
        let mut reader = StringEventReader::from_str_with_options(xml, &options);
        let mut observed = Vec::new();
        while let Some(event) = reader.next_event() {
            match event.unwrap().kind() {
                EventKind::Text(text) => observed.push(format!("text:{text}")),
                EventKind::CData(text) => observed.push(format!("cdata:{text}")),
                EventKind::EntityReference(name) => observed.push(format!("ref:{name}")),
                _ => {}
            }
        }
        let mut expected = [
            "text:a", "ref:amp", "text:b", "ref:#65", "text:c", "ref:#x42", "text:d", "ref:lt",
            "text:e", "ref:gt", "text:f", "ref:apos", "text:g", "ref:quot",
        ]
        .map(String::from)
        .to_vec();
        if coalesce {
            expected.push("text:hi".into());
        } else {
            expected.extend(["text:h".into(), "cdata:i".into()]);
        }
        expected.extend(["ref:e".into(), "text:j".into()]);
        assert_eq!(observed, expected);
    }
}

#[test]
#[cfg(feature = "std")]
fn external_resource_requests_have_a_distinct_identifier_limit_and_reuse_answers() {
    let xml =
        br#"<!DOCTYPE r [<!ENTITY a SYSTEM "a.ent"><!ENTITY b SYSTEM "b.ent">]><r>&a;&a;&b;</r>"#;
    for (limit, expected) in [(0, 0), (1, 1), (2, 2)] {
        let options = ReaderOptions::default().with_max_resource_requests(limit);
        let mut reader = ByteReader::with_resource_requests(&options);
        let mut requests = Vec::new();
        let mut text = String::new();
        let mut failure = None;
        {
            let mut operation = reader.push(xml).unwrap();
            while let Some(item) = operation.next_item() {
                match item {
                    Ok(ReaderItem::Resource(request)) => {
                        requests.push(request.system_id().to_string());
                        request.provide("x");
                    }
                    Ok(ReaderItem::Event(event)) => {
                        if let EventKind::Text(value) = event.kind() {
                            text.push_str(value);
                        }
                    }
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
        }
        assert_eq!(requests.len(), expected);
        assert_eq!(failure.is_some(), limit < 2);
        if let Some(error) = failure {
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        } else {
            assert_eq!(requests, ["a.ent", "b.ent"]);
            assert_eq!(text, "xxx");
            let mut end = reader.finish().unwrap();
            let ReaderItem::Event(event) = end.next_item().unwrap().unwrap() else {
                panic!("document completion cannot request another resource");
            };
            assert!(matches!(event.kind(), EventKind::EndDocument));
            assert!(end.next_item().is_none());
        }
    }
}

#[test]
#[cfg(feature = "std")]
fn external_resource_identifiers_reject_controls_before_requesting_the_caller() {
    for control in [
        '\n', '\r', '\u{7f}', '\u{85}', '\u{202e}', '\u{2066}', '\u{2028}', '\u{feff}',
    ] {
        for xml in [
            format!("<!DOCTYPE r SYSTEM 'bad{control}.dtd'><r/>"),
            format!("<!DOCTYPE r [<!ENTITY e SYSTEM 'bad{control}.ent'>]><r>&e;</r>"),
        ] {
            let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
            let mut operation = reader.push(xml.as_bytes()).unwrap();
            let mut failure = None;
            while let Some(item) = operation.next_item() {
                match item {
                    Ok(ReaderItem::Resource(_)) => panic!("a control-bearing identifier escaped"),
                    Ok(ReaderItem::Event(_)) => {}
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            let error = failure.expect("a control-bearing identifier must fail");
            assert_eq!(error.category(), ErrorCategory::InvalidInput);
            assert_eq!(
                error.context(),
                Some("external resource identifier contains control characters")
            );
        }
    }
}

#[test]
fn dtd_validation_charges_ambiguous_models_to_the_shared_work_allowance() {
    let options = ReaderOptions::default()
        .with_dtd(DtdPolicy::Validate)
        .with_max_dtd_work(1_000_000);
    let model = vec!["a?"; 1_000].join(",");
    let xml = format!(
        "<!DOCTYPE r [<!ELEMENT r (({model})*)><!ELEMENT a EMPTY>]><r>{}</r>",
        "<a/>".repeat(100_000)
    );
    assert_eq!(first_error(&xml, options), Some(ErrorKind::ResourceLimit));

    let normal = format!(
        "<!DOCTYPE r [<!ELEMENT r (a,b)*><!ELEMENT a EMPTY><!ELEMENT b EMPTY>]><r>{}</r>",
        "<a/><b/>".repeat(64)
    );
    assert_eq!(first_error(&normal, options), None);
    let invalid =
        "<!DOCTYPE r [<!ELEMENT r (a,b)*><!ELEMENT a EMPTY><!ELEMENT b EMPTY>]><r><a/></r>";
    assert_eq!(
        first_error(invalid, options),
        Some(ErrorKind::WellFormedness)
    );
}

#[cfg(feature = "std")]
#[test]
fn comment_openers_do_not_elide_a_needed_rollback_snapshot() {
    let options = ReaderOptions::default();
    for (first, last) in [("<r><!-->", "x--></r>"), ("<r><!--->", "x--></r>")] {
        let xml = format!("{first}{last}");
        let expected = string_events(&xml, options).unwrap();
        let chunks = [first.as_bytes(), last.as_bytes()];
        assert_eq!(byte_events(&chunks, options).unwrap(), expected);
        assert_eq!(io_events(&chunks, options).unwrap(), expected);
        for split in 1..xml.len() {
            let chunks = [&xml.as_bytes()[..split], &xml.as_bytes()[split..]];
            assert_eq!(byte_events(&chunks, options).unwrap(), expected);
            assert_eq!(io_events(&chunks, options).unwrap(), expected);
        }
    }
    let options = options.with_entity_references_as_events(true);
    for chunks in [
        [b"<r>&a".as_slice(), b"</r>".as_slice()],
        [b"<r>&a</r>".as_slice(), b"".as_slice()],
    ] {
        assert!(byte_events(&chunks, options).is_err());
        assert!(io_events(&chunks, options).is_err());
    }
}

#[test]
fn xml11_line_separator_decoding_never_depends_on_the_feature_set() {
    let xml = "<?xml version='1.1'?><r a='x\n\u{85}'>&amp;\u{2028}</r>";
    assert_eq!(run(xml, ReaderOptions::default()), (None, "&\n".into()));
}

#[cfg(feature = "std")]
#[test]
fn compaction_does_not_change_the_document_version() {
    let options = ReaderOptions::default();
    let prefix = format!(
        "<?xml version='1.1'?><r xmlns:p='urn:x'><!--{}-->",
        "x".repeat(20 * 1024)
    );
    let suffix = "<d xmlns:p=''/></r>";
    let xml = format!("{prefix}{suffix}");
    let chunks = [prefix.as_bytes(), suffix.as_bytes()];
    let expected = string_events(&xml, options).unwrap();
    assert_eq!(byte_events(&chunks, options).unwrap(), expected);
    assert_eq!(io_events(&chunks, options).unwrap(), expected);
}

#[cfg(feature = "std")]
#[test]
fn default_attributes_obey_the_combined_attribute_limit() {
    for (declarations, element) in [
        ("a CDATA 'a' b CDATA 'b' c CDATA 'c'", "<e/>"),
        ("a CDATA 'a' b CDATA 'b' c CDATA 'c'", "<e explicit='v'/>"),
        ("a CDATA 'a' xmlns:p CDATA 'urn:p' p:b CDATA 'b'", "<e/>"),
    ] {
        let xml = format!("<!DOCTYPE e [<!ATTLIST e {declarations}>]>{element}");
        let options = ReaderOptions::default().with_max_attributes_per_element(2);
        assert_eq!(first_error(&xml, options), Some(ErrorKind::ResourceLimit));
        for error in [
            byte_events(&[xml.as_bytes()], options).unwrap_err(),
            io_events(&[xml.as_bytes()], options).unwrap_err(),
        ] {
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn repeated_default_values_consume_the_cumulative_expansion_allowance() {
    for declarations in [
        "<!ENTITY v 'abcdefgh'><!ATTLIST e a CDATA '&v;'>",
        "<!ENTITY v 'abcdefgh'><!ATTLIST e p:a CDATA '&v;' xmlns:p CDATA 'urn:p'>",
        "<!ENTITY v 'urn:abcdefgh'><!ATTLIST e xmlns:p CDATA '&v;'>",
    ] {
        let xml = format!("<!DOCTYPE r [{declarations}]><r>{}</r>", "<e/>".repeat(12));
        let options = ReaderOptions::default().with_entity_expansion_limit(64);
        assert_eq!(
            first_error(&xml, options),
            Some(ErrorKind::EntityLimitExceeded)
        );
        for error in [
            byte_events(&[xml.as_bytes()], options).unwrap_err(),
            io_events(&[xml.as_bytes()], options).unwrap_err(),
        ] {
            assert_eq!(ErrorKind::from(&error), ErrorKind::EntityLimitExceeded);
        }
        let options = options.with_entity_expansion_limit(1024);
        assert!(string_events(&xml, options).is_ok());
        assert!(byte_events(&[xml.as_bytes()], options).is_ok());
        assert!(io_events(&[xml.as_bytes()], options).is_ok());
    }
}

#[cfg(feature = "std")]
#[test]
fn empty_default_attributes_consume_the_expansion_allowance() {
    let mut declarations = String::new();
    for n in 1..8192 {
        write!(declarations, " a{n} CDATA ''").unwrap();
    }
    let xml = format!(
        "<!DOCTYPE r [<!ATTLIST e{declarations}>]><r>{}</r>",
        "<e/>".repeat(2000)
    );
    assert_eq!(
        first_error(&xml, ReaderOptions::default()),
        Some(ErrorKind::EntityLimitExceeded)
    );
    // Each default charges its name, one byte, and its value, even when the value is empty.
    for (declarations, total) in [
        ("<!ATTLIST e abc CDATA ''>", 4 * 4),
        (
            "<!ATTLIST e p:abc CDATA '' xmlns:p CDATA 'urn:p'>",
            4 * (6 + 13),
        ),
    ] {
        let xml = format!("<!DOCTYPE r [{declarations}]><r>{}</r>", "<e/>".repeat(4));
        let options = ReaderOptions::default().with_entity_expansion_limit(total - 1);
        assert_eq!(
            first_error(&xml, options),
            Some(ErrorKind::EntityLimitExceeded),
            "{declarations}"
        );
        assert!(string_events(&xml, options.with_entity_expansion_limit(total)).is_ok());
    }
}

#[cfg(feature = "std")]
#[test]
fn default_xml_declaration_admission_stops_after_a_few_kib_and_can_be_raised() {
    let options = ReaderOptions::default();
    let source = format!("<?xml {}", " ".repeat(1024 * 1024));
    let mut reader = ByteReader::with_options(&options);
    let mut accepted = 0;
    let mut failure = None;
    for chunk in source.as_bytes().chunks(128) {
        accepted += chunk.len();
        let mut operation = reader.push(chunk).unwrap();
        while let Some(item) = operation.next_item() {
            if let Err(error) = item {
                failure = Some(error);
                break;
            }
        }
        if failure.is_some() {
            break;
        }
    }
    assert_eq!(failure.unwrap().category(), ErrorCategory::ResourceLimit);
    assert!(accepted <= options.max_declaration_len() + 256);

    let xml = format!("<?xml version='1.0'{}?><r/>", " ".repeat(8192));
    let chunks: Vec<_> = xml.as_bytes().chunks(128).collect();
    for error in [
        string_events(&xml, options).unwrap_err(),
        byte_events(&chunks, options).unwrap_err(),
        io_events(&chunks, options).unwrap_err(),
    ] {
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    }
    let raised = options.with_max_declaration_len(16 * 1024);
    let expected = string_events(&xml, raised).unwrap();
    assert_eq!(byte_events(&chunks, raised).unwrap(), expected);
    assert_eq!(io_events(&chunks, raised).unwrap(), expected);
}

#[cfg(feature = "std")]
#[test]
fn unterminated_xml_declarations_hit_the_text_limit_before_another_refill() {
    let options = ReaderOptions::default().with_max_text_len(64);
    let declaration = format!("<?xml version='1.0'{}", " ".repeat(128));
    for source in [
        declaration.as_bytes().to_vec(),
        [&b"\xEF\xBB\xBF"[..], declaration.as_bytes()].concat(),
        [
            vec![0xFF, 0xFE],
            declaration
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
        ]
        .concat(),
    ] {
        let chunks: Vec<_> = source.chunks(1).collect();
        for error in [
            byte_events(&chunks, options).unwrap_err(),
            io_events(&chunks, options).unwrap_err(),
        ] {
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            assert_eq!(
                error.context(),
                Some("XML declaration length limit exceeded")
            );
        }
        let mut reader = ByteReader::with_options(&options);
        let mut operation = reader.push(&source).unwrap();
        let mut failure = None;
        while let Some(item) = operation.next_item() {
            if let Err(error) = item {
                failure = Some(error);
                break;
            }
        }
        assert_eq!(failure.unwrap().category(), ErrorCategory::ResourceLimit);
    }
}

#[cfg(feature = "std")]
#[test]
fn namespace_rollback_keeps_inherited_and_shadowed_bindings() {
    let mut prefix = String::from("<r");
    for index in 0..96 {
        prefix.push_str(&format!(" xmlns:p{index}='urn:{index}'"));
    }
    prefix.push('>');
    let body = "<p95:a xmlns:p95='urn:shadow' p0:x='v'>text</p95:a><p95:b/>";
    let xml = format!("{prefix}{body}</r>");
    let options = ReaderOptions::default().with_coalesce_character_data(true);
    let expected = string_events(&xml, options).unwrap();
    for size in [1, 7, 64] {
        let chunks: Vec<_> = xml.as_bytes().chunks(size).collect();
        assert_eq!(byte_events(&chunks, options).unwrap(), expected);
        assert_eq!(io_events(&chunks, options).unwrap(), expected);
    }
}

#[test]
fn unfinished_lexical_tokens_hit_limits_before_byte_reader_refills() {
    let options = ReaderOptions::default()
        .with_max_name_len(4)
        .with_max_text_len(4);
    for (xml, coalesce) in [
        ("<abcde", false),
        ("<r>abcde", false),
        ("<r><!--abcde", false),
        ("<r><![CDATA[abcde", false),
        ("<r><?p abcde", false),
        ("<r>abcde", true),
        ("<r>ab<![CDATA[cde", true),
        ("<r><![CDATA[ab]]>cde", true),
        ("<r>&#12345", false),
    ] {
        let mut reader = ByteReader::with_options(&options.with_coalesce_character_data(coalesce));
        let mut operation = reader.push(xml.as_bytes()).unwrap();
        let mut failure = None;
        while let Some(item) = operation.next_item() {
            if let Err(error) = item {
                failure = Some(error);
                break;
            }
        }
        let error = failure.unwrap_or_else(|| panic!("requested another chunk for {xml}"));
        assert_eq!(
            error.category(),
            ErrorCategory::ResourceLimit,
            "{xml}: {error}"
        );
    }
}

#[cfg(feature = "std")]
#[test]
fn unfinished_lexical_tokens_hit_limits_before_blocking_reader_refills() {
    struct OneRead<'a>(&'a [u8]);
    impl io::Read for OneRead<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Err(io::Error::other("unexpected refill"));
            }
            io::Read::read(&mut self.0, out)
        }
    }
    let options = ReaderOptions::default()
        .with_max_name_len(4)
        .with_max_text_len(4);
    for coalesce in [false, true] {
        for xml in [
            "<abcde",
            "<r>abcde",
            "<r><!--abcde",
            "<r><![CDATA[abcde",
            "<r><?p abcde",
        ] {
            let mut reader = IoEventReader::from_reader_with_options(
                OneRead(xml.as_bytes()),
                &options.with_coalesce_character_data(coalesce),
            );
            let error = loop {
                match reader.next_event() {
                    Some(Ok(_)) => {}
                    Some(Err(error)) => break error,
                    None => panic!("missing lexical-limit failure for {xml}"),
                }
            };
            assert_eq!(
                error.category(),
                ErrorCategory::ResourceLimit,
                "{xml}: {error}"
            );
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn legal_lexical_boundaries_and_split_delimiters_still_parse() {
    let options = ReaderOptions::default()
        .with_max_name_len(4)
        .with_max_text_len(4);
    for (xml, coalesce) in [
        ("<abcd/>", false),
        ("<r>abcd</r>", false),
        ("<r>éé</r>", false),
        ("<r><!--abcd--></r>", false),
        ("<r><![CDATA[abcd]]></r>", false),
        ("<r><?p abc?></r>", false),
        ("<r>ab<![CDATA[cd]]></r>", true),
        ("<r>&lt;<![CDATA[abc]]></r>", true),
    ] {
        let options = options.with_coalesce_character_data(coalesce);
        let normalize = |events: Vec<String>| {
            if !coalesce {
                return events;
            }
            events
                .into_iter()
                .fold(Vec::<String>::new(), |mut out, event| {
                    if let Some(text) = event.strip_prefix("text ")
                        && let Some(previous) = out.last_mut().filter(|v| v.starts_with("text "))
                    {
                        previous.push_str(text);
                    } else {
                        out.push(event);
                    }
                    out
                })
        };
        let expected =
            normalize(string_events(xml, options).unwrap_or_else(|error| panic!("{xml}: {error}")));
        for size in [1, 2, 3, xml.len()] {
            let chunks: Vec<_> = xml.as_bytes().chunks(size).collect();
            assert_eq!(
                normalize(
                    byte_events(&chunks, options)
                        .unwrap_or_else(|error| panic!("{xml}, byte chunk {size}: {error}"))
                ),
                expected,
                "{xml}, {size}"
            );
            assert_eq!(
                normalize(
                    io_events(&chunks, options)
                        .unwrap_or_else(|error| panic!("{xml}, IO chunk {size}: {error}"))
                ),
                expected,
                "{xml}, {size}"
            );
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn cumulative_incremental_work_bounds_non_dtd_prefix_retries() {
    let options = ReaderOptions::default()
        .with_max_dtd_work(0)
        .with_max_incremental_work(128);
    for (open, close) in [
        ("<r><!--", "--></r>"),
        ("<r><![CDATA[", "]]></r>"),
        ("<r><?p ", "?></r>"),
        ("<r><", "/></r>"),
        ("<r><a v='", "'/></r>"),
        ("<r>", "</r>"),
    ] {
        let xml = format!("{open}{}{close}", "x".repeat(48));
        let expected = string_events(&xml, options).unwrap();
        assert_eq!(byte_events(&[xml.as_bytes()], options).unwrap(), expected);
        assert_eq!(io_events(&[xml.as_bytes()], options).unwrap(), expected);
        for size in [1, 2, 4] {
            let chunks: Vec<_> = xml.as_bytes().chunks(size).collect();
            assert_eq!(byte_events(&chunks, options).unwrap(), expected);
            assert_eq!(io_events(&chunks, options).unwrap(), expected);
            let tiny = options.with_max_incremental_work(1);
            for error in [
                byte_events(&chunks, tiny).unwrap_err(),
                io_events(&chunks, tiny).unwrap_err(),
            ] {
                assert_eq!(
                    error.category(),
                    ErrorCategory::ResourceLimit,
                    "{xml}: {error}"
                );
                assert_eq!(
                    error.context(),
                    Some("incremental parsing work limit exceeded")
                );
            }
        }
    }
}

#[cfg(feature = "std")]
fn assert_lexical_reader_equivalence(xml: &str, options: ReaderOptions, sizes: &[usize]) {
    use crate::support::events::{Ev, read_all};

    struct Chunks<'a> {
        input: &'a [&'a [u8]],
        index: usize,
        offset: usize,
    }

    impl io::Read for Chunks<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            while let Some(chunk) = self.input.get(self.index) {
                let rest = &chunk[self.offset..];
                if rest.is_empty() {
                    self.index += 1;
                    self.offset = 0;
                    continue;
                }
                let len = rest.len().min(out.len());
                out[..len].copy_from_slice(&rest[..len]);
                self.offset += len;
                return Ok(len);
            }
            Ok(0)
        }
    }

    let expected = read_all(xml, options).unwrap();
    assert_eq!(expected.last(), Some(&Ev::EndDoc));
    for &size in sizes {
        let chunks: Vec<_> = xml.as_bytes().chunks(size).collect();
        let mut reader = ByteReader::with_options(&options);
        let mut actual = Vec::new();
        for chunk in &chunks {
            let mut operation = reader.push(chunk).unwrap();
            while let Some(item) = operation.next_item() {
                match item.unwrap() {
                    ReaderItem::Event(event) => actual.push(Ev::from(&event)),
                    ReaderItem::Resource(request) => request.unavailable(),
                }
            }
        }
        let mut operation = reader.finish().unwrap();
        while let Some(item) = operation.next_item() {
            match item.unwrap() {
                ReaderItem::Event(event) => actual.push(Ev::from(&event)),
                ReaderItem::Resource(request) => request.unavailable(),
            }
        }
        assert_eq!(actual, expected, "byte chunk size {size}");
        drop(actual);

        let source = Chunks {
            input: &chunks,
            index: 0,
            offset: 0,
        };
        let mut reader = IoEventReader::from_reader_with_options(source, &options);
        let mut actual = Vec::new();
        while let Some(event) = reader.next_event() {
            actual.push(Ev::from(&event.unwrap()));
        }
        assert_eq!(actual, expected, "blocking chunk size {size}");
    }
}

#[cfg(feature = "std")]
#[test]
fn default_readers_accept_megabyte_lexical_tokens() {
    let body = "x".repeat(1024 * 1024);
    for (open, close) in [
        ("<r>", "</r>"),
        ("<r><!--", "--></r>"),
        ("<r><![CDATA[", "]]></r>"),
        ("<r><?p ", "?></r>"),
        ("<r a='", "'/>"),
    ] {
        let xml = format!("{open}{body}{close}");
        for coalesce in [false, true] {
            assert_lexical_reader_equivalence(
                &xml,
                ReaderOptions::default().with_coalesce_character_data(coalesce),
                &[xml.len(), 1021],
            );
        }
    }
    let xml = format!("<r>{body}{body}</r>");
    assert_lexical_reader_equivalence(&xml, ReaderOptions::default(), &[xml.len()]);

    let value = "x".repeat(32 * 1024);
    let mut attributes = String::new();
    for i in 0..32 {
        write!(&mut attributes, " a{i}='{value}'").unwrap();
    }
    let xml = format!("<r{attributes}/>");
    assert_lexical_reader_equivalence(&xml, ReaderOptions::default(), &[xml.len(), 1021]);
}

#[cfg(feature = "std")]
#[test]
fn incremental_credit_does_not_limit_the_lifetime_of_medium_token_streams() {
    let node = format!("<p>{}</p>", "x".repeat(64 * 1024));
    let xml = format!("<r>{}</r>", node.repeat(144));
    assert_lexical_reader_equivalence(&xml, ReaderOptions::default(), &[xml.len(), 4093]);

    let node = format!("<p>{}</p>", "x".repeat(2048));
    let xml = format!("<r>{}</r>", node.repeat(128));
    let options = ReaderOptions::default().with_max_incremental_work(4096);
    assert_lexical_reader_equivalence(&xml, options, &[127]);
}

#[cfg(feature = "std")]
#[test]
fn resumed_lexical_scans_preserve_split_delimiters_and_errors() {
    let body = "x".repeat(257);
    for (open, close) in [
        ("<r>", "</r>"),
        ("<r><!--", "--></r>"),
        ("<r><![CDATA[", "]]></r>"),
        ("<r><?p ", "?></r>"),
        ("<r a='", "'/>"),
        ("<r a=\"", "\"/>"),
        ("<r a \t= \n'", "' b = 'v'/>"),
    ] {
        let xml = format!("{open}{body}{close}");
        assert_lexical_reader_equivalence(&xml, ReaderOptions::default(), &[1, 2, 7]);
    }
    let xml = format!("<r>{body}&amp;&#65;\r\n<![CDATA[y\r\nz]]>tail</r>");
    assert_lexical_reader_equivalence(
        &xml,
        ReaderOptions::default().with_coalesce_character_data(true),
        &[1, 2, 7],
    );
    let xml = format!("<r>{}</r>", "<![CDATA[x]]>".repeat(128));
    assert_lexical_reader_equivalence(
        &xml,
        ReaderOptions::default().with_coalesce_character_data(true),
        &[1, 7, xml.len()],
    );

    for (open, close) in [
        ("<r>", "]]></r>"),
        ("<r><!--", "--bad--></r>"),
        ("<r><![CDATA[", "]]"),
        ("<r><?p ", "?"),
        ("<r a='", "<bad'/>"),
        ("<r>", "&#xZZ;</r>"),
    ] {
        let xml = format!("{open}{body}{close}");
        let options = ReaderOptions::default();
        let expected = string_events(&xml, options).unwrap_err();
        for size in [1, 7, xml.len()] {
            let chunks: Vec<_> = xml.as_bytes().chunks(size).collect();
            for error in [
                byte_events(&chunks, options).unwrap_err(),
                io_events(&chunks, options).unwrap_err(),
            ] {
                assert_eq!(
                    error.category(),
                    expected.category(),
                    "{open}, chunk {size}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Entity-expansion denial of service
// ---------------------------------------------------------------------------

#[test]
fn billion_laughs_exponential_is_bounded_at_default() {
    // The canonical nested "lol" bomb: nine levels, each 10× the previous, expands to 10^9 chars.
    let xml = r#"<!DOCTYPE lolz [
      <!ENTITY lol "lol">
      <!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
      <!ENTITY lol3 "&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;">
      <!ENTITY lol4 "&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;">
      <!ENTITY lol5 "&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;">
      <!ENTITY lol6 "&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;">
      <!ENTITY lol7 "&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;">
      <!ENTITY lol8 "&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;">
      <!ENTITY lol9 "&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;">
    ]><lolz>&lol9;</lolz>"#;
    // Bounded by the *default* configuration — no tuning required for safety. The reader must trip
    // the guard AND never materialize the exponential expansion (bounded memory, not just
    // termination): the text emitted before rejection stays within the expansion budget, far below
    // the 10^9 characters the bomb would otherwise produce.
    let (err, text) = run(xml, ReaderOptions::default());
    assert_eq!(err, Some(ErrorKind::EntityLimitExceeded));
    assert!(
        text.len() <= ReaderOptions::default().entity_expansion_limit(),
        "billion-laughs was partly materialized: {} chars emitted",
        text.len()
    );
}

#[test]
fn quadratic_blowup_many_shallow_references_is_bounded_at_default() {
    // The quadratic variant defeats a *per-reference* guard: one modest entity referenced very
    // many times. The cumulative document-wide budget must still trip.
    let mut xml = String::from("<!DOCTYPE a [<!ENTITY x \"");
    for _ in 0..10_000 {
        xml.push('A');
    }
    xml.push_str("\">]><a>");
    for _ in 0..5_000 {
        xml.push_str("&x;");
    }
    xml.push_str("</a>");
    // Must trip the cumulative guard and stay within the budget (bounded memory): 5000 × 10 000 =
    // 50 M characters would otherwise be produced.
    let (err, text) = run(&xml, ReaderOptions::default());
    assert_eq!(err, Some(ErrorKind::EntityLimitExceeded));
    assert!(
        text.len() <= ReaderOptions::default().entity_expansion_limit(),
        "quadratic blowup was partly materialized: {} chars emitted",
        text.len()
    );
}

#[test]
fn recursive_entity_is_rejected() {
    // A self-referential entity must not loop forever.
    let xml = r#"<!DOCTYPE a [<!ENTITY x "&x;">]><a>&x;</a>"#;
    assert_eq!(
        first_error(xml, ReaderOptions::default()),
        Some(ErrorKind::InvalidEntityReference)
    );
}

#[test]
fn parameter_entity_bomb_in_dtd_is_bounded() {
    // The parameter-entity flavor of the billion-laughs attack, built entirely in the internal
    // subset. Must be rejected rather than expanded without bound.
    let xml = r#"<!DOCTYPE a [
      <!ENTITY % p "PPPPPPPPPP">
      <!ENTITY % q "%p;%p;%p;%p;%p;%p;%p;%p;%p;%p;">
      <!ENTITY % r "%q;%q;%q;%q;%q;%q;%q;%q;%q;%q;">
      <!ENTITY % s "%r;%r;%r;%r;%r;%r;%r;%r;%r;%r;">
      <!ENTITY % t "%s;%s;%s;%s;%s;%s;%s;%s;%s;%s;">
      <!ENTITY boom "%t;">
    ]><a>&boom;</a>"#;
    // Any bounded rejection is acceptable; the point is it must not expand without limit.
    assert!(first_error(xml, ReaderOptions::default()).is_some());
}

#[test]
fn legitimate_entity_use_is_unaffected() {
    // The cumulative budget must not reject ordinary documents that use entities modestly.
    let mut xml = String::from("<!DOCTYPE a [<!ENTITY g \"hello\">]><a>");
    for _ in 0..100 {
        xml.push_str("&g;");
    }
    xml.push_str("</a>");
    let (err, text) = run(&xml, ReaderOptions::default());
    assert_eq!(err, None);
    assert_eq!(text, "hello".repeat(100));
}

#[test]
fn billion_laughs_is_bounded_by_a_configured_expansion_limit() {
    // A modest expansion bomb; the budget must trip.
    let xml = r#"<!DOCTYPE a [
        <!ENTITY a "aaaaaaaaaa">
        <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
        <!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;">
    ]><a>&c;</a>"#;
    let opts = ReaderOptions::default().with_entity_expansion_limit(100);
    let mut r = StringEventReader::from_str_with_options(xml, &opts);
    let mut kind = None;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            kind = Some(ErrorKind::from(&e));
            break;
        }
    }
    assert_eq!(kind, Some(ErrorKind::EntityLimitExceeded));
}

#[test]
fn entity_nesting_beyond_max_entity_depth_is_rejected() {
    let xml = r#"<!DOCTYPE a [<!ENTITY a "&b;"><!ENTITY b "&c;"><!ENTITY c "x">]><a>&a;</a>"#;
    let opts = ReaderOptions::default().with_max_entity_depth(1);
    let mut r = StringEventReader::from_str_with_options(xml, &opts);
    let mut kind = None;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            kind = Some(ErrorKind::from(&e));
            break;
        }
    }
    assert_eq!(kind, Some(ErrorKind::EntityLimitExceeded));
}

#[cfg(feature = "std")]
#[test]
fn nested_content_and_attribute_expansion_share_one_allowance() {
    let xml = "<!DOCTYPE r [<!ENTITY a 'abcdefghij'><!ENTITY m \"<x a='&a;'/>\">]><r>&m;&m;&m;</r>";
    let cost = 3 * ("<x a='&a;'/>".len() + 1 + 10);
    let options = ReaderOptions::default().with_entity_expansion_limit(cost);
    let expected = string_events(xml, options).unwrap();
    assert_eq!(
        expected
            .iter()
            .filter(|event| *event == "a=abcdefghij")
            .count(),
        3
    );
    assert!(
        string_events(xml, options.with_entity_expansion_limit(cost - 1))
            .unwrap_err()
            .is_entity_limit_exceeded()
    );
    for size in [1, 7, xml.len()] {
        let chunks: Vec<_> = xml.as_bytes().chunks(size).collect();
        assert_eq!(byte_events(&chunks, options).unwrap(), expected);
        assert_eq!(io_events(&chunks, options).unwrap(), expected);
        for error in [
            byte_events(&chunks, options.with_entity_expansion_limit(cost - 1)).unwrap_err(),
            io_events(&chunks, options.with_entity_expansion_limit(cost - 1)).unwrap_err(),
        ] {
            assert!(error.is_entity_limit_exceeded(), "{error}");
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn declaration_parameter_replacements_are_charged_without_content_references() {
    let replacement = "x".repeat(80);
    for declarations in [
        "<!ENTITY a '%p;%p;%p;%p;'>",
        "<!ENTITY a '%p;%p;'><!ENTITY b '%p;%p;'>",
    ] {
        let dtd = format!("<!ENTITY % p '{replacement}'>{declarations}");
        // The preprocessing pass removes the parameter declaration. The next pass
        // charges the general declarations and each of their four replacements.
        let cost = declarations.len() + 4 * replacement.len();
        for limit in [cost, cost - 1] {
            let options = ReaderOptions::default().with_entity_expansion_limit(limit);
            let mut reader = ByteReader::with_resource_requests(&options);
            let mut requests = 0;
            let result = (|| -> Result<(), Error> {
                let mut operation = reader.push(b"<!DOCTYPE r SYSTEM 'd'><r/>")?;
                while let Some(item) = operation.next_item() {
                    if let ReaderItem::Resource(request) = item? {
                        assert_eq!(request.system_id(), "d");
                        requests += 1;
                        request.provide(&dtd);
                    }
                }
                drop(operation);
                let mut operation = reader.finish()?;
                while let Some(item) = operation.next_item() {
                    if let ReaderItem::Resource(_) = item? {
                        panic!("resource answer must be single-use");
                    }
                }
                Ok(())
            })();
            assert_eq!(requests, 1);
            if limit == cost {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().is_entity_limit_exceeded());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// XML External Entity (XXE) — no fetch on any parse path without a resolver
// ---------------------------------------------------------------------------

#[test]
fn xxe_external_general_entity_injects_no_content() {
    // The classic file-disclosure vector. With no resolver the external entity must NOT be read;
    // the reference expands to nothing, so the surrounding markers meet with nothing between them.
    let xml = r#"<!DOCTYPE a [<!ENTITY x SYSTEM "file:///etc/passwd">]><a>[&x;]</a>"#;
    let (err, text) = run(xml, ReaderOptions::default());
    assert!(err.is_none() || err == Some(ErrorKind::InvalidEntityReference));
    assert_eq!(text, "[]", "external entity must not inject file contents");
    assert!(!text.contains("root:"), "no /etc/passwd content may leak");
}

#[test]
fn xxe_external_parameter_entity_is_not_fetched() {
    // Out-of-band XXE via an external parameter entity in the internal subset.
    let xml = r#"<!DOCTYPE a [<!ENTITY % p SYSTEM "file:///etc/passwd"> %p;]><a>ok</a>"#;
    let (_err, text) = run(xml, ReaderOptions::default());
    assert!(!text.contains("root:"));
}

#[test]
fn xxe_external_dtd_is_not_fetched() {
    let xml = r#"<!DOCTYPE a SYSTEM "file:///etc/passwd"><a>ok</a>"#;
    let (err, text) = run(xml, ReaderOptions::default());
    assert!(err.is_none());
    assert_eq!(text, "ok");
}

#[test]
fn ssrf_via_external_entity_url_does_not_fetch_and_terminates() {
    // An entity pointing at an internal metadata endpoint must never trigger a network request.
    // If a fetch were attempted this would hang or leak; it must return promptly with no content.
    let xml = r#"<!DOCTYPE a [<!ENTITY x SYSTEM "http://169.254.169.254/latest/meta-data/">]><a>[&x;]</a>"#;
    let (_err, text) = run(xml, ReaderOptions::default());
    assert_eq!(text, "[]", "SSRF entity must inject nothing");
}

// ---------------------------------------------------------------------------
// DTD prohibition (hardened posture)
// ---------------------------------------------------------------------------

#[test]
fn hardened_reader_prohibits_any_doctype() {
    fn first_err(mut r: StringEventReader<'_>) -> ErrorKind {
        loop {
            match r.next_event() {
                Some(Ok(_)) => {}
                Some(Err(e)) => return ErrorKind::from(&e),
                None => panic!("expected an error"),
            }
        }
    }

    // The XXE-hardened preset prohibits DTDs entirely.
    let opts = ReaderOptions::hardened();
    assert_eq!(
        first_err(StringEventReader::from_str_with_options(
            "<!DOCTYPE r><r/>",
            &opts
        )),
        ErrorKind::DtdProhibited
    );
    assert_eq!(
        first_err(StringEventReader::from_str_with_options(
            "<!DOCTYPE r [<!ENTITY x \"y\">]><r>&x;</r>",
            &opts
        )),
        ErrorKind::DtdProhibited
    );

    // A document without a DTD parses fine under the hardened preset.
    let mut r = StringEventReader::from_str_with_options("<r>hi</r>", &opts);
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }

    // The default policy still parses the internal subset.
    assert!(events("<!DOCTYPE r [<!ENTITY x \"y\">]><r>&x;</r>").is_ok());
}

#[test]
fn prohibit_policy_rejects_doctype() {
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
    assert_eq!(
        first_error("<!DOCTYPE a><a/>", opts),
        Some(ErrorKind::DtdProhibited)
    );
}

// ---------------------------------------------------------------------------
// Structural denial of service
// ---------------------------------------------------------------------------

#[test]
fn deeply_nested_elements_do_not_overflow_the_stack() {
    // 100k levels would blow a recursive parser's stack; the depth cap must fire first.
    let mut xml = String::new();
    for _ in 0..100_000 {
        xml.push_str("<a>");
    }
    assert_eq!(
        first_error(&xml, ReaderOptions::default()),
        Some(ErrorKind::DepthLimitExceeded)
    );
}

#[test]
fn attribute_flood_is_bounded() {
    let mut xml = String::from("<a ");
    for i in 0..10_000 {
        xml.push_str(&format!("x{i}=\"1\" "));
    }
    xml.push_str("/>");
    // The default `max_attributes_per_element` (8192) still bounds an attribute flood.
    assert!(first_error(&xml, ReaderOptions::default()).is_some());
}

#[test]
fn oversized_name_is_bounded() {
    let mut xml = String::from("<");
    for _ in 0..5_000 {
        xml.push('a');
    }
    xml.push_str("/>");
    assert!(first_error(&xml, ReaderOptions::default()).is_some());
}

#[test]
fn depth_beyond_max_depth_is_rejected() {
    let mut deep = String::new();
    for _ in 0..50 {
        deep.push_str("<a>");
    }
    let opts = ReaderOptions::default().with_max_depth(10);
    let mut r = StringEventReader::from_str_with_options(&deep, &opts);
    let mut kind = None;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            kind = Some(ErrorKind::from(&e));
            break;
        }
    }
    assert_eq!(kind, Some(ErrorKind::DepthLimitExceeded));
}

// ---------------------------------------------------------------------------
// Lexical / encoding attacks
// ---------------------------------------------------------------------------

#[test]
fn illegal_control_characters_are_rejected() {
    assert_eq!(
        first_error("<a>\u{0}</a>", ReaderOptions::default()),
        Some(ErrorKind::WellFormedness)
    );
    assert_eq!(
        first_error("<a>\u{1}</a>", ReaderOptions::default()),
        Some(ErrorKind::WellFormedness)
    );
}

#[cfg(feature = "std")]
fn read_bytes_error(bytes: &[u8]) -> Option<ErrorKind> {
    let mut r = IoEventReader::from_reader(bytes);
    let mut guard = 0usize;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            return Some(ErrorKind::from(&e));
        }
        guard += 1;
        assert!(guard < 100_000);
    }
    None
}

#[cfg(feature = "std")]
#[test]
fn invalid_utf8_is_rejected_not_silently_replaced() {
    // <a>\xff\xfe</a> — lone bytes that are not valid UTF-8.
    let bytes = [0x3c, 0x61, 0x3e, 0xff, 0xfe, 0x3c, 0x2f, 0x61, 0x3e];
    assert_eq!(read_bytes_error(&bytes), Some(ErrorKind::InvalidEncoding));
}

#[cfg(feature = "std")]
#[test]
fn overlong_utf8_encoding_is_rejected() {
    // 0xC0 0xAF is an overlong encoding of '/', a classic filter-bypass vector; it must not be
    // accepted as a slash.
    let bytes = [0x3c, 0x61, 0x3e, 0xc0, 0xaf, 0x3c, 0x2f, 0x61, 0x3e];
    assert_eq!(read_bytes_error(&bytes), Some(ErrorKind::InvalidEncoding));
}

#[cfg(feature = "std")]
#[test]
fn utf16_bom_is_decoded_not_spoofable() {
    // A genuine UTF-16LE document with BOM must decode correctly (no charset confusion).
    let mut bytes = vec![0xff, 0xfe];
    for u in "<a>hi</a>".encode_utf16() {
        bytes.push((u & 0xff) as u8);
        bytes.push((u >> 8) as u8);
    }
    assert_eq!(read_bytes_error(&bytes), None);
}

#[test]
fn hardened_sets_each_bound_to_its_specific_value() {
    let h = ReaderOptions::hardened();
    let d = ReaderOptions::default();
    // Each field must take hardened()'s explicit value, distinct from the Default fallback
    // (so deleting any field, which would fall back to Default, is observable).
    assert_eq!(h.dtd(), DtdPolicy::Prohibit);
    assert_eq!(h.max_depth(), 256);
    assert_ne!(h.max_depth(), d.max_depth());
    assert_eq!(h.entity_expansion_limit(), 1_000_000);
    assert_ne!(h.entity_expansion_limit(), d.entity_expansion_limit());
    assert_eq!(h.max_entity_depth(), 20);
    assert_ne!(h.max_entity_depth(), d.max_entity_depth());
    assert_eq!(h.max_attributes_per_element(), 256);
    assert_ne!(
        h.max_attributes_per_element(),
        d.max_attributes_per_element()
    );
    // 32 * 1024 * 1024 = 33_554_432; the `* -> +` mutants would yield 1_081_344 or 33_792.
    assert_eq!(h.max_document_size(), 33_554_432);
    assert_ne!(h.max_document_size(), d.max_document_size());
    assert_eq!(h.max_distinct_names(), 100_000);
    assert_ne!(h.max_distinct_names(), d.max_distinct_names());
    assert_eq!(h.max_distinct_name_bytes(), 8_388_608);
    assert_ne!(h.max_distinct_name_bytes(), d.max_distinct_name_bytes());
}

/// A long stream of new names must not grow the name table without limit.
#[cfg(feature = "std")]
#[test]
fn distinct_name_limits_bound_the_name_table_of_a_stream() {
    // Line 1 holds `<r>`, and line `i + 2` holds the element `n{i:04}` twice.
    let mut xml = String::from("<r>");
    for i in 0..2_000 {
        write!(xml, "\n<n{i:04}/><n{i:04} n{i:04}=''/>").unwrap();
    }
    xml.push_str("</r>");

    // `r` and `n0000` to `n0998` are 1,000 names. Repeated names and an attribute that repeats
    // an element name do not count again.
    let by_count = ReaderOptions::default().with_max_distinct_names(1_000);
    // `r` and `n0000` to `n0198` are 1 + 199 * 5 = 996 bytes.
    let by_bytes = ReaderOptions::default().with_max_distinct_name_bytes(1_000);
    for (options, context, line) in [
        (by_count, "distinct name limit exceeded", 1_001),
        (by_bytes, "distinct name byte limit exceeded", 201),
    ] {
        let mut reader = IoEventReader::from_reader_with_options(xml.as_bytes(), &options);
        let error = loop {
            match reader.next_event() {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error,
                None => panic!("the reader accepted every name with the {context} limit"),
            }
        };
        assert_eq!(error.category(), ErrorCategory::ResourceLimit, "{error}");
        assert_eq!(error.context(), Some(context));
        assert_eq!(error.position().line, line, "{error}");
    }

    let unlimited = ReaderOptions::default().with_max_distinct_names(2_001);
    assert_eq!(first_error(&xml, unlimited), None);
}

/// The result of reading `xml` as comparable data: the recorded events, or the error category,
/// context, and position.
#[cfg(feature = "std")]
type Outcome = Result<Vec<String>, (ErrorCategory, Option<String>, Position)>;

#[cfg(feature = "std")]
fn outcome(xml: &str, options: ReaderOptions) -> Outcome {
    string_events(xml, options).map_err(|error| {
        (
            error.category(),
            error.context().map(str::to_owned),
            error.position(),
        )
    })
}

#[cfg(feature = "std")]
fn chunked_outcome(chunks: &[&[u8]], options: ReaderOptions, io: bool) -> Outcome {
    let result = if io {
        io_events(chunks, options)
    } else {
        byte_events(chunks, options)
    };
    result.map_err(|error| {
        (
            error.category(),
            error.context().map(str::to_owned),
            error.position(),
        )
    })
}

#[test]
#[cfg(feature = "std")]
fn suspended_lexical_scans_agree_with_whole_input_parsing_at_every_split() {
    let coalesced = ReaderOptions::default().with_coalesce_character_data(true);
    let cases = [
        ("<r>ab<![CDATA[cde]]></r>", coalesced.with_max_text_len(4)),
        ("<r>ab<![CDATA[cdefg]]></r>", coalesced.with_max_text_len(4)),
        ("<r>abcdef</r>", coalesced.with_max_text_len(4)),
        ("<r>a&amp;bcdef</r>", coalesced.with_max_text_len(4)),
        ("<r>a&b</r>", ReaderOptions::default()),
        ("<r>a&amp<b/></r>", coalesced),
        (
            "<r a   =  '1'  b='2'   /><s  ></s  ></r>",
            ReaderOptions::default().with_recover(true),
        ),
        ("<rrrrrr/>", ReaderOptions::default().with_max_name_len(4)),
        (
            r#"<r aaaaaa="1"/>"#,
            ReaderOptions::default().with_max_name_len(4),
        ),
    ];
    for (xml, options) in cases {
        let expected = outcome(xml, options);
        let bytes = xml.as_bytes();
        let single: Vec<_> = bytes.chunks(1).collect();
        for io in [false, true] {
            assert_eq!(
                chunked_outcome(&single, options, io),
                expected,
                "{xml} by bytes"
            );
            for first in 0..=bytes.len() {
                for second in first..=bytes.len() {
                    let chunks = [&bytes[..first], &bytes[first..second], &bytes[second..]];
                    assert_eq!(
                        chunked_outcome(&chunks, options, io),
                        expected,
                        "{xml} split at {first} and {second}, io {io}"
                    );
                }
            }
        }
    }
}

#[test]
#[cfg(feature = "std")]
fn a_coalesced_text_scan_survives_buffer_compaction() {
    let options = ReaderOptions::default().with_coalesce_character_data(true);
    let mut xml = String::from("<r>");
    xml.push_str(&"<a/>".repeat(5_000));
    let text_at = xml.len();
    xml.push_str("text<![CDATA[more]]>tail</r>");
    let expected = outcome(&xml, options);
    let Ok(events) = &expected else {
        panic!("the document must parse");
    };
    assert!(
        events.contains(&"text textmoretail".to_owned()),
        "{events:?}"
    );
    let bytes = xml.as_bytes();
    for split in [text_at + 2, text_at + 6, text_at + 15, text_at + 22] {
        let chunks = [&bytes[..split], &bytes[split..]];
        for io in [false, true] {
            assert_eq!(
                chunked_outcome(&chunks, options, io),
                expected,
                "{split} {io}"
            );
        }
    }
}

#[test]
#[cfg(feature = "std")]
fn distinct_name_limits_hold_on_every_attribute_namespace_and_default_path() {
    let documents = [
        r#"<r a="1" b="2" c="3" d="4"/>"#,
        r#"<x><r a="1" b="2" c="3"/><r a="1" b="2" c="3"/><r a="1" b="2" e="3"/></x>"#,
        r#"<p:r xmlns:p="urn:p" p:a="1" b="2"/>"#,
        r#"<x xmlns:p="urn:p"><p:r p:a="1" q="2"/></x>"#,
        r#"<q:r a="1"/>"#,
        r#"<q:r a="&amp;"/>"#,
        r#"<q:r xmlns:p="urn:p"/>"#,
        r#"<!DOCTYPE r [<!ATTLIST r p:d CDATA "v" xmlns:p CDATA "urn:p">]><r/>"#,
        r#"<!DOCTYPE r [<!ATTLIST r p:d CDATA "v">]><r/>"#,
        "<r \u{e9}=\"1\" \u{fc}=\"2\" \u{f6}=\"3\"/>",
    ];
    for xml in documents {
        let expected = outcome(xml, ReaderOptions::default());
        for (context, limited) in [
            (
                "distinct name limit exceeded",
                ReaderOptions::with_max_distinct_names as fn(ReaderOptions, usize) -> ReaderOptions,
            ),
            (
                "distinct name byte limit exceeded",
                ReaderOptions::with_max_distinct_name_bytes,
            ),
        ] {
            let mut limit = 1;
            loop {
                let result = outcome(xml, limited(ReaderOptions::default(), limit));
                match &result {
                    Err((category, Some(found), _)) if found == context => {
                        assert_eq!(*category, ErrorCategory::ResourceLimit, "{xml} {limit}");
                    }
                    _ => {
                        assert_eq!(result, expected, "{xml} with {context} {limit}");
                        break;
                    }
                }
                limit += 1;
                assert!(limit < 256, "{xml} never fit the {context}");
            }
            assert!(limit > 1, "{xml} fit one name or byte");
        }
    }
}

#[test]
#[cfg(feature = "std")]
fn repeated_attribute_shapes_report_the_same_errors_as_a_first_tag() {
    const SHAPE: &str = r#"<r a="1" b="2" c="3"/>"#;
    for (tag, kind) in [
        (r#"<r a="1" b c="3"/>"#, ErrorKind::MalformedTag),
        (r#"<r a="1" b=2 c="3"/>"#, ErrorKind::MalformedTag),
        (SHAPE, ErrorKind::MismatchedEndTag),
    ] {
        let first = format!("<x>{tag}</y>");
        let repeated = format!("<x>{SHAPE}{tag}</y>");
        let (Err(first), Err(repeated)) = (
            outcome(&first, ReaderOptions::default()),
            outcome(&repeated, ReaderOptions::default()),
        ) else {
            panic!("{tag} must fail");
        };
        assert_eq!(first.0, repeated.0, "{tag}");
        assert_eq!(first.1, repeated.1, "{tag}");
        assert_eq!(
            repeated.2.byte_offset - first.2.byte_offset,
            SHAPE.len(),
            "{tag} error column moves with the earlier tag"
        );
        assert_eq!(
            first_error(&format!("<x>{tag}</y>"), ReaderOptions::default()),
            Some(kind)
        );
    }
}

#[test]
#[cfg(feature = "std")]
fn a_long_non_ascii_attribute_name_reports_the_name_length_limit() {
    let options = ReaderOptions::default().with_max_name_len(4);
    for xml in [
        "<r \u{e9}\u{e9}\u{e9}=\"1\"/>",
        "<r a=\"1\" \u{e9}\u{e9}\u{e9}=\"1\"/>",
    ] {
        let Err((category, context, _)) = outcome(xml, options) else {
            panic!("{xml} must exceed the name length limit");
        };
        assert_eq!(category, ErrorCategory::ResourceLimit, "{xml}");
        assert_eq!(
            context.as_deref(),
            Some("name length limit exceeded"),
            "{xml}"
        );
    }
    let options = ReaderOptions::default().with_max_name_len(6);
    assert_eq!(
        outcome("<r \u{e9}\u{e9}\u{e9}=\"1\"/>", options),
        Ok(vec![
            "start r".into(),
            "\u{e9}\u{e9}\u{e9}=1".into(),
            "end r".into(),
            "done".into()
        ])
    );
}

#[test]
fn hardening_limits_are_enforced() {
    fn first_err(mut r: StringEventReader<'_>) -> ErrorKind {
        loop {
            match r.next_event() {
                Some(Ok(_)) => {}
                Some(Err(e)) => return ErrorKind::from(&e),
                None => panic!("expected error"),
            }
        }
    }

    let opts = ReaderOptions::default().with_max_attributes_per_element(1);
    assert_eq!(
        first_err(StringEventReader::from_str_with_options(
            r#"<r a="1" b="2"/>"#,
            &opts
        )),
        ErrorKind::ResourceLimit
    );
    let opts = ReaderOptions::default().with_max_attributes_per_element(1);
    assert_eq!(
        first_err(StringEventReader::from_str_with_options(
            r#"<r a="&amp;" b="2"/>"#,
            &opts
        )),
        ErrorKind::ResourceLimit
    );

    let opts = ReaderOptions::default().with_max_name_len(1);
    assert_eq!(
        first_err(StringEventReader::from_str_with_options("<long/>", &opts)),
        ErrorKind::ResourceLimit
    );

    let opts = ReaderOptions::default().with_max_text_len(1);
    assert_eq!(
        first_err(StringEventReader::from_str_with_options(
            "<r>too</r>",
            &opts
        )),
        ErrorKind::ResourceLimit
    );

    let opts = ReaderOptions::default().with_max_document_size(3);
    assert_eq!(
        first_err(StringEventReader::from_str_with_options("<r/>", &opts)),
        ErrorKind::ResourceLimit
    );
}

#[cfg(feature = "std")]
#[test]
fn encoded_input_limits_count_source_bytes_and_string_limits_count_utf8() {
    let latin1 = b"<?xml version='1.0' encoding='iso-8859-1'?><r>\xe9\xe9</r>".to_vec();
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend("<r>hello</r>".encode_utf16().flat_map(u16::to_le_bytes));
    for bytes in [latin1, utf16] {
        let options = ReaderOptions::default().with_max_document_size(bytes.len());
        for size in [1, 3, bytes.len()] {
            let chunks: Vec<_> = bytes.chunks(size).collect();
            let expected = byte_events(&chunks, options).unwrap();
            assert_eq!(io_events(&chunks, options).unwrap(), expected);
            for error in [
                byte_events(&chunks, options.with_max_document_size(bytes.len() - 1)).unwrap_err(),
                io_events(&chunks, options.with_max_document_size(bytes.len() - 1)).unwrap_err(),
            ] {
                assert_eq!(error.category(), ErrorCategory::ResourceLimit, "{error}");
            }
        }
    }
    let xml = "<r>éé</r>";
    let options = ReaderOptions::default().with_max_document_size(xml.len());
    string_events(xml, options).unwrap();
    assert_eq!(
        string_events(xml, options.with_max_document_size(xml.len() - 1))
            .unwrap_err()
            .category(),
        ErrorCategory::ResourceLimit
    );
}

#[cfg(feature = "std")]
#[test]
fn each_parameter_entity_reference_costs_dtd_work_and_constant_time() {
    let xml = format!(
        "<!DOCTYPE r [<!ENTITY % e \"\">{}]><r/>",
        "%e;".repeat(200_000)
    );
    let limited = ReaderOptions::default().with_max_dtd_work(1_000_000);
    let error = string_events(&xml, limited).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit, "{error}");
    assert_eq!(error.context(), Some("DTD work limit exceeded"));
    // Within the default allowance the subset is accepted, without rescanning the DTD text
    // before each reference to find its line and column.
    assert!(string_events(&xml, ReaderOptions::default()).is_ok());
}

#[test]
fn hostile_external_subsets_are_scanned_in_linear_time() {
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#;
    let depth = 50_000;
    for (dtd, expected) in [
        ("%".repeat(400_000), Some(ErrorKind::InvalidName)),
        (
            format!("{}{}", "<![INCLUDE[".repeat(depth), "]]>".repeat(depth)),
            None,
        ),
        (
            format!("{}<!ELEMENT r EMPTY>", "<![IGNORE[".repeat(depth)),
            Some(ErrorKind::MalformedDoctype),
        ),
    ] {
        let mut reader =
            ResourceReader::new(xml, &ReaderOptions::default(), |_, _| Some(dtd.clone()));
        let mut kind = None;
        while let Some(event) = reader.next_event() {
            if let Err(error) = event {
                kind = Some(ErrorKind::from(&error));
                break;
            }
        }
        assert_eq!(kind, expected, "{}", &dtd[..16]);
    }
}

#[cfg(feature = "std")]
#[test]
fn cumulative_dtd_work_rejects_repeated_small_chunk_parsing() {
    let xml = format!(
        "<!DOCTYPE r [<!ENTITY % p '<!ELEMENT x EMPTY>'>{}]><r/>",
        "%p;".repeat(30)
    );
    let options = ReaderOptions::default().with_max_dtd_work(8_000);
    string_events(&xml, options).unwrap();
    byte_events(&[xml.as_bytes()], options).unwrap();
    io_events(&[xml.as_bytes()], options).unwrap();
    let chunks: Vec<_> = xml.as_bytes().chunks(1).collect();
    for error in [
        byte_events(&chunks, options).unwrap_err(),
        io_events(&chunks, options).unwrap_err(),
    ] {
        assert_eq!(error.category(), ErrorCategory::ResourceLimit, "{error}");
        assert_eq!(error.context(), Some("DTD work limit exceeded"));
    }
    let generous = options.with_max_dtd_work(1_000_000);
    assert_eq!(
        byte_events(&chunks, generous).unwrap(),
        string_events(&xml, generous).unwrap()
    );
}

#[test]
fn external_dtd_text_charges_meet_an_exact_work_limit() {
    const SUBSET: &str = "<!ELEMENT r ANY><!ATTLIST r a CDATA #IMPLIED>";
    const VALUE: &str = "abcdefghijklmnopqrstuvwxyz";
    const BODY: &str = "abcdefghijklmnopqrstuvwxyz0123456789";
    const ENTITY: &str = r#"<!ENTITY g "%e;">"#;
    const INTERNAL_PE_ENTITY: &str = r#"<!ENTITY g "%p;">"#;
    let external_subset = r#"<!DOCTYPE r SYSTEM "r.dtd">"#;
    let external_pe = r#"<!DOCTYPE r [<!ENTITY % ext SYSTEM "ext.dtd">%ext;]>"#;
    let internal_pe_in_value = format!(r#"<!DOCTYPE r SYSTEM "r.dtd" [<!ENTITY % p "{VALUE}">]>"#);
    let external_pe_in_value = r#"<!DOCTYPE r SYSTEM "r.dtd" [<!ENTITY % e SYSTEM "e.txt">]>"#;
    // Every resource request suspends the doctype and parses it again from its start once the
    // resource is provided, so the doctype extent is charged once more per request. An external
    // subset is charged when loaded, when its parameter entities are expanded, and when its
    // declarations are parsed; an external parameter entity is charged when expanded and when
    // parsed; a parameter entity inside an entity value is charged for its replacement text.
    let cases = [
        (
            "external subset",
            external_subset.to_string(),
            vec![("r.dtd", SUBSET.to_string())],
            2 * external_subset.len() + 3 * SUBSET.len(),
        ),
        (
            "external parameter entity",
            external_pe.to_string(),
            vec![("ext.dtd", SUBSET.to_string())],
            2 * external_pe.len() + 2 * SUBSET.len(),
        ),
        (
            "internal parameter entity in an entity value",
            internal_pe_in_value.clone(),
            vec![("r.dtd", INTERNAL_PE_ENTITY.to_string())],
            2 * internal_pe_in_value.len() + 3 * INTERNAL_PE_ENTITY.len() + VALUE.len(),
        ),
        (
            "external parameter entity in an entity value",
            external_pe_in_value.to_string(),
            vec![
                ("r.dtd", ENTITY.to_string()),
                ("e.txt", format!("<?xml encoding='UTF-8'?>{BODY}")),
            ],
            3 * external_pe_in_value.len() + 2 * 3 * ENTITY.len() + BODY.len(),
        ),
    ];
    for (name, doctype, resources, charge) in cases {
        let xml = format!("{doctype}<r/>");
        let (_, error) = crate::work_budget::assert_exact_work_limit(charge as u64, |limit| {
            let options =
                ReaderOptions::default().with_max_dtd_work(usize::try_from(limit).unwrap());
            ResourceReader::validate_bytes(xml.as_bytes(), &options, |_, system| {
                resources
                    .iter()
                    .find(|(id, _)| *id == system)
                    .map(|(_, text)| text.clone())
            })
            .map(|()| name)
            .map_err(|error| (name, error))
        });
        assert_eq!(error.category(), ErrorCategory::ResourceLimit, "{name}");
        assert_eq!(error.context(), Some("DTD work limit exceeded"), "{name}");
    }
}

#[test]
fn empty_leaf_and_skipped_entity_chains_hit_expansion_limit() {
    // Exponential entity chains ending in an empty leaf (or skipped undeclared entity)
    // must charge per expansion step and fail with EntityLimitExceeded instead of hanging.
    let mut decls = String::from("<!ENTITY e0 \"\">");
    for i in 1..=12 {
        let prev = format!("&e{};", i - 1);
        decls.push_str(&format!("<!ENTITY e{i} \"{}\">", prev.repeat(10)));
    }
    let attr_xml = format!("<!DOCTYPE r [{decls}]><r a=\"&e12;\"/>");
    let content_xml = format!("<!DOCTYPE r [{decls}]><r>&e12;</r>");
    let opts = ReaderOptions::default().with_entity_expansion_limit(1_000);
    for xml in [attr_xml, content_xml] {
        let mut r = StringEventReader::from_str_with_options(&xml, &opts);
        let err = loop {
            match r.next_event() {
                Some(Ok(_)) => {}
                Some(Err(e)) => break e,
                None => panic!("expected expansion limit error"),
            }
        };
        assert_eq!(ErrorKind::from(&err), ErrorKind::EntityLimitExceeded);
    }

    // Same zero-output exponential chain via a skipped undeclared entity with an external subset.
    let mut skipped_decls = String::from("<!ENTITY s0 \"&undeclared;\">");
    for i in 1..=12 {
        let prev = format!("&s{};", i - 1);
        skipped_decls.push_str(&format!("<!ENTITY s{i} \"{}\">", prev.repeat(10)));
    }
    let skipped_attr = format!("<!DOCTYPE r SYSTEM \"ext.dtd\" [{skipped_decls}]><r a=\"&s12;\"/>");
    let skipped_content = format!("<!DOCTYPE r SYSTEM \"ext.dtd\" [{skipped_decls}]><r>&s12;</r>");
    for xml in [skipped_attr, skipped_content] {
        let mut r = StringEventReader::from_str_with_options(&xml, &opts);
        let err = loop {
            match r.next_event() {
                Some(Ok(_)) => {}
                Some(Err(e)) => break e,
                None => panic!("expected expansion limit error for skipped undeclared chain"),
            }
        };
        assert_eq!(ErrorKind::from(&err), ErrorKind::EntityLimitExceeded);
    }
}

#[test]
fn large_dtd_enumerations_mixed_models_and_attlists_scale_without_quadratic_scans() {
    // Enumerations, mixed content models, and large ATTLISTs above LINEAR_SCAN_LIMIT
    // use indexed lookups while preserving duplicate, required, fixed, and tokenized checks.
    const COUNT: usize = 300;
    let enum_tokens: String = (0..COUNT)
        .map(|i| format!("t{i}"))
        .collect::<Vec<_>>()
        .join("|");
    let valid_enum = format!(
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r k ({enum_tokens}) #IMPLIED>]><r k=\"t299\"/>"
    );
    let validate = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut r = StringEventReader::from_str_with_options(&valid_enum, &validate);
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }
    let dup_enum = format!(
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r k ({enum_tokens}|t150) #IMPLIED>]><r/>"
    );
    let mut r = StringEventReader::from_str_with_options(&dup_enum, &validate);
    let mut err = None;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            err = Some(e);
            break;
        }
    }
    assert!(
        err.is_some(),
        "duplicate enumeration token must be rejected"
    );

    let mixed_names: String = (0..COUNT)
        .map(|i| format!("e{i}"))
        .collect::<Vec<_>>()
        .join("|");
    let dup_mixed = format!("<!DOCTYPE r [<!ELEMENT r (#PCDATA|{mixed_names}|e42)*>]><r/>");
    let mut r = StringEventReader::from_str_with_options(&dup_mixed, &validate);
    let mut err = None;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            err = Some(e);
            break;
        }
    }
    assert!(
        err.is_some(),
        "duplicate mixed content name must be rejected"
    );

    // Large ATTLIST with tokenized, #REQUIRED, and #FIXED declarations across many elements.
    let mut attlist = String::from("<!ATTLIST e req NMTOKEN #REQUIRED fix CDATA #FIXED \"ok\"");
    for i in 0..COUNT {
        attlist.push_str(&format!(" a{i} NMTOKEN #IMPLIED"));
    }
    attlist.push('>');
    let mut attrs = String::from(" req=\"  val  \" fix=\"ok\"");
    for i in 0..64 {
        attrs.push_str(&format!(" a{i}=\"  v{i}  \""));
    }
    let body = format!("<e{attrs}/>").repeat(40);
    let xml = format!("<!DOCTYPE r [<!ELEMENT r (e*)><!ELEMENT e EMPTY>{attlist}]><r>{body}</r>");
    let mut seen_req = 0usize;
    let mut r = StringEventReader::from_str_with_options(&xml, &validate);
    while let Some(ev) = r.next_event() {
        if let EventKind::StartElement {
            name, attributes, ..
        } = ev.unwrap().kind()
            && name.local == "e"
        {
            assert_eq!(
                attributes
                    .iter()
                    .find(|a| a.name.local == "req")
                    .map(|a| a.value),
                Some("val")
            );
            assert_eq!(
                attributes
                    .iter()
                    .find(|a| a.name.local == "a0")
                    .map(|a| a.value),
                Some("v0")
            );
            seen_req += 1;
        }
    }
    assert_eq!(seen_req, 40);

    let missing_req =
        format!("<!DOCTYPE r [<!ELEMENT r (e*)><!ELEMENT e EMPTY>{attlist}]><r><e a0=\"v0\"/></r>");
    let mut r = StringEventReader::from_str_with_options(&missing_req, &validate);
    let mut missing_err = None;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            missing_err = Some(e);
            break;
        }
    }
    assert!(
        missing_err.is_some(),
        "missing #REQUIRED attribute must fail"
    );
}

#[test]
fn oversized_names_stop_at_bound_and_recovery_respects_resource_limits() {
    // read_name bounds scanning at max_name_len + 1 (both ASCII and UTF-8), and
    // parse_start_tag_attributes never swallows ResourceLimit errors in recovery mode.
    let opts = ReaderOptions::default().with_max_name_len(8);
    let long_ascii = format!("<{}/>", "a".repeat(100_000));
    let long_utf8 = format!("<{}/>", "é".repeat(50_000));
    for xml in [&long_ascii, &long_utf8] {
        let mut r = StringEventReader::from_str_with_options(xml, &opts);
        let err = loop {
            match r.next_event() {
                Some(Ok(_)) => {}
                Some(Err(e)) => break e,
                None => panic!("expected name length limit error"),
            }
        };
        assert_eq!(err.category(), ErrorCategory::ResourceLimit);
        assert_eq!(err.context(), Some("name length limit exceeded"));
    }

    // Streaming fails as soon as max_name_len + 1 bytes arrive, without waiting for `>`.
    let mut byte_reader = ByteReader::with_options(&opts);
    let mut op = byte_reader.push(b"<aaaaaaaaa").unwrap();
    let mut limit_err = None;
    while let Some(step) = op.next_item() {
        if let Err(e) = step {
            limit_err = Some(e);
            break;
        }
    }
    let err = limit_err.expect("streaming must reject oversized name before closing delimiter");
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(err.context(), Some("name length limit exceeded"));

    // Recovery mode must not swallow ResourceLimit errors in attribute parsing.
    let recover_name = ReaderOptions::default()
        .with_recover(true)
        .with_max_name_len(4);
    let mut r = StringEventReader::from_str_with_options(r#"<r longattr="1"/>"#, &recover_name);
    let err = loop {
        match r.next_event() {
            Some(Ok(_)) => {}
            Some(Err(e)) => break e,
            None => panic!("recovery must not bypass max_name_len"),
        }
    };
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);

    let recover_attrs = ReaderOptions::default()
        .with_recover(true)
        .with_max_attributes_per_element(1);
    let mut r = StringEventReader::from_str_with_options(r#"<r a="1" b="2"/>"#, &recover_attrs);
    let err = loop {
        match r.next_event() {
            Some(Ok(_)) => {}
            Some(Err(e)) => break e,
            None => panic!("recovery must not bypass max_attributes_per_element"),
        }
    };
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn entity_literals_with_many_unterminated_percent_and_char_ref_openers_stay_linear() {
    // External PE text containing thousands of unterminated `%` or `&#` openers (plus
    // many PE declarations) must expand and build replacement text in linear time, while
    // malformed numeric references terminated by `;` are still rejected.
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#;
    let pct_body = "%".repeat(20_000);
    let mut r = ResourceReader::new(xml, &ReaderOptions::default(), |_, sys| match sys {
        "r.dtd" => Some(r#"<!ENTITY % pe SYSTEM "pe.ent"><!ENTITY e "%pe;">"#.into()),
        "pe.ent" => Some(pct_body.clone()),
        _ => None,
    });
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }

    let ref_body = "&#".repeat(20_000);
    let mut r = ResourceReader::new(xml, &ReaderOptions::default(), |_, sys| match sys {
        "r.dtd" => Some(r#"<!ENTITY % pe SYSTEM "pe.ent"><!ENTITY e "%pe;">"#.into()),
        "pe.ent" => Some(ref_body.clone()),
        _ => None,
    });
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }

    // Also exercise include_char_refs_into when expanding an entity with many `&#` in CDATA.
    let xml_with_pe_ref = r#"<!DOCTYPE r SYSTEM "r.dtd"><r>&e;</r>"#;
    let cdata_body = "&#".repeat(5_000);
    let mut r = ResourceReader::new(
        xml_with_pe_ref,
        &ReaderOptions::default(),
        |_, sys| match sys {
            "r.dtd" => {
                Some(r#"<!ENTITY % pe SYSTEM "pe.ent"><!ENTITY e "<![CDATA[%pe;]]>">"#.into())
            }
            "pe.ent" => Some(cdata_body.clone()),
            _ => None,
        },
    );
    let mut text_len = 0usize;
    while let Some(ev) = r.next_event() {
        if let EventKind::CData(t) = ev.unwrap().kind() {
            text_len += t.len();
        }
    }
    assert_eq!(text_len, 10_000);

    for malformed in ["&#!;", "&# 65;"] {
        let mut r = ResourceReader::new(xml, &ReaderOptions::default(), |_, sys| match sys {
            "r.dtd" => Some(r#"<!ENTITY % pe SYSTEM "pe.ent"><!ENTITY e "%pe;">"#.into()),
            "pe.ent" => Some(malformed.into()),
            _ => None,
        });
        let err = loop {
            match r.next_event() {
                Some(Ok(_)) => {}
                Some(Err(e)) => break e,
                None => panic!("expected invalid numeric char ref error for {malformed}"),
            }
        };
        assert_eq!(ErrorKind::from(&err), ErrorKind::InvalidEntityReference);
    }
}

#[cfg(feature = "std")]
#[test]
fn coalesced_entity_expansion_enforces_max_text_len_incrementally() {
    // Multi-part entity replacement text appended during coalescing enforces max_text_len
    // on every chunk, before unbounded accumulation.
    let xml = r#"<!DOCTYPE r [<!ENTITY e "aaa<![CDATA[bbb]]>ccc">]><r>&e;</r>"#;
    let opts = ReaderOptions::default()
        .with_coalesce_character_data(true)
        .with_max_text_len(4);
    let err = string_events(xml, opts).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(err.context(), Some("text length limit exceeded"));
    let chunks: Vec<_> = xml.as_bytes().chunks(1).collect();
    for streamed in [
        byte_events(&chunks, opts).unwrap_err(),
        io_events(&chunks, opts).unwrap_err(),
    ] {
        assert_eq!(streamed.category(), ErrorCategory::ResourceLimit);
        assert_eq!(streamed.context(), Some("text length limit exceeded"));
    }
}

#[cfg(feature = "std")]
#[test]
fn coalesced_text_limit_reports_exact_same_position_across_all_splits() {
    // Coalesced text length limit error position matches between whole-input and every
    // streaming split boundary.
    let xml = "<r>ab<![CDATA[cd]]>ef</r>";
    let opts = ReaderOptions::default()
        .with_coalesce_character_data(true)
        .with_max_text_len(3);
    let expected = outcome(xml, opts);
    assert!(
        matches!(
            &expected,
            Err((ErrorCategory::ResourceLimit, Some(ctx), _)) if ctx == "text length limit exceeded"
        ),
        "{expected:?}"
    );
    let bytes = xml.as_bytes();
    let single: Vec<_> = bytes.chunks(1).collect();
    for io in [false, true] {
        assert_eq!(chunked_outcome(&single, opts, io), expected);
        for split in 0..=bytes.len() {
            let chunks = [&bytes[..split], &bytes[split..]];
            assert_eq!(
                chunked_outcome(&chunks, opts, io),
                expected,
                "split {split}, io {io}"
            );
        }
    }
}
