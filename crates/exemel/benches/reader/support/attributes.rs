#[cfg(not(feature = "internal-bench"))]
use crate::reader::bench_corpus::Corpus;
#[cfg(feature = "internal-bench")]
use exemel::bench_reader::Corpus;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::ValidationReport;
use exemel::xsd::{SchemaForStreaming, ValidationErrorCategory};
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) const CASES: [&str; 16] = [
    "p21-attr-builtin",
    "p21-attr-named",
    "p21-attr-inline",
    "p21-attr-namespace",
    "p21-attr-sparse",
    "p21-attr-missing",
    "p21-attr-invalid",
    "p21-attr-unknown",
    "p21-attr-key",
    "p21-attr-tuple",
    "p21-attr-keyref",
    "p21-attr-unique",
    "p21-attr-duplicate",
    "p21-attr-missing-key",
    "p21-attr-unused",
    "p21-attr-control",
];

pub(crate) fn compile(source: &str) -> SchemaForStreaming {
    SchemaForStreaming::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
}

fn named(case: &str) -> bool {
    matches!(
        case,
        "p21-attr-named"
            | "p21-attr-sparse"
            | "p21-attr-key"
            | "p21-attr-tuple"
            | "p21-attr-keyref"
            | "p21-attr-unique"
            | "p21-attr-duplicate"
            | "p21-attr-missing-key"
    )
}

fn attributes(source: &mut String, case: &str, width: usize) {
    if matches!(case, "p21-attr-control" | "p21-attr-unused") {
        return;
    }
    for slot in 0..width {
        let required =
            slot == width - 1 && !matches!(case, "p21-attr-unique" | "p21-attr-missing-key");
        write!(
            source,
            "<xs:attribute name='a{slot}' use='{}'{}",
            if required { "required" } else { "optional" },
            if case == "p21-attr-namespace" {
                " form='qualified'"
            } else {
                ""
            },
        )
        .unwrap();
        if case == "p21-attr-inline" {
            source.push_str("><xs:simpleType><xs:restriction base='xs:int'><xs:minInclusive value='1'/></xs:restriction></xs:simpleType></xs:attribute>");
        } else if named(case) {
            write!(source, " type='T{slot}'/>").unwrap();
        } else {
            source.push_str(" type='xs:int'/>");
        }
    }
}

pub(crate) fn source(case: &str, width: usize) -> String {
    assert!(CASES.contains(&case) && width > 0);
    let mut source = String::from("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'");
    if case == "p21-attr-namespace" {
        source.push_str(" targetNamespace='urn:attrs' elementFormDefault='qualified'");
    }
    source.push('>');
    if named(case) {
        for slot in 0..width {
            write!(source, "<xs:simpleType name='T{slot}'><xs:restriction base='xs:int'><xs:minInclusive value='1'/><xs:maxInclusive value='4096'/></xs:restriction></xs:simpleType>").unwrap();
        }
    }
    if case == "p21-attr-unused" {
        for ty in 0..8 {
            write!(source, "<xs:complexType name='Unused{ty}'>").unwrap();
            attributes(&mut source, "p21-attr-builtin", width);
            source.push_str("</xs:complexType>");
        }
    }
    source.push_str("<xs:element name='r'><xs:complexType><xs:sequence>");
    if case == "p21-attr-keyref" {
        source.push_str(
            "<xs:element name='link' minOccurs='0' maxOccurs='unbounded'><xs:complexType>",
        );
        attributes(&mut source, case, width);
        source.push_str("</xs:complexType></xs:element>");
    }
    source.push_str("<xs:element name='row' minOccurs='0' maxOccurs='unbounded'><xs:complexType>");
    attributes(&mut source, case, width);
    source.push_str("</xs:complexType></xs:element></xs:sequence></xs:complexType>");
    if matches!(
        case,
        "p21-attr-key"
            | "p21-attr-tuple"
            | "p21-attr-keyref"
            | "p21-attr-duplicate"
            | "p21-attr-missing-key"
            | "p21-attr-unique"
    ) {
        let kind = if case == "p21-attr-unique" {
            "unique"
        } else {
            "key"
        };
        write!(source, "<xs:{kind} name='k'><xs:selector xpath='row'/>").unwrap();
        for slot in if case == "p21-attr-tuple" {
            0..width
        } else {
            width - 1..width
        } {
            write!(source, "<xs:field xpath='@a{slot}'/>").unwrap();
        }
        write!(source, "</xs:{kind}>").unwrap();
        if case == "p21-attr-keyref" {
            write!(source, "<xs:keyref name='ref' refer='k'><xs:selector xpath='link'/><xs:field xpath='@a{}'/></xs:keyref>", width - 1).unwrap();
        }
    }
    source.push_str("</xs:element></xs:schema>");
    source
}

fn input(case: &str, width: usize, records: usize) -> String {
    let namespace = case == "p21-attr-namespace";
    let mut input = if namespace {
        String::from("<q:r xmlns:q='urn:attrs' xmlns:p='urn:attrs'>")
    } else {
        String::from("<r>")
    };
    for element in if case == "p21-attr-keyref" {
        &["link", "row"][..]
    } else {
        &["row"][..]
    } {
        for record in 0..records {
            let prefix = if !namespace {
                ""
            } else if record % 2 == 0 {
                "q:"
            } else {
                "p:"
            };
            write!(input, "<{prefix}{element}").unwrap();
            if !matches!(case, "p21-attr-unused" | "p21-attr-control") {
                for slot in (0..width).rev() {
                    if (case == "p21-attr-sparse" && slot != width - 1)
                        || (matches!(case, "p21-attr-missing" | "p21-attr-missing-key")
                            && slot == width - 1)
                        || (case == "p21-attr-unique" && slot == width - 1 && record % 2 == 0)
                    {
                        continue;
                    }
                    let value = if case == "p21-attr-invalid" && slot == 0 {
                        "bad".into()
                    } else {
                        format!(
                            "+{:04}",
                            if case == "p21-attr-duplicate" {
                                1
                            } else {
                                record + 1
                            }
                        )
                    };
                    write!(input, " {prefix}a{slot}='{value}'").unwrap();
                }
                if case == "p21-attr-unknown" {
                    input.push_str(" oops='x'");
                }
            }
            input.push_str("/>");
        }
    }
    input.push_str(if namespace { "</q:r>" } else { "</r>" });
    input
}

pub(crate) struct Fixture {
    pub(crate) schema: SchemaForStreaming,
    events: Corpus<'static>,
    input: String,
    error: Option<(ValidationErrorCategory, String, &'static str)>,
}

impl Fixture {
    pub(crate) fn with_schema(
        schema: SchemaForStreaming,
        case: &str,
        width: usize,
        records: usize,
    ) -> Self {
        let input = input(case, width, records);
        let events = Corpus::parse_owned(&input).unwrap();
        let error = if records == 0 {
            None
        } else {
            match case {
                "p21-attr-missing" => Some((
                    ValidationErrorCategory::Attribute,
                    format!("missing required attribute 'a{}'", width - 1),
                    "/r/row",
                )),
                "p21-attr-invalid" => Some((
                    ValidationErrorCategory::Attribute,
                    "attribute 'a0': \"bad\" is not a valid Int".into(),
                    "/r/row",
                )),
                "p21-attr-unknown" => Some((
                    ValidationErrorCategory::Attribute,
                    "undeclared attribute 'oops'".into(),
                    "/r/row",
                )),
                "p21-attr-missing-key" => Some((
                    ValidationErrorCategory::IdentityConstraint,
                    "key 'k' is missing a field value".into(),
                    "/r",
                )),
                "p21-attr-duplicate" if records > 1 => Some((
                    ValidationErrorCategory::IdentityConstraint,
                    "duplicate value for key 'k': [\"1\"]".into(),
                    "/r",
                )),
                _ => None,
            }
        };
        Self {
            schema,
            events,
            input,
            error,
        }
    }

    fn oracle(&self, report: ValidationReport) {
        assert_eq!(report.is_valid(), self.error.is_none());
        assert_eq!(report.findings().len(), usize::from(self.error.is_some()));
        for finding in report.findings() {
            let (category, message, path) = self.error.as_ref().unwrap();
            assert_eq!(finding.category(), *category);
            assert_eq!(finding.message(), message);
            assert_eq!(finding.path(), Some(*path));
            assert_eq!(finding.position(), None);
        }
        let _ = black_box(report);
    }

    pub(crate) fn check(&self) {
        let mut session = self.schema.validate_events();
        for event in self.events.iter() {
            session.push(black_box(&event)).unwrap();
        }
        self.oracle(session.finish().unwrap());
    }

    pub(crate) fn check_bytes(&self) {
        let mut session = self.schema.byte_validator();
        for chunk in self.input.as_bytes().chunks(31) {
            session.push(chunk).unwrap();
        }
        self.oracle(session.finish().unwrap());
    }
}
