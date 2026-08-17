use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;

#[path = "fallback_fixtures.rs"]
pub(super) mod fixtures;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    Valid,
    Invalid,
    Limit,
}

pub(crate) struct FallbackInputs {
    schema: Schema,
    source: Document,
    expected: Outcome,
    pub(crate) children: usize,
}

impl FallbackInputs {
    pub(crate) fn new(blocks: usize, detail: &str) -> Self {
        let (kind, stride) = detail.rsplit_once('-').unwrap();
        let stride: usize = stride.parse().unwrap();
        assert!((1..=4).contains(&stride));
        let minimum = if kind == "greedy" {
            1
        } else if kind == "min3" {
            3
        } else {
            2
        };
        let maximum = (kind == "bounded").then_some(4);
        let mut input = String::from("<root>");
        let mut children = String::new();
        fixtures::append(&mut children, &mut input, blocks, stride, minimum, maximum);
        input.push_str("</root>");
        if kind == "invalid" {
            assert!(stride >= 2);
            input = input.replacen("<a0>1</a0><a1>1</a1>", "<a1>1</a1><a0>1</a0>", 1);
        }
        let schema = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:element name='root'><xs:complexType><xs:sequence>{children}\
             </xs:sequence></xs:complexType></xs:element></xs:schema>"
        );
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            schema: Schema::compile(parse(&schema))
                .unwrap()
                .into_result()
                .unwrap(),
            source: parse(&input),
            expected: if kind == "invalid" || blocks < minimum {
                Outcome::Invalid
            } else {
                Outcome::Valid
            },
            children: blocks * stride,
        }
    }

    pub(crate) fn run(&self) -> Outcome {
        match self.schema.validate(&self.source) {
            Ok(report) => {
                if report.is_valid() {
                    Outcome::Valid
                } else {
                    Outcome::Invalid
                }
            }
            Err(error) => {
                assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                Outcome::Limit
            }
        }
    }

    pub(crate) fn verify(&self, result: Outcome) {
        assert_eq!(result, self.expected);
    }
}
