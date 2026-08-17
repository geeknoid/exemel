//! `<include>` expansion through the compilation resolver.
#![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

use crate::schematron_collected::CollectValidation;
use core::cell::Cell;

use crate::support::{self, validate_with};
use core::cell::RefCell;
use exemel::dom::ReadOnlyDocument;
use exemel::schematron::CompilationError;
use exemel::stream::adapters::StringEventReader;

#[test]
fn include_merges_external_patterns_via_resolver() {
    let main = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <include href="lines.sch"/>
      <pattern>
        <rule context="order"><assert test="@id">order needs id</assert></rule>
      </pattern>
    </schema>"#;
    let included = r#"<pattern xmlns="http://purl.oclc.org/dsdl/schematron">
      <rule context="line"><assert test="@qty">line needs qty</assert></rule>
    </pattern>"#;
    let resolver = |href: &str| match href {
        "lines.sch" => Some(included.to_string()),
        _ => None,
    };
    let sch = support::compile_schema(main, resolver).unwrap();
    let doc =
        ReadOnlyDocument::parse(StringEventReader::from_str(r"<order><line/></order>")).unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    // Both the included line/@qty assert and the main order/@id assert fire.
    assert_eq!(report.messages().len(), 2);
    // Unresolvable include errors.
    let _ = support::compile_schema(main, |_| None).expect_err("unresolvable include should error");
}

#[test]
fn include_merges_before_resolving_abstract_references() {
    let main = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <include href="abstracts.sch"/>
      <pattern is-a="required-attr">
        <param name="element" value="line"/>
        <param name="attr" value="qty"/>
      </pattern>
      <pattern>
        <rule context="order"><extends rule="common-id"/></rule>
      </pattern>
    </schema>"#;
    let included = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern abstract="true" id="required-attr">
        <rule context="$element"><assert test="@$attr">missing attr</assert></rule>
      </pattern>
      <pattern>
        <rule abstract="true" id="common-id"><assert test="@id">missing id</assert></rule>
      </pattern>
    </schema>"#;
    let resolver = |href: &str| match href {
        "abstracts.sch" => Some(included.to_string()),
        _ => None,
    };
    let sch = support::compile_schema(main, resolver).unwrap();
    let report = validate_with(&sch, r"<order><line/></order>");
    assert_eq!(report.messages().len(), 2);
}

#[test]
fn included_element_declaring_xml_namespace_is_expanded_without_reemitting_it() {
    // The included pattern explicitly declares `xmlns:xml` (legal, bound to its canonical URI) and
    // uses `xml:lang`. When the include is expanded (base non-empty), the element is re-serialized;
    // the implicit `xml` namespace must be skipped rather than re-emitted as a declaration.
    let main = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <include href="sub/p.sch"/>
      <pattern>
        <rule context="doc"><assert test="@id">doc needs id</assert></rule>
      </pattern>
    </schema>"#;
    let included = r#"<pattern xmlns="http://purl.oclc.org/dsdl/schematron" xmlns:xml="http://www.w3.org/XML/1998/namespace">
      <rule context="line"><assert test="@qty" xml:lang="en">line needs qty</assert></rule>
    </pattern>"#;
    let resolver = |href: &str| (href == "sub/p.sch").then(|| included.to_string());
    let sch = support::compile_schema(main, resolver).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(r"<doc><line/></doc>")).unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    // Both the included line/@qty assert and the main doc/@id assert fire.
    assert_eq!(report.messages().len(), 2);
}

#[test]
fn include_rebuild_preserves_markup_and_rewrites_document_bases() {
    let main = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <include href="dir/main.sch"/>
    </schema>"#;
    let included = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <!-- retained while expanding, ignored by compiler -->
        <?keep ignored?>
        <rule context="doc">
          <assert test="count(document('data.xml')/aux/item) &gt; 1">
            A &amp; B &lt; C &gt; D.
          </assert>
        </rule>
      </pattern>
    </schema>"#;
    let resolver = |href: &str| match href {
        "dir/main.sch" => Some(included.to_string()),
        "dir/data.xml" => Some("<aux><item/></aux>".to_string()),
        _ => None,
    };
    let sch = support::compile_schema(main, resolver).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let report = support::validate_documents(&sch, &doc, None, resolver).unwrap();
    assert_eq!(report.messages().len(), 1);
    assert_eq!(report.messages().next().unwrap().text(), "A & B < C > D.");
}

#[test]
fn include_and_root_attribute_error_edges_are_reported() {
    let escaped_default_phase = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"
        defaultPhase="a&amp;&lt;&quot;">
      <pattern><rule context="item"><assert test="@id">needs id</assert></rule></pattern>
    </schema>"#;
    let _ = support::compile_schema(escaped_default_phase, |_| None).unwrap();

    let include_without_href = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <include/>
    </schema>"#;
    let _ = support::compile_schema(include_without_href, |_| None).unwrap_err();

    let include_cycle = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <include href="self"/>
    </schema>"#;
    let _ =
        support::compile_schema(include_cycle, |_| Some(include_cycle.to_string())).unwrap_err();
}

#[test]
fn nested_include_errors_retain_the_referenced_source_location() {
    let main = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <include href="broken.sch"/>
    </schema>"#;
    for included in [
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><include/></schema>"#,
        r#"<include xmlns="http://purl.oclc.org/dsdl/schematron"/>"#,
    ] {
        let requests = Cell::new(0);
        let error = support::compile_schema(main, |href| {
            assert_eq!(href, "broken.sch");
            requests.set(requests.get() + 1);
            Some(included.to_string())
        })
        .unwrap_err();
        let CompilationError::Schema(diagnostics) = error else {
            panic!("nested include must report a schema error: {error}");
        };
        assert_eq!(requests.get(), 1);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message(), "<include> without an href");
        assert_eq!(diagnostics[0].location(), Some("broken.sch"));
    }
}

#[test]
fn include_base_uri_rewriting_skips_metadata_attributes_and_literal_let_fragments() {
    let main = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <include href="sub/rules.sch"/>
    </schema>"#;
    let included = r#"<pattern xmlns="http://purl.oclc.org/dsdl/schematron" id="document('pat-id.xml')">
      <let name="lit"><p xmlns="" ref="document('literal-attr.xml')">document('literal-text.xml')</p></let>
      <rule context="item">
        <assert id="document('assert-id.xml')" role="document('assert-role.xml')"
                test="document('real.xml')/ok and $lit/p/@ref = &quot;document('literal-attr.xml')&quot; and string($lit/p) = &quot;document('literal-text.xml')&quot;">rebased check</assert>
        <report id="document('report-id.xml')" role="document('report-role.xml')"
                test="true()">meta</report>
      </rule>
    </pattern>"#;
    let sch = support::compile_schema(main, |href| match href {
        "sub/rules.sch" => Some(included.to_string()),
        other => panic!("unexpected compile include {other}"),
    })
    .unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap();
    let requested = RefCell::new(Vec::<String>::new());
    let report = support::validate_documents(&sch, &doc, None, |href| {
        requested.borrow_mut().push(href.to_owned());
        match href {
            "sub/real.xml" => Some("<ok/>".to_string()),
            other => panic!("unexpected auxiliary request {other}"),
        }
    })
    .unwrap();
    assert_eq!(requested.borrow().as_slice(), &["sub/real.xml"]);
    let messages: Vec<_> = report.messages().collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0].id(), Some("document('report-id.xml')"));
    assert_eq!(messages[0].role(), Some("document('report-role.xml')"));
    assert_eq!(messages[0].text(), "meta");
}
