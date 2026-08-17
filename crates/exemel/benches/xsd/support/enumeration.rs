use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Schema, ValidationErrorCategory};
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) const CASES: [&str; 16] = [
    "p20-list-short",
    "p20-list-long",
    "p20-list-union",
    "p20-list-late",
    "p20-list-miss",
    "p20-union-two",
    "p20-union-eight",
    "p20-union-list",
    "p20-union-late",
    "p20-union-miss",
    "p20-qname-list",
    "p20-qname-union",
    "p20-asserted",
    "p20-unused",
    "p20-mixed",
    "p20-control",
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

pub(crate) struct Fixture {
    pub(crate) schema: Schema,
    pub(crate) input: Document,
    pub(crate) records: usize,
    pub(crate) error: Option<String>,
}

impl Fixture {
    #[expect(clippy::too_many_lines, reason = "shared benchmark fixture cases")]
    pub(crate) fn source(case: &str, width: usize) -> (String, String, Option<String>) {
        assert!(CASES.contains(&case) && width > 0);
        let is_union = case.starts_with("p20-union-");
        let is_name = case.starts_with("p20-qname-");
        let length = if matches!(case, "p20-list-short" | "p20-list-late" | "p20-list-miss") {
            1
        } else {
            8
        };
        let list = |value: usize, input: bool| -> String {
            (0..length)
                .map(|offset| {
                    if case == "p20-list-union" && value + offset == 1 {
                        if input { "true".into() } else { "1".into() }
                    } else if input {
                        format!("+{:04}", value + offset)
                    } else {
                        (value + offset).to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(if input { "\t " } else { " " })
        };
        let picked = if case.ends_with("-miss") {
            width + 1
        } else if case.ends_with("-late") || case == "p20-union-eight" {
            width
        } else {
            1
        };
        let union_number = |index: usize| {
            if case == "p20-union-eight" {
                (index - 1) % 8 * 1000 + index
            } else {
                index
            }
        };
        let mut source = String::from(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:p='urn:schema'>",
        );
        if case == "p20-asserted" {
            source.push_str("<xs:simpleType name='Asserted'><xs:restriction base='xs:integer'><xs:assertion test=\"$value = '01'\"/></xs:restriction></xs:simpleType>");
        }
        if case == "p20-union-eight" {
            for member in 0..8 {
                write!(source, "<xs:simpleType name='M{member}'><xs:restriction base='xs:integer'><xs:minInclusive value='{}'/><xs:maxInclusive value='{}'/></xs:restriction></xs:simpleType>", member * 1000, member * 1000 + 999).unwrap();
            }
        }
        source.push_str("<xs:simpleType name='Item'>");
        match case {
            "p20-list-union" => source.push_str("<xs:union memberTypes='xs:boolean xs:integer'/>"),
            "p20-qname-list" | "p20-qname-union" => {
                source.push_str("<xs:restriction base='xs:QName'/>");
            }
            _ => source.push_str("<xs:restriction base='xs:integer'/>"),
        }
        source.push_str("</xs:simpleType><xs:simpleType name='Base'>");
        match case {
            "p20-union-eight" => {
                source.push_str("<xs:union memberTypes='M0 M1 M2 M3 M4 M5 M6 M7'/>");
            }
            "p20-union-list" => source.push_str("<xs:union><xs:simpleType><xs:list itemType='xs:integer'/></xs:simpleType><xs:simpleType><xs:restriction base='xs:integer'/></xs:simpleType></xs:union>"),
            "p20-qname-union" => source.push_str("<xs:union memberTypes='Item xs:integer'/>"),
            "p20-asserted" => source.push_str("<xs:union memberTypes='Asserted xs:token'/>"),
            _ if is_union => source.push_str("<xs:union memberTypes='xs:integer xs:boolean'/>"),
            _ => source.push_str("<xs:list itemType='Item'/>"),
        }
        source.push_str("</xs:simpleType>");
        for definition in 0..if case == "p20-unused" { 8 } else { 1 } {
            write!(
                source,
                "<xs:simpleType name='Choice{definition}'><xs:restriction base='Base'>"
            )
            .unwrap();
            for value in 1..=width {
                let literal = if is_name {
                    format!("p:a{value}")
                } else if case == "p20-asserted" || (is_union && case != "p20-union-list") {
                    union_number(value).to_string()
                } else {
                    list(value, false)
                };
                write!(source, "<xs:enumeration value='{literal}'/>").unwrap();
            }
            source.push_str("</xs:restriction></xs:simpleType>");
        }
        if case == "p20-mixed" {
            source.push_str("<xs:simpleType name='Names'><xs:list itemType='xs:QName'/></xs:simpleType><xs:simpleType name='Fallback'><xs:restriction base='Names'><xs:enumeration value='p:a'/></xs:restriction></xs:simpleType>");
        }
        write!(source, "<xs:element name='r'><xs:complexType><xs:sequence><xs:element name='n' type='{}' minOccurs='0' maxOccurs='unbounded'/>", if matches!(case, "p20-unused" | "p20-control") { "xs:string" } else { "Choice0" }).unwrap();
        if case == "p20-mixed" {
            source.push_str(
                "<xs:element name='f' type='Fallback' minOccurs='0' maxOccurs='unbounded'/>",
            );
        }
        source.push_str("</xs:sequence></xs:complexType></xs:element></xs:schema>");
        if case == "p20-control" {
            let start = source.find("<xs:simpleType name='Choice0'>").unwrap();
            let end = source[start..]
                .find("</xs:restriction></xs:simpleType>")
                .unwrap()
                + start
                + "</xs:restriction></xs:simpleType>".len();
            source.replace_range(start..end, "");
        }
        let value = if is_name {
            "q:a1".into()
        } else if case == "p20-asserted" {
            "01".into()
        } else if is_union && case != "p20-union-list" {
            format!("+{:05}", union_number(picked))
        } else {
            list(picked, case != "p20-union-list")
        };
        let error = (case.ends_with("-miss") || case == "p20-asserted").then(|| {
            let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
            format!("{normalized:?} is not one of the enumerated values")
        });
        (source, value, error)
    }

    pub(crate) fn input(case: &str, value: &str, records: usize) -> Document {
        let mut input = String::from("<r>");
        for record in 0..records {
            write!(
                input,
                "<n xmlns:p='urn:{}' xmlns:q='urn:{}'>{value}</n>",
                record % 2,
                record % 2
            )
            .unwrap();
        }
        if case == "p20-mixed" {
            for record in 0..records {
                write!(
                    input,
                    "<f xmlns:p='urn:{}' xmlns:q='urn:{}'>q:a</f>",
                    record % 2,
                    record % 2
                )
                .unwrap();
            }
        }
        input.push_str("</r>");
        parse(&input)
    }

    pub(crate) fn check(&self) {
        let report = self.schema.validate(black_box(&self.input)).unwrap();
        let count = if self.error.is_some() {
            self.records
        } else {
            0
        };
        assert_eq!(report.is_valid(), count == 0);
        assert_eq!(report.findings().len(), count);
        for finding in report.findings() {
            assert_eq!(finding.message(), self.error.as_deref().unwrap());
            assert_eq!(finding.category(), ValidationErrorCategory::Value);
            assert_eq!(finding.path(), Some("/r/n"));
            assert_eq!(finding.position(), None);
        }
        let _ = black_box(report);
    }
}
