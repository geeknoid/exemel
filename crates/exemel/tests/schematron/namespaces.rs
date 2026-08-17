//! Namespace bindings declared with `<ns>` and undeclared-prefix rejection.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::schematron_collected::CollectValidation;
use crate::support::{self, SCH, validate};
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Navigator;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;

#[test]
fn namespaced_document_via_ns_bindings() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <ns prefix="o" uri="urn:orders"/>
      <pattern>
        <rule context="o:order">
          <assert test="o:line">order needs a line</assert>
        </rule>
      </pattern>
    </schema>"#;
    let ok = validate(schema, r#"<order xmlns="urn:orders"><line/></order>"#);
    assert!(ok.is_valid(), "{:?}", ok.messages());
    let bad = validate(schema, r#"<order xmlns="urn:orders"/>"#);
    assert!(!bad.is_valid());
}

#[test]
fn undeclared_context_prefix_is_a_compile_error() {
    let schema = format!(
        r#"<schema xmlns="{SCH}"><pattern>
             <rule context="ghost:item"><assert test="@id">every item needs an id</assert></rule>
           </pattern></schema>"#
    );
    let err = support::compile_schema(&schema, |_| None)
        .map(|_| ())
        .expect_err("an undeclared @context prefix must not compile");
    assert!(
        err.to_string().contains("ghost"),
        "the error should name the offending prefix: {err}"
    );
}

#[test]
fn an_ns_without_a_prefix_binds_nothing() {
    let schema = format!(
        r#"<schema xmlns="{SCH}"><ns uri="urn:ghost"/><pattern>
             <rule context="ghost:item"><assert test="@id">every item needs an id</assert></rule>
           </pattern></schema>"#
    );
    let err = support::compile_schema(&schema, |_| None)
        .map(|_| ())
        .expect_err("an <ns> without a prefix must not declare one");
    assert!(err.to_string().contains("ghost"), "{err}");
}

#[test]
fn undeclared_non_ascii_context_prefix_is_a_compile_error() {
    for prefix in ["é", "gé"] {
        let schema = format!(
            r#"<schema xmlns="{SCH}"><pattern>
                 <rule context="{prefix}:item"><assert test="@id">every item needs an id</assert></rule>
               </pattern></schema>"#
        );
        let err = support::compile_schema(&schema, |_| None)
            .map(|_| ())
            .expect_err("an undeclared non-ASCII @context prefix must not compile");
        assert!(
            err.to_string().contains(&format!("'{prefix}'")),
            "the error should name the offending prefix: {err}"
        );
    }
}

#[test]
fn undeclared_context_prefix_never_reports_violating_document_valid() {
    // If the prefix were left unresolved, the rule would match nothing, every assert would go
    // unevaluated, and a document that violates the rule would come back "valid".
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <ns prefix="good" uri="urn:good"/>
             <pattern>
               <rule context="ghost:item"><assert test="@id">every item needs an id</assert></rule>
             </pattern>
           </schema>"#
    );
    let violating = r#"<doc xmlns:ghost="urn:evil"><ghost:item/></doc>"#;
    match support::compile_schema(&schema, |_| None) {
        Err(_) => {}
        Ok(sch) => {
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(violating)).unwrap();
            let report = sch.collect_validation(&doc).unwrap();
            assert!(
                !report.is_valid(),
                "a violating document was reported valid: {:?}",
                report.messages()
            );
        }
    }
}

#[test]
fn declared_prefixes_and_ordinary_expressions_compile() {
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <ns prefix="g" uri="urn:good"/>
             <pattern>
               <rule context="g:item"><assert test="@id">needs id</assert></rule>
               <rule context="/doc/thing | descendant-or-self::other[@a='p:not-a-prefix']">
                 <assert test="true()">ok</assert>
               </rule>
               <rule context="*[@xml:lang]"><assert test="true()">ok</assert></rule>
               <rule context="child::plain[position() = 1]"><assert test="true()">ok</assert></rule>
               <rule context="g:*"><assert test="true()">ok</assert></rule>
             </pattern>
           </schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<doc xmlns:g="urn:good"><g:item/></doc>"#,
    ))
    .unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    assert!(!report.is_valid(), "the g:item rule must have run");
    assert_eq!(report.messages().len(), 1);
}

#[test]
fn namespace_qualified_variable_reference_is_not_flagged_as_undeclared_prefix() {
    // `$ghost:threshold` is a variable reference (`QName` after `$`), not an element/attribute
    // name — the colon there must not be mistaken for an undeclared namespace prefix, even
    // though "ghost" names no `<ns>` in this schema. If the scanner mistook it for one, this
    // schema would be rejected at compile time with "undeclared namespace prefix 'ghost'".
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <ns prefix="g" uri="urn:good"/>
             <pattern>
               <rule context="g:item[$ghost:threshold]">
                 <assert test="true()">ok</assert>
               </rule>
             </pattern>
           </schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None)
        .expect("a variable reference must not be rejected as an undeclared namespace prefix");
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<doc xmlns:g="urn:good"><g:item/></doc>"#,
    ))
    .unwrap();
    // The variable is unbound at validation time; the compile-time prefix scan is the target.
    sch.collect_validation(&doc).unwrap_err();
}

#[test]
fn abstract_pattern_parameters_are_substituted_before_the_prefix_check() {
    // `$prefix` expands to a *declared* prefix, so the instantiated context must compile.
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <ns prefix="g" uri="urn:good"/>
             <pattern abstract="true" id="abs">
               <rule context="$target"><assert test="@id">needs id</assert></rule>
             </pattern>
             <pattern is-a="abs" id="concrete"><param name="target" value="g:item"/></pattern>
           </schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<doc xmlns:g="urn:good"><g:item/></doc>"#,
    ))
    .unwrap();
    assert!(!sch.collect_validation(&doc).unwrap().is_valid());
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn namespace_axis_beside_let_fragments_sees_every_binding_before_and_after_materialization() {
    use exemel::dom::{Document, ReadOnlyDocument};
    use exemel::schematron::ValidationMessage;
    use exemel::stream::adapters::StringEventReader;

    let sch = support::compile_schema(
        format!(
            r#"<schema xmlns="{SCH}"><let name="fragment"><x/></let><pattern><rule context="c">
                 <report test="true()"><value-of select="count(namespace::*)"/>
                   <value-of select="namespace::b"/></report>
               </rule></pattern></schema>"#
        ),
        |_| None,
    )
    .unwrap();
    let xml = "<r xmlns:a='urn:a' xmlns:b='urn:b'><c/></r>";
    let texts = |doc: &dyn Navigator| {
        let report = sch.collect_validation(doc).unwrap();
        report
            .messages()
            .map(ValidationMessage::text)
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(texts(&read_only), ["3 urn:b"]);
    let mut doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(texts(&doc), ["3 urn:b"]);
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(texts(&doc), ["3 urn:b"]);
}
