#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Schema, TypeKind, ValidationErrorCategory};
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) const CASES: [&str; 20] = [
    "p22-link-builtin",
    "p22-link-simple",
    "p22-link-complex",
    "p22-link-list",
    "p22-link-union",
    "p22-link-attributes",
    "p22-link-namespace",
    "p22-link-recursive",
    "p22-link-alternative",
    "p22-link-dynamic",
    "p22-link-synthetic",
    "p22-link-any",
    "p22-link-inline",
    "p22-link-unused",
    "p22-link-invalid",
    "p22-link-id",
    "p22-link-psvi",
    "p22-link-all",
    "p22-link-root",
    "p22-link-control",
];

pub(crate) fn parse(source: &str) -> Document {
    Document::parse(StringEventReader::from_str(source)).unwrap()
}

pub(crate) fn compile(source: &str) -> Schema {
    Schema::compile(parse(source))
        .unwrap()
        .into_result()
        .unwrap()
}

fn named(case: &str) -> bool {
    matches!(
        case,
        "p22-link-simple"
            | "p22-link-complex"
            | "p22-link-list"
            | "p22-link-union"
            | "p22-link-attributes"
            | "p22-link-namespace"
            | "p22-link-recursive"
            | "p22-link-alternative"
            | "p22-link-unused"
            | "p22-link-invalid"
            | "p22-link-id"
            | "p22-link-psvi"
            | "p22-link-root"
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "one generator covers the benchmark reference-link variants"
)]
pub(crate) fn source(case: &str, width: usize) -> String {
    assert!(CASES.contains(&case) && width > 0);
    let mut source =
        String::from("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='urn:links'");
    if matches!(case, "p22-link-namespace" | "p22-link-dynamic") {
        source.push_str(" targetNamespace='urn:links' elementFormDefault='qualified'");
    }
    source.push('>');
    if case == "p22-link-dynamic" {
        source.push_str("<xs:simpleType name='int'><xs:restriction base='xs:int'><xs:maxInclusive value='4'/></xs:restriction></xs:simpleType>");
    }
    if named(case) {
        for slot in 0..width {
            if case == "p22-link-complex" {
                write!(source, "<xs:complexType name='T{slot}'><xs:simpleContent><xs:extension base='xs:int'/></xs:simpleContent></xs:complexType>").unwrap();
            } else if case == "p22-link-recursive" {
                write!(source, "<xs:complexType name='T{slot}'><xs:sequence><xs:element name='next' type='T{slot}' minOccurs='0'/></xs:sequence><xs:attribute name='v' type='xs:int'/></xs:complexType>").unwrap();
            } else {
                write!(source, "<xs:simpleType name='T{slot}'>").unwrap();
                match case {
                    "p22-link-list" => source.push_str("<xs:list itemType='xs:int'/>"),
                    "p22-link-union" => source.push_str("<xs:union memberTypes='xs:int xs:date'/>"),
                    "p22-link-id" => source.push_str("<xs:restriction base='xs:ID'/>"),
                    _ => source.push_str("<xs:restriction base='xs:int'/>"),
                }
                source.push_str("</xs:simpleType>");
            }
        }
    }
    if case == "p22-link-unused" {
        for unused in 0..8 {
            write!(source, "<xs:complexType name='Unused{unused}'>").unwrap();
            for slot in 0..width {
                write!(source, "<xs:attribute name='a{slot}' type='T{slot}'/>").unwrap();
            }
            source.push_str("</xs:complexType>");
        }
    }
    if case == "p22-link-root" {
        for slot in 0..width {
            write!(source, "<xs:element name='n{slot}' type='T{slot}'/>").unwrap();
        }
        source.push_str("</xs:schema>");
        return source;
    }
    source.push_str("<xs:element name='r'><xs:complexType><xs:sequence><xs:element name='row' minOccurs='0' maxOccurs='unbounded'><xs:complexType>");
    if case == "p22-link-attributes" {
        for slot in 0..width {
            write!(
                source,
                "<xs:attribute name='a{slot}' type='T{slot}' use='required'/>"
            )
            .unwrap();
        }
    } else if case == "p22-link-synthetic" {
        source.push_str("<xs:sequence><xs:any processContents='strict' minOccurs='0' maxOccurs='unbounded'/></xs:sequence>");
    } else if !matches!(case, "p22-link-unused" | "p22-link-control") {
        let group = if case == "p22-link-all" {
            "all"
        } else {
            "sequence"
        };
        write!(source, "<xs:{group}>").unwrap();
        for slot in 0..width {
            write!(source, "<xs:element name='n{slot}'").unwrap();
            match case {
                "p22-link-alternative" => {
                    write!(
                        source,
                        " type='xs:int'><xs:alternative test='true()' type='T{slot}'/></xs:element>"
                    )
                    .unwrap();
                }
                "p22-link-inline" => source.push_str(
                    "><xs:simpleType><xs:restriction base='xs:int'/></xs:simpleType></xs:element>",
                ),
                "p22-link-any" => {
                    if slot % 2 == 0 {
                        source.push_str("/>");
                    } else {
                        source.push_str(" type='xs:anyType'/>");
                    }
                }
                _ if named(case) => {
                    write!(
                        source,
                        " type='{}T{slot}'/>",
                        if case == "p22-link-namespace" {
                            "t:"
                        } else {
                            ""
                        }
                    )
                    .unwrap();
                }
                _ => source.push_str(" type='xs:int'/>"),
            }
        }
        write!(source, "</xs:{group}>").unwrap();
    }
    source.push_str(
        "</xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>",
    );
    source
}

pub(crate) fn inputs(case: &str, width: usize, records: usize) -> Vec<Document> {
    if case == "p22-link-root" {
        return (0..records)
            .flat_map(|_| (0..width).map(|slot| parse(&format!("<n{slot}>1</n{slot}>"))))
            .collect();
    }
    let qualified = matches!(case, "p22-link-namespace" | "p22-link-dynamic");
    let prefix = if qualified { "q:" } else { "" };
    let mut input = format!(
        "<{prefix}r xmlns:q='urn:links' xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xmlns:xs='http://www.w3.org/2001/XMLSchema'>"
    );
    for record in 0..records {
        write!(input, "<{prefix}row").unwrap();
        if case == "p22-link-attributes" {
            for slot in 0..width {
                write!(input, " a{slot}='1'").unwrap();
            }
        }
        input.push('>');
        if !matches!(
            case,
            "p22-link-attributes" | "p22-link-unused" | "p22-link-control"
        ) {
            for slot in 0..width {
                write!(input, "<{prefix}n{slot}").unwrap();
                match case {
                    "p22-link-recursive" => {
                        input.push_str(" v='1'><next v='2'><next v='3'/></next>");
                    }
                    "p22-link-dynamic" | "p22-link-synthetic" => {
                        write!(
                            input,
                            " xmlns:p='{}' xsi:type='p:int'>1",
                            if case == "p22-link-synthetic" || record % 2 == 0 {
                                "http://www.w3.org/2001/XMLSchema"
                            } else {
                                "urn:links"
                            }
                        )
                        .unwrap();
                    }
                    "p22-link-list" => input.push_str(">1 2 3 4"),
                    "p22-link-union" if record % 2 != 0 => input.push_str(">2026-01-02"),
                    "p22-link-invalid" => input.push_str(">bad"),
                    "p22-link-id" => {
                        write!(input, ">id{record}_{slot}").unwrap();
                    }
                    _ => input.push_str(">1"),
                }
                write!(input, "</{prefix}n{slot}>").unwrap();
            }
        }
        write!(input, "</{prefix}row>").unwrap();
    }
    write!(input, "</{prefix}r>").unwrap();
    vec![parse(&input)]
}

pub(crate) struct Fixture {
    pub(crate) schema: Schema,
    pub(crate) inputs: Vec<Document>,
    pub(crate) case: String,
    pub(crate) width: usize,
    pub(crate) records: usize,
}

impl Fixture {
    pub(crate) fn new(case: &str, width: usize, records: usize) -> Self {
        Self {
            schema: compile(&source(case, width)),
            inputs: inputs(case, width, records),
            case: case.into(),
            width,
            records,
        }
    }

    pub(crate) fn check(&self) {
        for input in &self.inputs {
            let report = self.schema.validate(black_box(input)).unwrap();
            let count = if self.case == "p22-link-invalid" {
                self.width * self.records
            } else {
                0
            };
            assert_eq!(report.is_valid(), count == 0);
            assert_eq!(report.findings().len(), count);
            for (index, finding) in report.findings().iter().enumerate() {
                assert_eq!(finding.message(), "\"bad\" is not a valid Int");
                assert_eq!(finding.category(), ValidationErrorCategory::Value);
                assert_eq!(
                    finding.path(),
                    Some(format!("/r/row/n{}", index % self.width).as_str())
                );
                assert_eq!(finding.position(), None);
            }
            let _ = black_box(report);
        }
    }

    pub(crate) fn check_psvi(&self) {
        if self.case == "p22-link-invalid" && self.records != 0 {
            self.check();
            return;
        }
        for input in &self.inputs {
            let report = self.schema.validate_psvi(black_box(input)).unwrap();
            assert!(report.is_valid());
            let psvi = report.value().unwrap();
            let mut record = 0;
            for node in input.root().as_node().descendants() {
                let Some(element) = node.as_element() else {
                    continue;
                };
                let local = node.local_name().unwrap();
                if local == "row" {
                    record += 1;
                }
                let info = psvi.element_type(element.handle()).unwrap();
                if let Some(slot) = local.strip_prefix('n')
                    && let Ok(slot) = slot.parse::<usize>()
                {
                    let name = if matches!(self.case.as_str(), "p22-link-any" | "p22-link-inline") {
                        (self.case == "p22-link-any").then(|| "anyType".to_string())
                    } else if named(&self.case) {
                        Some(format!("T{slot}"))
                    } else {
                        Some("int".to_string())
                    };
                    assert_eq!(info.name, name);
                    assert_eq!(
                        info.kind,
                        if matches!(
                            self.case.as_str(),
                            "p22-link-complex" | "p22-link-recursive" | "p22-link-any"
                        ) {
                            TypeKind::Complex
                        } else {
                            TypeKind::Simple
                        }
                    );
                    assert_eq!(
                        info.namespace.as_deref(),
                        if self.case == "p22-link-namespace"
                            || (self.case == "p22-link-dynamic" && record % 2 == 0)
                        {
                            Some("urn:links")
                        } else if named(&self.case) || self.case == "p22-link-inline" {
                            None
                        } else {
                            Some("http://www.w3.org/2001/XMLSchema")
                        }
                    );
                }
                for attribute in element.attributes() {
                    if self.case == "p22-link-attributes" {
                        let attr = psvi.attribute_type(attribute.handle()).unwrap();
                        assert_eq!(
                            attr.name,
                            Some(format!(
                                "T{}",
                                attribute.local_name().strip_prefix('a').unwrap()
                            ))
                        );
                        assert_eq!(attr.namespace, None);
                        assert_eq!(attr.kind, TypeKind::Simple);
                    }
                }
            }
            let _ = black_box(report);
        }
    }

    pub(crate) fn evaluate(&self) {
        if self.case == "p22-link-psvi" {
            self.check_psvi();
        } else {
            self.check();
        }
    }
}
