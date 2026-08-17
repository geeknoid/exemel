#![expect(clippy::unwrap_used, reason = "test code")]

use exemel::stream::adapters::IoEventReader;
use std::collections::VecDeque;

#[cfg(target_pointer_width = "64")]
use exemel::Error;
#[cfg(target_pointer_width = "64")]
use exemel::ErrorCategory;
use exemel::dom::ReadOnlyDocument;
#[cfg(target_pointer_width = "64")]
use exemel::schematron::SchematronForStreaming;
#[cfg(target_pointer_width = "64")]
use exemel::schematron::SchematronForStreamingOptions;
use exemel::schematron::ValidationOptions;
use exemel::schematron::ValidationReport;
use exemel::stream::adapters::StringEventReader;
#[cfg(target_os = "linux")]
use std::env;
use std::fmt::Write as _;
#[cfg(target_os = "linux")]
use std::fs;
use std::io::{self, Cursor, Read};
#[cfg(target_os = "linux")]
use std::process;

#[cfg(target_pointer_width = "64")]
#[test]
fn indexed_rules_preserve_skipped_path_union_and_first_match_work_charges() {
    let source = "<schema><pattern>\
        <rule context='miss1|miss2'><assert test='false()'>unreachable</assert></rule>\
        <rule context='parent/item'><assert test='false()'>wrong-parent</assert></rule>\
        <rule context='item|root/item'><assert test='@missing'>found</assert></rule>\
        <rule context='item'><assert test='false()'>claimed</assert></rule>\
        </pattern></schema>";
    for (source, expected) in [
        (source.to_string(), 660),
        (
            format!(
                "<schema>\
                 <pattern><rule context='before1|before2'><report test='true()'>before</report></rule></pattern>\
                 {}\
                 <pattern><rule context='after/end'><report test='true()'>after</report></rule></pattern>\
                 </schema>",
                source
                    .strip_prefix("<schema>")
                    .unwrap()
                    .strip_suffix("</schema>")
                    .unwrap(),
            ),
            674,
        ),
    ] {
        let error = crate::work_budget::assert_exact_work_limit(expected, |work| {
            let schema = SchematronForStreaming::compile_with_options(
                ReadOnlyDocument::parse(StringEventReader::from_str(&source)).unwrap(),
                SchematronForStreamingOptions::new().with_max_work(work),
            )
            .unwrap()
            .into_result()
            .unwrap();
            let mut session = schema.byte_validator();
            let mut findings = session
                .push(b"<root><item/></root>")
                .unwrap()
                .collect::<exemel::Result<Vec<_>>>()?;
            findings.extend(
                session
                    .finish()
                    .unwrap()
                    .collect::<exemel::Result<Vec<_>>>()?,
            );
            assert_eq!(findings.len(), 1);
            assert_eq!(findings[0].text(), "found");
            Ok::<_, Error>(())
        });
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    }
}

#[test]
fn byte_validation_accepts_large_single_pushes() {
    let schema = support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item">
          <assert test="@id">missing id</assert>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let xml = format!("<root>{}</root>", "<item label='é😀'/>".repeat(10_000));
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    let expected = schema
        .collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()))
        .unwrap();
    assert_eq!(expected.messages().len(), 10_000);
    for input in [xml.as_bytes(), utf16.as_slice()] {
        assert!(input.len() > 128 * 1024);
        for chunk_size in [input.len(), 8191] {
            let mut session = schema.byte_validator();
            let mut findings = Vec::new();
            for chunk in input.chunks(chunk_size) {
                for finding in session.push(chunk).unwrap() {
                    findings.push(finding.unwrap());
                }
            }
            for finding in session.finish().unwrap() {
                findings.push(finding.unwrap());
            }
            let actual: ValidationReport = findings.into_iter().collect();
            assert_eq!(actual, expected);
        }
    }
}

#[track_caller]
fn compare(schema: &str, xml: &str) {
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let expected = sch
        .collect_validation(&ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap();
    let mut reader = IoEventReader::from_reader(Cursor::new(xml.as_bytes()));
    let actual = support::compile_streaming_schema(schema, |_| None)
        .unwrap()
        .collect_reader(&mut reader)
        .unwrap();
    assert_eq!(actual, expected);
    let checked = support::compile_streaming_schema(schema, |_| None).unwrap();
    let mut session = checked.collected_bytes();
    for chunk in xml.as_bytes().chunks(1) {
        session.push(chunk).unwrap();
    }
    assert_eq!(session.finish().unwrap(), expected);
}

#[test]
fn duplicate_definition_ids_keep_first_match_and_reference_order() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern><rule context="item">
        <assert test="@ok" diagnostics="missing second first second"
          properties="second missing first second">missing</assert>
      </rule></pattern>
      <diagnostics>
        <diagnostic id="first">first diagnostic</diagnostic>
        <diagnostic id="second" xml:lang="en">second diagnostic</diagnostic>
        <diagnostic id="second">duplicate diagnostic</diagnostic>
      </diagnostics>
      <properties>
        <property id="first">first property</property>
        <property id="second">second property</property>
        <property id="second">duplicate property</property>
      </properties>
    </schema>"#;
    let xml = "<root><item/><item ok=\"1\"/><item/></root>";
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let report = sch
        .collect_validation(&ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap();
    assert_eq!(report.messages().len(), 2);
    for message in report.messages() {
        let diagnostics = message
            .diagnostics()
            .iter()
            .map(|d| (d.id(), d.text(), d.lang()))
            .collect::<Vec<_>>();
        assert_eq!(
            diagnostics,
            [
                ("second", "second diagnostic", Some("en")),
                ("first", "first diagnostic", None),
                ("second", "second diagnostic", Some("en")),
            ]
        );
        let properties = message
            .properties()
            .iter()
            .map(|p| (p.id(), p.text()))
            .collect::<Vec<_>>();
        assert_eq!(
            properties,
            [
                ("second", "second property"),
                ("first", "first property"),
                ("second", "second property"),
            ]
        );
    }
    compare(schema, xml);
}

#[test]
fn duplicate_ns_prefixes_resolve_to_the_last_binding_in_dom_and_streaming() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <ns prefix="p" uri="urn:a"/>
      <pattern>
        <rule context="p:item"><assert test="@p:ok">missing ok</assert></rule>
      </pattern>
      <ns prefix="p" uri="urn:b"/>
    </schema>"#;
    let xml = r#"<root xmlns:a="urn:a" xmlns:b="urn:b">
        <a:item/><b:item/><b:item b:ok="1"/><a:item a:ok="1"/>
      </root>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let report = sch
        .collect_validation(&ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap();
    let locations = report
        .messages()
        .map(|message| message.location().to_string())
        .collect::<Vec<_>>();
    assert_eq!(locations.len(), 1, "{locations:?}");
    assert!(locations[0].contains("urn:b"), "{locations:?}");
    compare(schema, xml);
}

#[test]
fn xml_prefixed_names_need_no_declaration_in_dom_and_streaming() {
    compare(
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
          <pattern><rule context="item">
            <assert test="@xml:lang = 'en'">not English</assert>
          </rule></pattern>
        </schema>"#,
        r#"<root><item xml:lang="en"/><item xml:lang="fr"/><item lang="en"/></root>"#,
    );
}

#[test]
fn local_paths_union_namespaces_and_first_rule_agree_with_dom() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <ns prefix="o" uri="urn:order"/>
      <pattern>
        <rule context="o:order/o:item[@x]"><assert test="@ok">unsupported</assert></rule>
      </pattern>
    </schema>"#;
    support::compile_streaming_schema(schema, |_| None).unwrap_err();

    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <ns prefix="o" uri="urn:order"/>
      <diagnostics><diagnostic id="d">Check <name/> again</diagnostic></diagnostics>
      <properties><property id="p">Fixed message</property></properties>
      <pattern>
        <rule context="o:order/o:item | o:other">
          <assert id="required" role="error" diagnostics="d" properties="p"
            test="@id and not(@o:flag = 'bad')">Missing id on <name/></assert>
          <report test="@id = 'special' or @o:flag != 'good'">Review <name/></report>
        </rule>
        <rule context="o:item"><assert test="false()">should never fire</assert></rule>
      </pattern>
      <pattern><rule context="o:item"><report test="true()">Second pattern</report></rule></pattern>
    </schema>"#;
    compare(
        schema,
        r#"<order xmlns="urn:order" xmlns:x="urn:order">
             <item x:flag="bad"/><item id="special" x:flag="good"/>
             <wrap><other id="x"/><item id="x"/></wrap><item id="x" x:flag="no"/>
           </order>"#,
    );
}

#[test]
fn absolute_paths_and_phase_selection_agree_with_dom() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" defaultPhase="a">
      <phase id="a"><active pattern="first"/></phase>
      <phase id="b"><active pattern="second"/></phase>
      <pattern id="first"><rule context="/root/item"><assert test="@id">id</assert></rule></pattern>
      <pattern id="second"><rule context="item"><report test="true()">item</report></rule></pattern>
    </schema>"#;
    let xml = "<root><item/><wrap><item/></wrap><item id=\"x\"/></root>";
    let sch = support::compile_schema(schema, |_| None).unwrap();
    for phase in ["#ALL", "#DEFAULT", "a", "b"] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        let mut reader = IoEventReader::from_reader(Cursor::new(xml));
        assert_eq!(
            support::compile_streaming_schema_with_phase(schema, |_| None, phase)
                .unwrap()
                .collect_reader(&mut reader)
                .unwrap(),
            sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase(phase))
                .unwrap(),
        );
        let checked =
            support::compile_streaming_schema_with_phase(schema, |_| None, phase).unwrap();
        let mut bytes = checked.collected_bytes();
        bytes.push(xml.as_bytes()).unwrap();
        assert_eq!(
            bytes.finish().unwrap(),
            sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase(phase))
                .unwrap()
        );
    }
}

#[test]
fn byte_sessions_preserve_every_encoding_boundary_and_sink_findings() {
    let schema = support::compile_schema(
        r#"<schema><pattern><rule context="item">
          <assert test="@label = 'café 😀'">missing label on <name/></assert>
          <report test="true()">seen</report>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let checked = support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item">
          <assert test="@label = 'café 😀'">missing label on <name/></assert>
          <report test="true()">seen</report>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let xml = "<root><item label='café 😀'/><item/></root>";
    let mut reader = IoEventReader::from_reader(Cursor::new(xml));
    let mut sink_messages = Vec::new();
    checked
        .collect_reader_with(&mut reader, |message| sink_messages.push(message))
        .unwrap();
    let expected = checked
        .collect_reader(&mut IoEventReader::from_reader(Cursor::new(xml)))
        .unwrap();
    assert!(!expected.is_valid());
    assert_eq!(
        expected.messages().cloned().collect::<Vec<_>>(),
        sink_messages
    );
    let mut encodings = vec![xml.as_bytes().to_vec()];
    let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
    utf8_bom.extend_from_slice(xml.as_bytes());
    encodings.push(utf8_bom);
    let declaration = format!("<?xml version='1.0' encoding='UTF-16'?>{xml}");
    for little_endian in [true, false] {
        let mut bytes = if little_endian {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        bytes.extend(declaration.encode_utf16().flat_map(|unit| {
            if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            }
        }));
        encodings.push(bytes);
    }
    for bytes in encodings {
        for split in 0..=bytes.len() {
            let mut session = checked.collected_bytes();
            session.push(&bytes[..split]).unwrap();
            session.push([]).unwrap();
            session.push(&bytes[split..]).unwrap();
            assert_eq!(session.finish().unwrap(), expected, "split {split}");
        }
        let mut session = checked.collected_bytes();
        for byte in bytes.chunks(1) {
            session.push(byte).unwrap();
        }
        assert_eq!(session.finish().unwrap(), expected);
    }
    let legacy = b"<?xml version='1.0' encoding='ISO-8859-1'?><item label='caf\xe9'/>";
    let expected = schema
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item label='café'/>")).unwrap(),
        )
        .unwrap();
    let mut session = checked.collected_bytes();
    for byte in legacy.chunks(1) {
        session.push(byte).unwrap();
    }
    assert_eq!(session.finish().unwrap(), expected);
}

#[test]
fn assertion_findings_never_fail_push_and_reports_alone_remain_valid() {
    let checked = support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item"><report test="true()">seen</report>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let mut session = checked.collected_bytes();
    session.push("<item/>").unwrap();
    let report = session.finish().unwrap();
    assert!(report.is_valid());
    assert_eq!(report.messages().count(), 1);
}

#[test]
fn byte_budget_is_cumulative_and_operational_errors_are_sticky() {
    use exemel::stream::ReaderOptions;

    let checked = support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item"><assert test="false()">finding</assert>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let xml = b"<root><item/><item/></root>";
    let mut exact = checked
        .collected_bytes_with_options(&ReaderOptions::default().with_max_document_size(xml.len()));
    for byte in xml.chunks(1) {
        exact.push(byte).unwrap();
    }
    assert_eq!(exact.finish().unwrap().messages().count(), 2);
    let mut limited = checked.collected_bytes_with_options(
        &ReaderOptions::default().with_max_document_size(xml.len() - 1),
    );
    for byte in xml[..xml.len() - 1].chunks(1) {
        limited.push(byte).unwrap();
    }
    let original = limited.push(&xml[xml.len() - 1..]).unwrap_err();
    assert_eq!(limited.push(b"<extra/>").unwrap_err(), original);
    assert_eq!(limited.push([]).unwrap_err(), original);
    assert_eq!(limited.finish().unwrap_err(), original);

    let mut malformed = checked.collected_bytes();
    let original = malformed.push(b"<root></other>").unwrap_err();
    assert_eq!(malformed.push([]).unwrap_err(), original);
    assert_eq!(malformed.finish().unwrap_err(), original);

    let mut decoding = checked.collected_bytes();
    let original = decoding.push(b"<root>\xff").unwrap_err();
    assert!(original.is_invalid_encoding());
    assert_eq!(decoding.push(b"</root>").unwrap_err(), original);
    assert_eq!(decoding.finish().unwrap_err(), original);
}

#[test]
fn decoder_finalization_precedes_incomplete_xml_and_never_yields_partial_report() {
    let checked = support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item"><assert test="false()">finding</assert>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let mut session = checked.collected_bytes();
    session.push(b"<root><item/>\xf0\x9f").unwrap();
    assert!(session.finish().unwrap_err().is_invalid_encoding());
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend("<root>".encode_utf16().flat_map(u16::to_le_bytes));
    bytes.push(0x3c);
    let mut session = checked.collected_bytes();
    for byte in bytes.chunks(1) {
        session.push(byte).unwrap();
    }
    assert!(session.finish().unwrap_err().is_invalid_encoding());
    let mut session = checked.collected_bytes();
    session.push(b"<root><item/>").unwrap();
    session.finish().unwrap_err();
    checked.collected_bytes().finish().unwrap_err();
}

#[test]
fn inactive_patterns_are_checked_before_starting_byte_input() {
    support::compile_streaming_schema(
        r#"<schema defaultPhase="local"><phase id="local"><active pattern="yes"/></phase>
          <pattern id="yes"><rule context="item"><assert test="@id">id</assert></rule></pattern>
          <pattern id="no"><rule context="item"><assert test="child">unsupported</assert></rule></pattern>
        </schema>"#, |_| None
    ).unwrap_err();
}

#[test]
fn malformed_event_envelopes_are_rejected_by_collector_and_sink() {
    use exemel::model::{Attributes, EventKind, Namespaces, XmlEvent, XmlName};
    use exemel::stream::adapters::EventReader;
    struct Events {
        events: VecDeque<EventKind<'static>>,
    }
    impl EventReader<'static> for Events {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            self.events
                .pop_front()
                .map(|event| Ok(XmlEvent::new(event)))
        }
    }
    let start = EventKind::StartDocument { declaration: None };
    let open = EventKind::StartElement {
        name: XmlName::new("root"),
        attributes: Attributes::new(&[]),
        namespaces: Namespaces::new(&[]),
        empty: false,
    };
    let close = EventKind::EndElement {
        name: XmlName::new("root"),
    };
    let wrong = EventKind::EndElement {
        name: XmlName::new("other"),
    };
    let end = EventKind::EndDocument;
    let prefixed = |prefix| XmlName {
        local: "root",
        namespace: Some("urn:r"),
        prefix: Some(prefix),
    };

    let checked = support::compile_streaming_schema("<schema/>", |_| None).unwrap();
    let mut reader = Events {
        events: VecDeque::from([
            start.clone(),
            EventKind::StartElement {
                name: prefixed("a"),
                attributes: Attributes::new(&[]),
                namespaces: Namespaces::new(&[]),
                empty: false,
            },
            EventKind::EndElement {
                name: prefixed("b"),
            },
            end.clone(),
        ]),
    };
    let error = checked.collect_reader(&mut reader).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("mismatched streaming end-element event"),
        "{error}"
    );
    for events in [
        vec![],
        vec![open.clone(), close.clone()],
        vec![start.clone(), close.clone(), end.clone()],
        vec![start.clone(), open.clone(), wrong, end.clone()],
        vec![start.clone(), open.clone(), end.clone()],
        vec![start.clone(), open.clone(), close.clone()],
        vec![
            start.clone(),
            open.clone(),
            close.clone(),
            open.clone(),
            close.clone(),
            end.clone(),
        ],
        vec![
            start.clone(),
            start.clone(),
            open.clone(),
            close.clone(),
            end.clone(),
        ],
        vec![
            start.clone(),
            open.clone(),
            close.clone(),
            end.clone(),
            end.clone(),
        ],
        vec![start, EventKind::Text("outside"), open, close, end],
    ] {
        let mut reader = Events {
            events: events.clone().into(),
        };
        let collected = checked.collect_reader(&mut reader).unwrap_err();
        let mut reader = Events {
            events: events.into(),
        };
        assert_eq!(
            checked
                .collect_reader_with(&mut reader, |_| {})
                .unwrap_err(),
            collected
        );
    }
}

#[test]
fn rejects_unsupported_expressions_before_reader_consumption() {
    for context in [
        "item[1]",
        "parent::item",
        "//item",
        "item//sub",
        "*",
        "item/@id",
    ] {
        let xml = format!(
            r#"<schema><pattern><rule context="{context}"><assert test="@id">id</assert></rule></pattern></schema>"#
        );

        support::compile_streaming_schema(xml, |_| None)
            .expect_err("unsupported context must fail during setup");
    }
    for test in [
        "count(child) > 0",
        "child",
        "@a = /root/@a",
        "$global",
        "@a = 'x' and child",
    ] {
        let xml = format!(
            r#"<schema><pattern><rule context="item"><assert test="{test}">id</assert></rule></pattern></schema>"#
        );

        support::compile_streaming_schema(xml, |_| None)
            .expect_err("unsupported test must fail during setup");
    }

    support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item">
           <assert test="@id">value <value-of select="@id"/></assert>
           </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap_err();

    support::compile_streaming_schema(
        r#"<schema><let name="x" value="1"/><pattern><rule context="item">
           <assert test="@id">id</assert></rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap_err();
}

#[test]
fn rejects_pattern_rule_and_diagnostic_dependencies_during_preflight() {
    for (schema, expected) in [
        (
            r#"<schema><pattern><let name="x" value="1"/>
              <rule context="item"><assert test="@id">id</assert></rule>
              </pattern></schema>"#,
            "pattern <let>",
        ),
        (
            r#"<schema><pattern><rule context="item"><let name="x" value="1"/>
              <assert test="@id">id</assert></rule></pattern></schema>"#,
            "rule <let>",
        ),
        (
            r#"<schema><diagnostics><diagnostic id="dynamic">
              <value-of select="@id"/></diagnostic></diagnostics>
              <pattern><rule context="item"><assert diagnostics="dynamic"
              test="@id">id</assert></rule></pattern></schema>"#,
            "<value-of>",
        ),
        (
            r#"<schema><properties><property id="dynamic">
              <value-of select="@id"/></property></properties>
              <pattern><rule context="item"><assert properties="dynamic"
              test="@id">id</assert></rule></pattern></schema>"#,
            "<value-of>",
        ),
    ] {
        let error = support::compile_streaming_schema(schema, |_| None)
            .expect_err("unsupported streaming dependency");
        assert!(error.to_string().contains(expected), "{schema}: {error}");
    }
}

#[test]
fn checks_referenced_static_diagnostics_and_properties_before_emitting_them() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <diagnostics><diagnostic id="hint">Missing <name/></diagnostic></diagnostics>
      <properties><property id="detail">Provide an identifier</property></properties>
      <pattern><rule context="item"><assert diagnostics="hint" properties="detail"
        test="@id">missing id</assert></rule></pattern></schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let xml = "<item/>";
    let mut reader = IoEventReader::from_reader(Cursor::new(xml));
    let report = support::compile_streaming_schema(schema, |_| None)
        .unwrap()
        .collect_reader(&mut reader)
        .unwrap();
    assert_eq!(report.messages().len(), 1);
    assert_eq!(
        report.messages().next().unwrap().diagnostics()[0].text(),
        "Missing item"
    );
    assert_eq!(
        report.messages().next().unwrap().properties()[0].text(),
        "Provide an identifier"
    );
    assert_eq!(
        report,
        sch.collect_validation(&ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
    );
}

#[test]
fn unresolved_diagnostic_and_property_references_are_omitted_from_the_report() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <diagnostics><diagnostic id="available">known hint</diagnostic></diagnostics>
      <properties><property id="available">known detail</property></properties>
      <pattern><rule context="item"><assert diagnostics="missing" properties="absent"
        test="@id">missing id</assert></rule></pattern></schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let xml = "<item/>";
    let mut reader = IoEventReader::from_reader(Cursor::new(xml));
    let streamed = support::compile_streaming_schema(schema, |_| None)
        .unwrap()
        .collect_reader(&mut reader)
        .unwrap();
    assert_eq!(streamed.messages().len(), 1);
    assert_eq!(streamed.messages().next().unwrap().diagnostics(), []);
    assert_eq!(streamed.messages().next().unwrap().properties(), []);
    assert_eq!(
        streamed,
        sch.collect_validation(&ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
    );
}

#[test]
fn local_boolean_tests_and_streaming_sink_agree_with_dom() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <ns prefix="p" uri="urn:items"/>
      <pattern><rule context="p:root/p:item">
        <assert test="not(@id = 'bad') and (@id != 'ok' or @p:flag)">invalid item</assert>
        <report test="false() or (@id and true())">item present</report>
      </rule></pattern></schema>"#;
    let xml = r#"<p:root xmlns:p="urn:items"><p:item id="bad"/>
      <p:item id="ok"/><p:item id="ok" p:flag="yes"/><p:item id="other"/>
      <p:item/></p:root>"#;
    compare(schema, xml);
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let plan = support::compile_streaming_schema(schema, |_| None).unwrap();
    let mut reader = IoEventReader::from_reader(Cursor::new(xml));
    let mut received = Vec::new();
    plan.collect_reader_with(&mut reader, |message| received.push(message))
        .unwrap();
    assert_eq!(
        received,
        sch.collect_validation(&ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
            .messages()
            .cloned()
            .collect::<Vec<_>>()
    );
    assert_eq!(received.len(), 7);
}

#[test]
fn malformed_reader_input_returns_error_not_valid_report() {
    let plan = support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item"><assert test="@id">id</assert></rule></pattern></schema>"#, |_| None).unwrap();
    let mut reader = IoEventReader::from_reader(Cursor::new("<root><item/></root><broken"));
    plan.collect_reader(&mut reader).unwrap_err();
}

#[test]
fn wide_name_vocabulary_fails_instead_of_growing_indexes_without_bound() {
    let mut xml = String::from("<root>");
    for n in 0..4100 {
        write!(xml, "<different{n}/>").unwrap();
    }
    xml.push_str("</root>");
    let mut reader = IoEventReader::from_reader(Cursor::new(xml));
    let error = support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item"><assert test="@id">id</assert></rule></pattern></schema>"#, |_| None)
        .unwrap()
        .collect_reader(&mut reader)
        .unwrap_err();
    assert!(error.to_string().contains("4096"), "{error}");
}

struct Repeated {
    offset: usize,
    count: usize,
}

impl Read for Repeated {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let prefix = b"<root>";
        let item = b"<item id=\"x\"/>";
        let suffix = b"</root>";
        let total = prefix.len() + item.len() * self.count + suffix.len();
        let n = buf.len().min(total.saturating_sub(self.offset));
        for (i, byte) in buf[..n].iter_mut().enumerate() {
            let pos = self.offset + i;
            *byte = if pos < prefix.len() {
                prefix[pos]
            } else if pos < prefix.len() + item.len() * self.count {
                item[(pos - prefix.len()) % item.len()]
            } else {
                suffix[pos - prefix.len() - item.len() * self.count]
            };
        }
        self.offset += n;
        Ok(n)
    }
}

#[cfg(target_os = "linux")]
fn peak_resident_kib() -> usize {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
#[cfg(target_os = "linux")]
fn growing_input_has_bounded_working_memory_with_sink() {
    const CHILD: &str = "EXEMEL_SCHEMATRON_MEMORY_CHILD";
    if env::var_os(CHILD).is_none() {
        // VmHWM covers the entire process. Other tests running concurrently can raise it
        // independently of streaming validation, so measure in a dedicated test process.
        let output = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "streaming::growing_input_has_bounded_working_memory_with_sink",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("running 1 test"),
            "isolated memory test did not pass ({}):\n{}\n{}",
            output.status,
            stdout,
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let plan = support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item"><assert test="@id">id</assert></rule></pattern></schema>"#, |_| None).unwrap();
    let mut reader = IoEventReader::from_reader(Repeated {
        offset: 0,
        count: 1000,
    });
    let mut messages = 0;
    plan.collect_reader_with(&mut reader, |_| messages += 1)
        .unwrap();
    assert_eq!(messages, 0);
    let before = peak_resident_kib();
    let mut reader = IoEventReader::from_reader(Repeated {
        offset: 0,
        count: 200_000,
    });
    plan.collect_reader_with(&mut reader, |_| messages += 1)
        .unwrap();
    assert_eq!(messages, 0);
    let after = peak_resident_kib();
    assert!(
        after.saturating_sub(before) < 16 * 1024,
        "RSS grew by {} KiB",
        after.saturating_sub(before)
    );
}

use crate::support;

use crate::schematron_collected::{CollectStreamingValidation, CollectValidation};
