use exemel::dom::Document;
use exemel::schematron::{Schematron, ValidationItem, ValidationMessage, ValidationOptions};
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;

pub(crate) struct RuleInputs {
    schema: Schematron,
    document: Document,
    records: usize,
    width: usize,
    patterns: usize,
    kind: String,
    options: ValidationOptions,
}

impl RuleInputs {
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        let split = detail
            .find(|character: char| character.is_ascii_digit())
            .unwrap();
        let (kind, count) = detail.split_at(split);
        let width: usize = count.parse().unwrap();
        assert!(records > 0 && width > 0);
        let patterns = if matches!(kind, "patterns" | "findings") {
            width
        } else {
            1
        };
        let rules = if kind == "patterns" {
            1
        } else if kind == "findings" {
            8
        } else {
            width
        };
        let mut source = String::from("<schema><ns prefix='s' uri='urn:items'/>");
        for pattern in 0..patterns {
            source.push_str("<pattern>");
            for rule in 0..rules {
                let context = match kind {
                    "patterns" => format!("item[@v='{pattern}']"),
                    "bare" | "findings" => "item".into(),
                    "aliases" => "s:item".into(),
                    "duplicate" => "item[@v='0']".into(),
                    "numeric" => format!("item[number(@v)={rule}]"),
                    "comparison" => {
                        format!("item[number(@v)>={rule} and number(@v)&lt;{}]", rule + 1)
                    }
                    "mixed" if rule == 0 => "item[number(@v)=0]".into(),
                    "mixed" if rule + 1 == rules => "item".into(),
                    "literal" | "mixed" => format!("item[@v='{}']", rule % 4),
                    _ => panic!("unknown Schematron rule fixture"),
                };
                write!(source, "<rule context=\"{context}\"><report id='p{pattern}r{rule}' test='true()'>row=<value-of select='@n'/></report></rule>").unwrap();
            }
            source.push_str("</pattern>");
        }
        source.push_str("</schema>");
        let schema =
            Schematron::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap();
        let mut input = String::from("<root xmlns:a='urn:items' xmlns:b='urn:items'>");
        for row in 0..records {
            let bucket = match kind {
                "patterns" | "numeric" | "comparison" => row % width,
                "literal" => row % 4,
                "mixed" => row % 5,
                _ => 0,
            };
            let name = if kind == "aliases" {
                if row % 2 == 0 { "a:item" } else { "b:item" }
            } else {
                "item"
            };
            write!(input, "<{name} v='{bucket}' n='{row}'/>").unwrap();
        }
        input.push_str("</root>");
        let document = Document::parse(StringEventReader::from_str(&input)).unwrap();
        Self {
            schema,
            document,
            records,
            width,
            patterns,
            kind: kind.into(),
            options: ValidationOptions::new().with_max_work(1_000_000_000),
        }
    }

    pub(crate) fn run(&self) -> Vec<ValidationMessage> {
        self.schema
            .validate_with_options(&self.document, self.options.clone())
            .map(|item| {
                let ValidationItem::Message(message) = item.unwrap() else {
                    panic!("unexpected external document request")
                };
                message
            })
            .collect()
    }

    pub(crate) fn verify(&self, messages: &[ValidationMessage]) {
        let copies = if self.kind == "patterns" {
            1
        } else {
            self.patterns
        };
        assert_eq!(messages.len(), self.records * copies);
        for (index, message) in messages.iter().enumerate() {
            let row = index / copies;
            let pattern = if self.kind == "patterns" {
                row % self.width
            } else {
                index % copies
            };
            let rule = match self.kind.as_str() {
                "literal" => row % 4,
                "numeric" | "comparison" => row % self.width,
                "mixed" if row % 5 == 4 => self.width - 1,
                "mixed" => row % 5,
                _ => 0,
            };
            assert_eq!(message.id(), Some(format!("p{pattern}r{rule}").as_str()));
            assert_eq!(message.text(), format!("row={row}"));
            let namespace = if self.kind == "aliases" {
                "urn:items"
            } else {
                ""
            };
            assert_eq!(
                message.location(),
                format!(
                    "/*[local-name()='root'][namespace-uri()=''][1]/*[local-name()='item'][namespace-uri()='{namespace}'][{}]",
                    row + 1
                )
            );
        }
    }
}
