use exemel::dom::ElementRef;
use exemel::dom::{Document, ElementHandle};
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Psvi, Schema, TypeKind, ValidationReport};
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) struct ValidationScopeInputs {
    schema: Schema,
    document: Document,
    handles: Vec<ElementHandle>,
    records: usize,
}

impl ValidationScopeInputs {
    #[expect(
        clippy::too_many_lines,
        reason = "validation fixtures share setup and finalization"
    )]
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        let (source, input, invalid) = match detail {
            "keyref" => {
                let source = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                    <xs:element name='r'><xs:complexType><xs:sequence>\
                    <xs:element name='scope' maxOccurs='unbounded'><xs:complexType><xs:sequence>\
                    <xs:element name='key'><xs:complexType><xs:attribute name='id' type='xs:string' use='required'/></xs:complexType></xs:element>\
                    <xs:element name='ref'><xs:complexType><xs:attribute name='id' type='xs:string' use='required'/></xs:complexType></xs:element>\
                    </xs:sequence></xs:complexType>\
                    <xs:key name='k'><xs:selector xpath='key'/><xs:field xpath='@id'/></xs:key>\
                    <xs:keyref name='refs' refer='k'><xs:selector xpath='ref'/><xs:field xpath='@id'/></xs:keyref>\
                    </xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>";
                (
                    source.to_string(),
                    format!("<r>{}</r>", "<scope><key id='only'/><ref id='only'/></scope>".repeat(records)),
                    "<r><scope><key id='only'/><ref id='other'/></scope><scope><key id='other'/><ref id='other'/></scope></r>".to_string(),
                )
            }
            "union" => {
                let source = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                    <xs:simpleType name='Tag'><xs:restriction base='xs:token'><xs:enumeration value='lo'/><xs:enumeration value='hi'/></xs:restriction></xs:simpleType>\
                    <xs:simpleType name='Choice'><xs:union memberTypes='xs:int Tag'/></xs:simpleType>\
                    <xs:element name='r'><xs:complexType><xs:sequence><xs:element name='i' type='Choice' maxOccurs='unbounded'/>\
                    </xs:sequence></xs:complexType></xs:element></xs:schema>";
                let mut input = String::from("<r>");
                for index in 0..records {
                    write!(input, "<i>{}</i>", ["12", "lo", "34", "hi"][index % 4]).unwrap();
                }
                input.push_str("</r>");
                (
                    source.to_string(),
                    input,
                    "<r><i>unknown</i></r>".to_string(),
                )
            }
            "idrefs" => {
                let source = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                    <xs:element name='r'><xs:complexType><xs:sequence><xs:element name='i' maxOccurs='unbounded'><xs:complexType>\
                    <xs:attribute name='id' type='xs:ID' use='required'/><xs:attribute name='refs' type='xs:IDREFS' use='required'/>\
                    </xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>";
                let mut input = String::from("<r>");
                for index in 0..records {
                    write!(
                        input,
                        "<i id='n{index}' refs='n{} n{}'/>",
                        (index + records - 1) % records,
                        (index + 1) % records
                    )
                    .unwrap();
                }
                input.push_str("</r>");
                (
                    source.to_string(),
                    input,
                    "<r><i id='n0' refs='missing'/></r>".to_string(),
                )
            }
            "xsi" => {
                const NS: &str = "urn:exemel:xsd:prepared-scopes:namespace-0123456789";
                let mut source = format!(
                    "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='{NS}' targetNamespace='{NS}' elementFormDefault='qualified'>\
                    <xs:complexType name='T0'><xs:attribute name='v' type='xs:string' use='required'/></xs:complexType>"
                );
                for depth in 1..=16 {
                    write!(source, "<xs:complexType name='T{depth}'><xs:complexContent><xs:extension base='t:T{}'/></xs:complexContent></xs:complexType>", depth - 1).unwrap();
                }
                source.push_str("<xs:element name='r'><xs:complexType><xs:sequence><xs:element name='i' type='t:T0' maxOccurs='unbounded'/></xs:sequence></xs:complexType></xs:element></xs:schema>");
                let start = format!(
                    "<r xmlns='{NS}' xmlns:t='{NS}' xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'>"
                );
                (
                    source,
                    format!(
                        "{start}{}</r>",
                        "<i v='value' xsi:type='t:T16'/>".repeat(records)
                    ),
                    format!("{start}<i v='value' xsi:type='t:Missing'/></r>"),
                )
            }
            "psvi" => {
                let source = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                    <xs:complexType name='Value'><xs:attribute name='v' type='xs:string' use='required'/></xs:complexType>\
                    <xs:element name='r'><xs:complexType><xs:sequence><xs:element name='i' type='Value' maxOccurs='unbounded'/>\
                    </xs:sequence></xs:complexType></xs:element></xs:schema>";
                (
                    source.to_string(),
                    format!("<r>{}</r>", "<i v='value'/>".repeat(records)),
                    "<r><i/></r>".to_string(),
                )
            }
            _ => panic!("unknown prepared validation scale fixture"),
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
        assert_eq!(root.as_node().child_elements().count(), records);
        let invalid = Document::parse(StringEventReader::from_str(&invalid)).unwrap();
        let control = schema.validate(&invalid).unwrap();
        assert!(!control.is_valid());
        if detail == "xsi" {
            assert!(
                control
                    .findings()
                    .iter()
                    .any(|finding| finding.message().contains("Missing"))
            );
        } else {
            assert_eq!(control.findings().len(), 1);
        }
        let mut handles = if detail == "psvi" {
            Vec::with_capacity(records)
        } else {
            Vec::new()
        };
        if detail == "psvi" {
            handles.extend(root.as_node().child_elements().map(ElementRef::handle));
        }
        let fixture = Self {
            schema,
            document,
            handles,
            records,
        };
        if detail == "psvi" {
            fixture.verify_psvi(&fixture.psvi());
        } else {
            Self::verify(&fixture.run());
        }
        fixture
    }

    pub(crate) fn run(&self) -> ValidationReport {
        black_box(&self.schema)
            .validate(black_box(&self.document))
            .unwrap()
    }

    pub(crate) fn psvi(&self) -> ValidationReport<Psvi> {
        black_box(&self.schema)
            .validate_psvi(black_box(&self.document))
            .unwrap()
    }

    pub(crate) fn verify(report: &ValidationReport) {
        assert!(report.is_valid(), "{:?}", report.findings());
        assert_eq!(report.findings(), []);
    }

    pub(crate) fn verify_psvi(&self, report: &ValidationReport<Psvi>) {
        assert!(report.is_valid(), "{:?}", report.findings());
        assert_eq!(self.handles.len(), self.records);
        let annotations = report.value().unwrap();
        for &handle in &self.handles {
            let info = annotations.element_type(handle).unwrap();
            assert_eq!(info.name.as_deref(), Some("Value"));
            assert_eq!(info.namespace.as_deref(), None);
            assert_eq!(info.kind, TypeKind::Complex);
        }
    }

    pub(crate) fn records(&self) -> usize {
        self.records
    }
}
