//! Security tests: hardened parsing and XInclude retrieval exploits.
//!
//! XInclude is a retrieval feature and therefore a classic local-file-disclosure / SSRF vector.
//! Exemel requests resources from the caller. It never opens files or network connections itself.
//! These tests require an explicit caller answer before any content enters the document.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::LegacyNavigator;
#[cfg(all(feature = "xinclude", feature = "xpath"))]
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
#[cfg(feature = "xinclude")]
use exemel::dom::XIncludeOptions;
use exemel::model::NodeKind;
use exemel::stream::ReaderOptions;
#[cfg(feature = "xinclude")]
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
#[cfg(all(feature = "xinclude", feature = "xpath"))]
use exemel::xpath;
#[cfg(feature = "xinclude")]
#[cfg(feature = "std")]
use std::io;

#[cfg(feature = "xinclude")]
const XI: &str = "http://www.w3.org/2001/XInclude";

#[test]
#[cfg(feature = "xinclude")]
fn xinclude_file_disclosure_is_gated_by_the_caller() {
    let mut doc = Document::parse(StringEventReader::from_str(&format!(
        r#"<r xmlns:xi="{XI}"><xi:include href="file:///etc/passwd" parse="text"/></r>"#
    )))
    .unwrap();

    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    assert_eq!(request.location(), "file:///etc/passwd");
    let err = request.unavailable().unwrap_err();
    assert!(err.is_xinclude());
    assert_eq!(session.finish().unwrap_err(), err);
    assert!(!doc.to_xml_string().unwrap().contains("root:"));
}

#[test]
#[cfg(feature = "xinclude")]
fn xinclude_ssrf_url_is_gated_by_the_caller() {
    let mut doc = Document::parse(StringEventReader::from_str(&format!(
        r#"<r xmlns:xi="{XI}"><xi:include href="http://169.254.169.254/latest/meta-data/" parse="text"/></r>"#
    )))
    .unwrap();

    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    assert_eq!(
        request.location(),
        "http://169.254.169.254/latest/meta-data/"
    );
    assert!(request.unavailable().unwrap_err().is_xinclude());
    session.finish().unwrap_err();
}

#[test]
#[cfg(feature = "xinclude")]
fn xinclude_only_includes_what_the_caller_provides() {
    let mut doc = Document::parse(StringEventReader::from_str(&format!(
        r#"<r xmlns:xi="{XI}"><xi:include href="trusted://frag" parse="text"/></r>"#
    )))
    .unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    assert_eq!(request.location(), "trusted://frag");
    request.provide_text("INJECTED").unwrap();
    session.finish().unwrap();
    assert!(doc.to_xml_string().unwrap().contains("INJECTED"));
}

#[test]
fn hardened_parsing_prohibits_dtds() {
    // A DTD is rejected under the XXE-hardened preset...
    assert!(
        {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(ReaderOptions::hardened()));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    "<!DOCTYPE r><r/>",
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .is_err()
    );
    // ...while DTD-free documents parse normally.
    let doc = {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(ReaderOptions::hardened()));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                "<r>ok</r>",
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    assert_eq!(
        doc.kind(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        ),
        NodeKind::Element
    );
}

#[test]
#[cfg(all(feature = "xinclude", feature = "xpath"))]
fn xinclude_xpointer_isolates_host_document_and_propagates_resource_limit() {
    use exemel::dom::{Document, NavigatorExt};
    use exemel::stream::adapters::StringEventReader;

    let included = "<data><item>ok</item></data>";

    // Predicates referencing host nodes, ancestors, host IDs, or host namespaces must not
    // observe anything outside the included resource.
    for expr in [
        "//item[starts-with(/host/secret, 'top')]",
        "//item[ancestor::host]",
        "//item[id('sec') = 'top-secret']",
        "//item[ancestor::*/namespace::h]",
    ] {
        let xml = format!(
            r#"<host xmlns:xi="{XI}" xmlns:h="urn:host"><secret xml:id="sec">top-secret</secret><xi:include href="inc.xml" xpointer="xpointer({expr})"><xi:fallback><fb/></xi:fallback></xi:include></host>"#
        );
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        for request in session.by_ref() {
            let request = request.unwrap();
            if let Some(selection) = request.selection() {
                let holder = selection.holder();
                assert_eq!(holder.document().root().child_elements().count(), 1);
                assert!(
                    holder
                        .ancestors()
                        .all(|ancestor| ancestor.local_name() != Some("host"))
                );
                assert!(holder.document().element_by_id("sec").is_none());
                xpath::resolve_xinclude_selection(request).unwrap();
            } else {
                request.provide_xml(included).unwrap();
            }
        }
        session.finish().unwrap();
        let output = doc.to_xml_string().unwrap();
        assert!(
            output.contains("<fb></fb>") || output.contains("<fb/>"),
            "{expr}: {output}"
        );
        assert!(!output.contains("<item>"), "{expr}: {output}");
    }

    // Valid absolute and relative paths rooted at the included resource still succeed.
    for expr in ["/data/item", "//item[../self::data]"] {
        let xml = format!(
            r#"<host xmlns:xi="{XI}"><xi:include href="inc.xml" xpointer="xpointer({expr})"/></host>"#
        );
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        for request in session.by_ref() {
            let request = request.unwrap();
            if request.selection().is_some() {
                xpath::resolve_xinclude_selection(request).unwrap();
            } else {
                request.provide_xml(included).unwrap();
            }
        }
        session.finish().unwrap();
        assert!(
            doc.to_xml_string().unwrap().contains("<item>ok</item>"),
            "{expr}"
        );
    }

    // Resource-limit exhaustion during XPointer evaluation must abort the session rather than
    // activating <xi:fallback>.
    let over_budget_exprs = [
        "//item[count(1 to 10000000) > 0]".to_string(),
        format!("//item[{}]", vec!["1"; 4100].join("+")),
        format!("//item[{}1{}]", "(".repeat(70), ")".repeat(70)),
    ];
    for expr in over_budget_exprs {
        let xml = format!(
            r#"<host xmlns:xi="{XI}"><xi:include href="inc.xml" xpointer="xpointer({expr})"><xi:fallback><fb/></xi:fallback></xi:include></host>"#
        );
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let first = session.next().unwrap().unwrap();
        first.provide_xml(included).unwrap();
        let second = session.next().unwrap().unwrap();
        let err = xpath::resolve_xinclude_selection(second).unwrap_err();
        assert_eq!(err.category(), ErrorCategory::ResourceLimit);
        assert!(session.finish().is_err());
        assert!(doc.to_xml_string().unwrap().contains("<xi:include"));
    }
}

#[test]
fn fast_path_dom_parse_str_enforces_default_reader_limits() {
    use exemel::ErrorCategory;
    use exemel::dom::Document;

    let over = 16 * 1024 * 1024 + 1;
    let payload = "a".repeat(over);
    let ws = " ".repeat(over);

    let cases = [
        format!(r#"<r a="{payload}"/>"#),
        format!(r#"<r xmlns:p="urn:p" a="{payload}"/>"#),
        format!(r#"<r xmlns:p="{payload}"/>"#),
        format!("<r></r{ws}>"),
        format!("{ws}<r/>"),
    ];

    for (idx, xml) in cases.iter().enumerate() {
        let err = Document::parse_str(xml).unwrap_err();
        assert_eq!(
            err.category(),
            ErrorCategory::ResourceLimit,
            "Document::parse_str case {idx}: {err}"
        );
        #[cfg(feature = "readonly-dom")]
        {
            let ro_err = exemel::dom::ReadOnlyDocument::parse_str(xml).unwrap_err();
            assert_eq!(
                ro_err.category(),
                ErrorCategory::ResourceLimit,
                "ReadOnlyDocument::parse_str case {idx}: {ro_err}"
            );
        }
    }
}

#[test]
#[cfg(feature = "xinclude")]
fn xinclude_inherits_hardened_reader_policy_from_event_reader() {
    use exemel::dom::{Document, DocumentLoadOptions, DocumentOptions, LoadRequest};
    use exemel::stream::adapters::StringEventReader;

    let host = format!(r#"<r xmlns:xi="{XI}"><xi:include href="inc.xml"/></r>"#);
    let included = "<!DOCTYPE p [<!ENTITY e 'boom'>]><p>&e;</p>";
    let load_opts =
        DocumentLoadOptions::from(DocumentOptions::default().with_xinclude(XIncludeOptions::new()));

    let mut answer_with_dtd = |request: LoadRequest<'_>| match request {
        LoadRequest::Include(req) => req.provide_xml(included),
        _ => unreachable!("expected include request"),
    };

    // StringEventReader with hardened options must propagate DtdPolicy::Prohibit to XInclude.
    let err = Document::parse_with_options(
        StringEventReader::from_str_with_options(&host, &ReaderOptions::hardened()),
        &load_opts,
        Some(&mut answer_with_dtd),
    )
    .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("dtd") || err.is_xinclude(),
        "unexpected error: {err}"
    );

    // ReadOnlyDocument must also inherit the outer reader's hardened policy.
    #[cfg(feature = "readonly-dom")]
    let ro_err = exemel::dom::ReadOnlyDocument::parse_with_options(
        StringEventReader::from_str_with_options(&host, &ReaderOptions::hardened()),
        &load_opts,
        Some(&mut answer_with_dtd),
    )
    .unwrap_err();
    #[cfg(feature = "readonly-dom")]
    assert!(
        ro_err.to_string().to_lowercase().contains("dtd") || ro_err.is_xinclude(),
        "unexpected error: {ro_err}"
    );

    // IoEventReader with hardened options must equally propagate to XInclude.
    #[cfg(feature = "std")]
    let io_err = Document::parse_with_options(
        IoEventReader::from_reader_with_options(
            io::Cursor::new(host.as_bytes()),
            &ReaderOptions::hardened(),
        ),
        &load_opts,
        Some(&mut answer_with_dtd),
    )
    .unwrap_err();
    #[cfg(feature = "std")]
    assert!(
        io_err.to_string().to_lowercase().contains("dtd") || io_err.is_xinclude(),
        "unexpected error: {io_err}"
    );

    // An explicit XIncludeOptions::with_reader_options still overrides the inherited host policy.
    let explicit_opts = DocumentLoadOptions::from(
        DocumentOptions::default()
            .with_xinclude(XIncludeOptions::new().with_reader_options(ReaderOptions::default())),
    );
    let doc = Document::parse_with_options(
        StringEventReader::from_str_with_options(&host, &ReaderOptions::hardened()),
        &explicit_opts,
        Some(&mut answer_with_dtd),
    )
    .unwrap();
    assert!(doc.to_xml_string().unwrap().contains("<p>boom</p>"));
}
