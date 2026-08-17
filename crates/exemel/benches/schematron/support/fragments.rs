use exemel::dom::Document;
use exemel::schematron::{Schematron, ValidationItem};
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) fn parse(source: &str) -> Document {
    Document::parse(StringEventReader::from_str(source)).unwrap()
}

pub(crate) fn compile(source: &str) -> Schematron {
    Schematron::compile(parse(source))
        .unwrap()
        .into_result()
        .unwrap()
}

pub(crate) struct Fixture {
    pub(crate) schema: Schematron,
    pub(crate) input: Document,
    pub(crate) expected: String,
    pub(crate) records: usize,
}

impl Fixture {
    pub(crate) fn source(case: &str, width: usize) -> (String, String) {
        let fragments = match case {
            "p18-control" => 0,
            "p18-many" | "p18-unused" => 8,
            _ => 1,
        };
        let mut source = String::from("<schema><ns prefix='p' uri='urn:payload'/>");
        for fragment in 0..fragments {
            write!(source, "<let name='f{fragment}'><data>").unwrap();
            match case {
                "p18-nested" => {
                    for i in 0..width {
                        write!(source, "<p:entry xmlns:p='urn:payload' code='{i}'><plain xmlns=''>t{i}<![CDATA[tail]]><!--c--><?pi data?></plain></p:entry>").unwrap();
                    }
                }
                "p18-wide" => {
                    source.push_str("<entry");
                    for i in 0..width {
                        write!(source, " xmlns:q{i}='urn:{i}' q{i}:a{i}='{i}'").unwrap();
                    }
                    source.push_str("><n>value</n></entry>");
                }
                "p18-deep" => {
                    source.push_str(&"<n>".repeat(width));
                    source.push_str("payload");
                    source.push_str(&"</n>".repeat(width));
                }
                _ => {
                    for i in 0..width {
                        write!(source, "<n code='{i}'>v{fragment}</n>").unwrap();
                    }
                }
            }
            source.push_str("</data></let>");
        }
        source.push_str("<pattern><rule context='item'><report test='true()'>");
        let expected = match case {
            "p18-control" | "p18-unused" => {
                source.push_str("ok");
                "ok".to_string()
            }
            "p18-nested" => {
                source.push_str("<value-of select=\"concat(count($f0/data/p:entry), ':', count($f0/data/p:entry/plain/comment()), ':', count($f0/data/p:entry/plain/processing-instruction('pi')), ':', sum($f0/data/p:entry/@code), ':', string($f0/data/p:entry[1]/plain))\"/>");
                format!(
                    "{width}:{width}:{width}:{}:{}",
                    width * width.saturating_sub(1) / 2,
                    if width == 0 { "" } else { "t0tail" }
                )
            }
            "p18-wide" => {
                source.push_str("<value-of select=\"concat(count($f0/data/entry/@*), ':', sum($f0/data/entry/@*), ':', namespace-uri($f0/data/entry/@*[1]), ':', $f0/data/entry/n)\"/>");
                format!(
                    "{width}:{}:{}:value",
                    width * width.saturating_sub(1) / 2,
                    if width == 0 { "" } else { "urn:0" }
                )
            }
            "p18-deep" => {
                source.push_str("<value-of select=\"concat(count($f0/data//n), ':', $f0/data)\"/>");
                format!("{width}:payload")
            }
            "p18-flat" | "p18-many" => {
                let mut expected = String::new();
                for fragment in 0..fragments {
                    write!(source, "<value-of select=\"concat(count($f{fragment}/data/n), ':', string($f{fragment}/data/n[1]), ';')\"/>").unwrap();
                    write!(
                        expected,
                        "{width}:{};",
                        if width == 0 {
                            String::new()
                        } else {
                            format!("v{fragment}")
                        }
                    )
                    .unwrap();
                }
                expected
            }
            _ => panic!("unknown fragment fixture: {case}"),
        };
        source.push_str("</report></rule></pattern></schema>");
        (source, expected)
    }

    pub(crate) fn input(records: usize) -> Document {
        parse(&format!("<r>{}</r>", "<item/>".repeat(records)))
    }

    pub(crate) fn check(&self) {
        let mut count = 0;
        let mut validation = self.schema.validate(black_box(&self.input));
        for item in validation.by_ref() {
            let ValidationItem::Message(message) = item.unwrap() else {
                panic!("unexpected document request");
            };
            assert_eq!(message.text(), self.expected);
            assert_eq!(message.id(), None);
            assert_eq!(message.diagnostics().len(), 0);
            assert_eq!(message.properties().len(), 0);
            count += 1;
            black_box(message);
        }
        assert_eq!(count, self.records);
        assert!(validation.next().is_none());
    }
}
