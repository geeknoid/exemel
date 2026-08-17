//! Message content: rendered text, diagnostics, properties, and ignored message children.
#![expect(clippy::unwrap_used, reason = "test code")]

use exemel::schematron::MessageKind;

use crate::schematron_collected::CollectValidation;
use crate::support::{self, validate};
use core::ptr;
use exemel::dom::ReadOnlyDocument;
use exemel::schematron::Property;
use exemel::stream::adapters::StringEventReader;
use std::cell::Cell;

#[test]
fn findings_share_static_metadata_and_keep_dynamic_text_after_schema_drop() {
    let report = {
        let schema = support::compile_schema(
            "<schema><pattern><rule context='item'>\
             <assert test='@missing' id='shared' role='warning' diagnostics='d d' properties='p'>\
             pre<name/>fix \u{2003}<value-of select='@x'/> tail</assert>\
             </rule></pattern><diagnostics><diagnostic id='d' xml:lang='en'>detail</diagnostic>\
             </diagnostics><properties><property id='p'>property</property></properties></schema>",
            |_| None,
        )
        .unwrap();
        let input = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<root><item x='one'/><item x='two'/></root>",
        ))
        .unwrap();
        schema.collect_validation(&input).unwrap()
    };
    let messages: Vec<_> = report.messages().collect();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].text(), "preitemfix one tail");
    assert_eq!(messages[1].text(), "preitemfix two tail");
    assert!(ptr::eq(messages[0].test(), messages[1].test()));
    assert!(ptr::eq(
        messages[0].id().unwrap(),
        messages[1].id().unwrap()
    ));
    assert!(ptr::eq(
        messages[0].role().unwrap(),
        messages[1].role().unwrap()
    ));
    for (left, right) in messages[0]
        .diagnostics()
        .iter()
        .zip(messages[1].diagnostics())
    {
        assert_eq!(left.text(), "detail");
        assert!(ptr::eq(left.id(), right.id()));
        assert!(ptr::eq(left.lang().unwrap(), right.lang().unwrap()));
    }
    assert!(ptr::eq(
        messages[0].properties()[0].id(),
        messages[1].properties()[0].id()
    ));
}

#[test]
fn literal_documents_render_in_assertion_diagnostic_and_property_messages() {
    let schema = support::compile_schema(
        r#"<schema>
          <pattern><rule context="item"><assert test="@valid" diagnostics="d" properties="p">
            Value <value-of select="document('aux.xml')/r/@v"/> on <name path="document('aux.xml')/r"/>.
          </assert></rule></pattern>
          <diagnostics><diagnostic id="d">Detail <value-of select="document('aux.xml')/r/@v"/>.</diagnostic></diagnostics>
          <properties><property id="p"><name path="document('aux.xml')/r/@v"/>=<value-of select="document('aux.xml')/r/@v"/></property></properties>
        </schema>"#,
        |_| None,
    )
    .unwrap();
    for (xml, valid) in [("<item/>", false), ("<item valid='yes'/>", true)] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        let requests = Cell::new(0);
        let report = support::validate_documents(&schema, &doc, None, |uri| {
            assert_eq!(uri, "aux.xml");
            requests.set(requests.get() + 1);
            Some("<r v='external'/>".to_owned())
        })
        .unwrap();
        assert_eq!(requests.get(), 1);
        assert_eq!(report.is_valid(), valid);
        if !valid {
            let message = report.messages().next().unwrap();
            assert_eq!(message.text(), "Value external on r.");
            assert_eq!(message.to_string(), "Value external on r.");
            assert_eq!(message.diagnostics()[0].text(), "Detail external.");
            assert_eq!(message.properties()[0].text(), "v=external");
        }
    }
}

#[test]
fn diagnostics_are_rendered_and_attached() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule context="line">
          <assert test="@qty" diagnostics="d-qty">missing qty</assert>
        </rule>
      </pattern>
      <diagnostics>
        <diagnostic id="d-qty">Line <name/> should carry a qty attribute.</diagnostic>
      </diagnostics>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(r"<doc><line/></doc>")).unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    assert_eq!(report.messages().len(), 1);
    let m = &report.messages().next().unwrap();
    assert_eq!(m.kind(), MessageKind::Assert);
    assert_eq!(
        m.diagnostics()
            .iter()
            .map(|d| d.text().to_owned())
            .collect::<Vec<_>>(),
        vec!["Line line should carry a qty attribute.".to_string()]
    );
}

#[test]
fn properties_and_name_path_render_in_fired_messages() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule context="item">
          <assert test="@id" properties="p missing">
            Need <name path="@class"/> on <name path="'not-a-node'"/>.
          </assert>
        </rule>
      </pattern>
      <properties>
        <foreign:property xmlns:foreign="urn:foreign" id="ignored">Ignored.</foreign:property>
        <property>Missing id is ignored.</property>
        <property id="p">Class is <value-of select="@class"/>.</property>
      </properties>
    </schema>"#;
    let report = validate(schema, r#"<doc><item class="primary"/></doc>"#);
    assert_eq!(report.messages().len(), 1);
    assert_eq!(report.messages().next().unwrap().text(), "Need class on .");
    assert_eq!(report.messages().next().unwrap().properties().len(), 1);
    assert_eq!(report.messages().next().unwrap().properties()[0].id(), "p");
    assert_eq!(
        report.messages().next().unwrap().properties()[0].text(),
        "Class is primary."
    );
}

#[test]
fn referenced_property_is_matched_by_exact_id() {
    // The `properties="p1"` reference must render property `p1`, not merely *some* property. With
    // two candidates present, an `==`⇒`!=` flip in the id filter would instead pick `p2`.
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
        <pattern>
          <rule context="line">
            <assert test="@qty" properties="p1">missing qty</assert>
          </rule>
        </pattern>
        <properties>
          <property id="p1">First property.</property>
          <property id="p2">Second property.</property>
        </properties>
      </schema>"#;
    let report = validate(schema, r"<doc><line/></doc>");
    assert_eq!(report.messages().len(), 1);
    assert_eq!(report.messages().next().unwrap().properties().len(), 1);
    assert_eq!(report.messages().next().unwrap().properties()[0].id(), "p1");
    assert_eq!(
        report.messages().next().unwrap().properties()[0].text(),
        "First property."
    );
}

#[test]
fn foreign_namespace_property_is_not_compiled() {
    // A `<property>` in a non-Schematron namespace must be skipped when compiling the <properties>
    // block. If the compile guard's `||` degrades to `&&`, the foreign `p2` would be compiled and
    // then satisfy the `properties="p1 p2"` reference, adding a second rendered property.
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" xmlns:x="urn:x">
        <pattern>
          <rule context="line">
            <assert test="@qty" properties="p1 p2">missing qty</assert>
          </rule>
        </pattern>
        <properties>
          <property id="p1">Real property.</property>
          <x:property id="p2">Foreign property.</x:property>
        </properties>
      </schema>"#;
    let report = validate(schema, r"<doc><line/></doc>");
    assert_eq!(report.messages().len(), 1);
    let ids: Vec<&str> = report
        .messages()
        .next()
        .unwrap()
        .properties()
        .iter()
        .map(Property::id)
        .collect();
    assert_eq!(ids, vec!["p1"]);
}

#[test]
fn ignored_schema_rule_and_message_children_are_skipped() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <title>ignored schema title</title>
      <foreign:schema-note xmlns:foreign="urn:foreign"/>
      <pattern>
        <rule context="item">
          <foreign:note xmlns:foreign="urn:foreign"/>
          <title>ignored schematron child</title>
          <assert test="@id" diagnostics="missing known">
            Need <foreign:span xmlns:foreign="urn:foreign">ignored</foreign:span><value-of/> id.
          </assert>
        </rule>
      </pattern>
      <diagnostics>
        <foreign:diag xmlns:foreign="urn:foreign"/>
        <diagnostic id="known">Known diagnostic.</diagnostic>
      </diagnostics>
    </schema>"#;
    let report = validate(schema, r"<doc><item/></doc>");
    assert_eq!(report.messages().len(), 1);
    assert_eq!(report.messages().next().unwrap().text(), "Need id.");
    assert_eq!(
        report
            .messages()
            .next()
            .unwrap()
            .diagnostics()
            .iter()
            .map(|d| d.text().to_owned())
            .collect::<Vec<_>>(),
        vec!["Known diagnostic.".to_string()]
    );
}

#[cfg(feature = "serde")]
#[test]
fn report_serializes_its_validity_and_messages() {
    use serde_json::json;

    let schema = "<schema><pattern><rule context='item'>\
        <assert test='@valid' id='a' role='error' diagnostics='d' properties='p'>bad item</assert>\
        <report test='@note'>noted</report>\
        </rule></pattern><diagnostics><diagnostic id='d' xml:lang='en'>detail</diagnostic>\
        </diagnostics><properties><property id='p'>property</property></properties></schema>";
    let report = validate(schema, "<item note='x'/>");
    let location = report.messages().next().unwrap().location().to_owned();
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({
            "valid": false,
            "messages": [
                {
                    "kind": "Assert",
                    "id": "a",
                    "role": "error",
                    "test": "@valid",
                    "location": location,
                    "text": "bad item",
                    "diagnostics": [{ "id": "d", "text": "detail", "lang": "en" }],
                    "properties": [{ "id": "p", "text": "property" }],
                },
                {
                    "kind": "Report",
                    "id": null,
                    "role": null,
                    "test": "@note",
                    "location": location,
                    "text": "noted",
                    "diagnostics": [],
                    "properties": [],
                },
            ],
        })
    );
    let valid = validate(schema, "<item valid='yes'/>");
    assert_eq!(
        serde_json::to_value(&valid).unwrap(),
        json!({ "valid": true, "messages": [] })
    );
}
