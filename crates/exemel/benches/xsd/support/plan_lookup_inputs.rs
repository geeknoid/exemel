use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Schema, ValidationReport};
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) struct PlanLookupInputs {
    schema: Schema,
    document: Document,
}

impl PlanLookupInputs {
    pub(crate) fn new(types: usize, shape: &str) -> Self {
        const NS: &str = "urn:exemel:prepared-model-lookup:namespace-0123456789-shared-prefix";
        let attributes = shape.starts_with("attributes");
        let all = shape == "all";
        assert!(attributes || all || shape == "enum");
        let mut source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='{NS}' targetNamespace='{NS}' elementFormDefault='qualified'>\
            <xs:complexType name='Base'>"
        );
        if attributes {
            for index in 0..32 {
                write!(source, "<xs:attribute name='a{index}' type='xs:string'/>").unwrap();
            }
        } else if all {
            source.push_str("<xs:all>");
            for index in 0..8 {
                write!(source, "<xs:element name='f{index}' type='xs:string'/>").unwrap();
            }
            source.push_str("</xs:all>");
        } else {
            source.push_str("<xs:attribute name='v' type='xs:string' use='required'/>");
        }
        source.push_str("</xs:complexType>");
        for index in 0..types {
            if shape == "enum" {
                write!(
                    source,
                    "<xs:simpleType name='E{index}'><xs:restriction base='xs:string'>"
                )
                .unwrap();
                for value in 0..8 {
                    write!(source, "<xs:enumeration value='ok{value}'/>").unwrap();
                }
                write!(source, "</xs:restriction></xs:simpleType>\
                    <xs:complexType name='T{index}'><xs:complexContent><xs:restriction base='t:Base'>\
                    <xs:attribute name='v' type='t:E{index}' use='required'/>\
                    </xs:restriction></xs:complexContent></xs:complexType>").unwrap();
            } else {
                write!(source, "<xs:complexType name='T{index}'><xs:complexContent><xs:extension base='t:Base'/></xs:complexContent></xs:complexType>").unwrap();
            }
        }
        source.push_str(
            "<xs:element name='r'><xs:complexType><xs:sequence>\
            <xs:element name='i' type='t:Base' maxOccurs='unbounded'/>\
            </xs:sequence></xs:complexType></xs:element></xs:schema>",
        );
        let start = format!(
            "<r xmlns='{NS}' xmlns:t='{NS}' xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'>"
        );
        let mut input = start.clone();
        for record in 0..2000 {
            write!(input, "<i xsi:type='t:T{}'", record % types).unwrap();
            if shape == "attributes-hit" {
                for attribute in 0..32 {
                    write!(input, " a{attribute}='value'").unwrap();
                }
            } else if shape == "enum" {
                write!(input, " v='ok{}'", record % 8).unwrap();
            }
            if all {
                input.push('>');
                for field in (0..8).rev() {
                    write!(input, "<f{field}>value</f{field}>").unwrap();
                }
                input.push_str("</i>");
            } else {
                input.push_str("/>");
            }
        }
        input.push_str("</r>");
        let invalid = if all {
            format!("{start}<i xsi:type='t:T0'><f0>value</f0></i></r>")
        } else if shape == "enum" {
            format!("{start}<i xsi:type='t:T0' v='missing'/></r>")
        } else {
            format!("{start}<i xsi:type='t:T0' unexpected='value'/></r>")
        };
        let schema =
            Schema::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap()
                .with_max_validation_work(1_000_000_000);
        let document = Document::parse(StringEventReader::from_str(&input)).unwrap();
        let root = document
            .resolve(document.document_element_handle().unwrap())
            .unwrap()
            .as_element()
            .unwrap();
        assert_eq!(root.as_node().child_elements().count(), 2000);
        let invalid = Document::parse(StringEventReader::from_str(&invalid)).unwrap();
        assert!(!schema.validate(&invalid).unwrap().is_valid());
        let fixture = Self { schema, document };
        Self::verify(&fixture.run());
        fixture
    }

    pub(crate) fn run(&self) -> ValidationReport {
        black_box(&self.schema)
            .validate(black_box(&self.document))
            .unwrap()
    }

    pub(crate) fn verify(report: &ValidationReport) {
        assert!(report.is_valid(), "{:?}", report.findings());
        assert_eq!(report.findings(), []);
    }
}
