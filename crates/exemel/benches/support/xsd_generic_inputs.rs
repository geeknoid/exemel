use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Schema, ValidationWorkspace};
use std::cell::RefCell;
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) struct XsdGenericInputs {
    schema: Schema,
    source: Document,
    workspace: RefCell<ValidationWorkspace>,
}

impl XsdGenericInputs {
    #[expect(
        clippy::too_many_lines,
        reason = "generic content-model families share schema and instance construction"
    )]
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        const NS: &str = "urn:exemel:generic-content-model:namespace-0123456789-shared-prefix";
        let long_ns;
        let ns = if detail == "long-namespace" {
            long_ns = format!("{NS}:{}", "segment-0123456789/".repeat(24));
            long_ns.as_str()
        } else {
            NS
        };
        let mut xsd = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='{ns}' targetNamespace='{ns}' elementFormDefault='qualified'>"
        );
        let mut record = String::new();
        let mut content = String::new();
        if let Some(width) = detail.strip_prefix("choice-") {
            choice_shape(width.parse().unwrap(), &mut content, &mut record);
        } else if detail == "long-namespace" {
            choice_shape(10, &mut content, &mut record);
        } else if let Some(list) = detail.strip_prefix("list") {
            let enumeration = list.ends_with("-enum");
            let width: usize = list.trim_end_matches("-enum").parse().unwrap();
            assert!(matches!(width, 8 | 128));
            xsd.push_str(
                "<xs:simpleType name='Numbers'><xs:list itemType='xs:integer'/></xs:simpleType>",
            );
            write!(xsd, "<xs:simpleType name='Checked'><xs:restriction base='t:Numbers'><xs:length value='{width}'/>").unwrap();
            let mut tokens = String::new();
            let mut lexical = String::from(" \t ");
            for index in 0..width {
                if index != 0 {
                    tokens.push(' ');
                }
                write!(tokens, "{index}").unwrap();
                write!(lexical, "+{index:03} \t ").unwrap();
            }
            if enumeration {
                write!(xsd, "<xs:enumeration value='{tokens}'/>").unwrap();
            }
            xsd.push_str("</xs:restriction></xs:simpleType>");
            content.push_str("<xs:attribute name='v' type='t:Checked' use='required'/>");
            write!(record, "<i v='{lexical}'/>").unwrap();
        } else {
            match detail {
                "choice" | "ref-choice" => {
                    let mut choice = String::from("<xs:choice>");
                    for index in 0..10 {
                        if detail == "ref-choice" {
                            write!(xsd, "<xs:element name='c{index}' type='xs:string'/>").unwrap();
                            write!(choice, "<xs:element ref='t:c{index}'/>").unwrap();
                        } else {
                            write!(choice, "<xs:element name='c{index}' type='xs:string'/>")
                                .unwrap();
                        }
                    }
                    choice.push_str("</xs:choice>");
                    if detail == "ref-choice" {
                        write!(xsd, "<xs:group name='Content'>{choice}</xs:group>").unwrap();
                        content
                            .push_str("<xs:group ref='t:Content' minOccurs='10' maxOccurs='10'/>");
                    } else {
                        content = choice.replacen(
                            "<xs:choice>",
                            "<xs:choice minOccurs='10' maxOccurs='10'>",
                            1,
                        );
                    }
                    record.push_str("<i>");
                    for index in 0..10 {
                        write!(record, "<c{index}>value</c{index}>").unwrap();
                    }
                    record.push_str("</i>");
                }
                "all" | "all-nested" => {
                    content.push_str("<xs:all>");
                    for index in 0..10 {
                        if detail == "all-nested" && index == 9 {
                            content.push_str("<xs:element name='n'><xs:complexType><xs:all>");
                            for nested in 0..10 {
                                write!(content, "<xs:element name='d{nested}' type='xs:string'/>")
                                    .unwrap();
                            }
                            content.push_str("</xs:all></xs:complexType></xs:element>");
                        } else {
                            write!(content, "<xs:element name='c{index}' type='xs:string'/>")
                                .unwrap();
                        }
                    }
                    content.push_str("</xs:all>");
                    record.push_str("<i>");
                    for index in (0..10).rev() {
                        if detail == "all-nested" && index == 9 {
                            record.push_str("<n>");
                            for nested in (0..10).rev() {
                                write!(record, "<d{nested}>value</d{nested}>").unwrap();
                            }
                            record.push_str("</n>");
                        } else {
                            write!(record, "<c{index}>value</c{index}>").unwrap();
                        }
                    }
                    record.push_str("</i>");
                }
                "substitution" => {
                    xsd.push_str("<xs:element name='H0' type='xs:string' abstract='true'/>");
                    for depth in 1..5 {
                        write!(xsd, "<xs:element name='H{depth}' type='xs:string' abstract='true' substitutionGroup='t:H{}'/>", depth - 1).unwrap();
                    }
                    for index in 0..10 {
                        write!(xsd, "<xs:element name='L{index}' type='xs:string' substitutionGroup='t:H4'/>").unwrap();
                    }
                    content.push_str("<xs:sequence><xs:element ref='t:H0' minOccurs='10' maxOccurs='10'/></xs:sequence>");
                    record.push_str("<i>");
                    for index in 0..10 {
                        write!(record, "<L{index}>value</L{index}>").unwrap();
                    }
                    record.push_str("</i>");
                }
                "ref-sequence" => {
                    content.push_str("<xs:sequence>");
                    record.push_str("<i>");
                    for index in 0..10 {
                        write!(xsd, "<xs:element name='g{index}' type='xs:string'/>").unwrap();
                        write!(content, "<xs:element ref='t:g{index}'/>").unwrap();
                        write!(record, "<g{index}>value</g{index}>").unwrap();
                    }
                    content.push_str("</xs:sequence>");
                    record.push_str("</i>");
                }
                "sequence-in-choice" => {
                    content.push_str("<xs:choice minOccurs='5' maxOccurs='5'>");
                    record.push_str("<i>");
                    for index in 0..5 {
                        write!(content, "<xs:sequence><xs:element name='a{index}' type='xs:string'/><xs:element name='b{index}' type='xs:string'/></xs:sequence>").unwrap();
                        write!(
                            record,
                            "<a{index}>value</a{index}><b{index}>value</b{index}>"
                        )
                        .unwrap();
                    }
                    content.push_str("</xs:choice>");
                    record.push_str("</i>");
                }
                "substitution-derived" => {
                    xsd.push_str("<xs:complexType name='Base'><xs:simpleContent><xs:extension base='xs:string'><xs:attribute name='a' type='xs:string'/></xs:extension></xs:simpleContent></xs:complexType>");
                    xsd.push_str("<xs:complexType name='Extended'><xs:simpleContent><xs:extension base='t:Base'><xs:attribute name='b' type='xs:string'/></xs:extension></xs:simpleContent></xs:complexType>");
                    xsd.push_str("<xs:complexType name='Restricted'><xs:simpleContent><xs:restriction base='t:Base'><xs:maxLength value='16'/></xs:restriction></xs:simpleContent></xs:complexType>");
                    xsd.push_str("<xs:complexType name='Extended2'><xs:simpleContent><xs:extension base='t:Extended'><xs:attribute name='c' type='xs:string'/></xs:extension></xs:simpleContent></xs:complexType>");
                    xsd.push_str("<xs:complexType name='Restricted2'><xs:simpleContent><xs:restriction base='t:Restricted'><xs:maxLength value='8'/></xs:restriction></xs:simpleContent></xs:complexType>");
                    xsd.push_str("<xs:element name='H' type='t:Base'/>");
                    for (member, ty) in [
                        ("E", "Extended"),
                        ("E2", "Extended2"),
                        ("R", "Restricted"),
                        ("R2", "Restricted2"),
                    ] {
                        write!(
                            xsd,
                            "<xs:element name='{member}' type='t:{ty}' substitutionGroup='t:H'/>"
                        )
                        .unwrap();
                    }
                    content.push_str("<xs:sequence><xs:element ref='t:H' minOccurs='10' maxOccurs='10'/></xs:sequence>");
                    record.push_str("<i>");
                    for index in 0..10 {
                        record.push_str(match index % 4 {
                            0 => "<E b='x'>value</E>",
                            1 => "<E2 b='x' c='y'>value</E2>",
                            2 => "<R>value</R>",
                            _ => "<R2>value</R2>",
                        });
                    }
                    record.push_str("</i>");
                }
                "simple" => {
                    content.push_str("<xs:simpleContent><xs:extension base='xs:string'><xs:attribute name='v' type='xs:integer'/></xs:extension></xs:simpleContent>");
                    record.push_str("<i v='1'>CODE001</i>");
                }
                _ => panic!("unknown generic XSD shape"),
            }
        }
        write!(xsd, "<xs:element name='r'><xs:complexType><xs:sequence><xs:element name='i' minOccurs='0' maxOccurs='unbounded'><xs:complexType>{content}</xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>").unwrap();
        let mut xml = format!("<r xmlns='{ns}'>");
        for _ in 0..records {
            xml.push_str(&record);
        }
        xml.push_str("</r>");
        Self {
            schema: Schema::compile(Document::parse(StringEventReader::from_str(&xsd)).unwrap())
                .unwrap()
                .into_result()
                .unwrap(),
            source: Document::parse(StringEventReader::from_str(&xml)).unwrap(),
            workspace: RefCell::default(),
        }
    }

    pub(crate) fn run(&self) {
        let report = self
            .schema
            .validate_with_workspace(&self.source, &mut self.workspace.borrow_mut())
            .unwrap();
        assert!(report.is_valid(), "{:?}", report.findings());
        assert_eq!(report.findings().len(), 0);
        drop(black_box(report));
    }
}

/// A choice of `width` local elements repeated ten times, with the ten children of each record
/// spread evenly over the branches.
fn choice_shape(width: usize, content: &mut String, record: &mut String) {
    write!(content, "<xs:choice minOccurs='10' maxOccurs='10'>").unwrap();
    for index in 0..width {
        write!(content, "<xs:element name='c{index}' type='xs:string'/>").unwrap();
    }
    content.push_str("</xs:choice>");
    record.push_str("<i>");
    for child in 0..10 {
        let index = child * width / 10;
        write!(record, "<c{index}>value</c{index}>").unwrap();
    }
    record.push_str("</i>");
}
