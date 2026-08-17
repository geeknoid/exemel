//! Synthetic diagnostic/property fanout; real-world reference distributions are unknown.

use std::fmt::Write as _;

use exemel::dom::Document;

use exemel::schematron::Schematron;
use exemel::stream::adapters::StringEventReader;

const NODES: usize = 128;

const NS: &str = "http://purl.oclc.org/dsdl/schematron";

pub(super) struct Fixture {
    pub(super) schema: Schematron,
    pub(super) document: Document,
}

pub(super) fn fixture(fired: usize, definitions: usize, references: usize) -> Fixture {
    assert!(fired <= NODES && references <= definitions);
    let ids: Vec<usize> = (0..references).map(|i| definitions - 1 - i).collect();
    let refs = ids
        .iter()
        .map(|id| format!("d{id}"))
        .collect::<Vec<_>>()
        .join(" ");
    let props = ids
        .iter()
        .map(|id| format!("p{id}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut xml = format!(
        r#"<schema xmlns="{NS}"><pattern><rule context="item"><assert test="@ok" diagnostics="{refs}" properties="{props}">missing</assert></rule></pattern><diagnostics>"#
    );
    for id in 0..definitions {
        write!(
            xml,
            r#"<diagnostic id="d{id}">diagnostic {id}</diagnostic>"#
        )
        .unwrap();
    }
    xml.push_str("</diagnostics><properties>");
    for id in 0..definitions {
        write!(xml, r#"<property id="p{id}">property {id}</property>"#).unwrap();
    }
    xml.push_str("</properties></schema>");
    let schema =
        super::compile_schematron(Document::parse(StringEventReader::from_str(&xml)).unwrap())
            .unwrap();
    let mut xml = String::from("<catalog>");
    for i in 0..NODES {
        xml.push_str(if i < fired {
            "<item/>"
        } else {
            "<item ok=\"1\"/>"
        });
    }
    xml.push_str("</catalog>");
    let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let fixture = Fixture { schema, document };
    check_output(&fixture, &ids, fired);
    fixture
}

fn check_output(fixture: &Fixture, ids: &[usize], fired: usize) {
    let report = fixture
        .schema
        .collect_validation(&fixture.document)
        .unwrap();
    assert_eq!(report.messages().len(), fired);
    for (i, message) in report.messages().enumerate() {
        assert_eq!(message.text(), "missing");
        assert_eq!(message.test(), "@ok");
        assert_eq!(
            message.location(),
            format!(
                "/*[local-name()='catalog'][namespace-uri()=''][1]/*[local-name()='item'][namespace-uri()=''][{}]",
                i + 1
            )
        );
        let actual_diagnostics = message
            .diagnostics()
            .iter()
            .map(|d| {
                (
                    d.id().to_owned(),
                    d.text().to_owned(),
                    d.lang().map(str::to_owned),
                )
            })
            .collect::<Vec<_>>();
        let expected_diagnostics = ids
            .iter()
            .map(|id| (format!("d{id}"), format!("diagnostic {id}"), None))
            .collect::<Vec<_>>();
        assert_eq!(actual_diagnostics, expected_diagnostics);
        let actual_properties = message
            .properties()
            .iter()
            .map(|p| (p.id().to_owned(), p.text().to_owned()))
            .collect::<Vec<_>>();
        let expected_properties = ids
            .iter()
            .map(|id| (format!("p{id}"), format!("property {id}")))
            .collect::<Vec<_>>();
        assert_eq!(actual_properties, expected_properties);
    }
}

use super::schematron_collected::CollectValidation;
