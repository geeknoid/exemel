use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "interpreter_fixtures.rs"]
pub(super) mod fixtures;

pub(crate) struct InterpreterInputs {
    sheet: Stylesheet,
    source: Document,
    output: Vec<u8>,
    memory: GlobalPool,
}

pub(crate) struct InterpreterResult {
    output: Vec<u8>,
    pub(crate) work: u64,
}

impl InterpreterInputs {
    pub(crate) fn new(records: usize, kind: &str) -> Self {
        let (stylesheet, input, output) = if let Some(width) = kind.strip_prefix("dispatch") {
            let width = width.parse().unwrap();
            let mut stylesheet = String::from(fixtures::TEXT_PREFIX);
            let mut input = String::from("<r>");
            let output = fixtures::append_dispatch(&mut stylesheet, &mut input, width, records);
            stylesheet.push_str("</xsl:stylesheet>");
            input.push_str("</r>");
            (stylesheet, input, output)
        } else if ["count", "present", "nomatch", "attributes"]
            .iter()
            .any(|prefix| kind.starts_with(prefix))
        {
            let family = ["count", "present", "nomatch", "attributes"]
                .into_iter()
                .find(|prefix| kind.starts_with(prefix))
                .unwrap();
            let width: usize = kind[family.len()..].parse().unwrap();
            let mut stylesheet = String::from(fixtures::TEXT_PREFIX);
            stylesheet.push_str("<xsl:for-each select='r/item'>");
            for index in 0..width {
                if family == "attributes" {
                    stylesheet.push_str("<xsl:value-of select='count(@p0:a)'/>");
                } else {
                    fixtures::append_count(&mut stylesheet, index);
                }
            }
            stylesheet.push_str("</xsl:for-each></xsl:template></xsl:stylesheet>");
            let row = match family {
                "count" => "<item/>",
                "present" => "<item xmlns:p='urn:0'><p:child/></item>",
                "nomatch" => "<item><child/></item>",
                "attributes" => "<item xmlns:p='urn:0' p:a='value'/>",
                _ => unreachable!(),
            };
            (
                stylesheet,
                format!("<r>{}</r>", row.repeat(records)),
                if matches!(family, "present" | "attributes") {
                    "1"
                } else {
                    "0"
                }
                .repeat(width * records),
            )
        } else {
            Self::other(records, kind)
        };
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            sheet: Stylesheet::compile(parse(&stylesheet))
                .unwrap()
                .into_result()
                .unwrap(),
            source: parse(&input),
            output: output.into_bytes(),
            memory: GlobalPool::new(),
        }
    }

    fn other(records: usize, kind: &str) -> (String, String, String) {
        let mut output = String::from("<?xml version=\"1.0\"?><out>");
        match kind {
            "modes" => {
                for suffix in ["", "-long"] {
                    for index in 0..records {
                        let name = if index % 2 == 0 { "a" } else { "b" };
                        write!(output, "<{name}{suffix}>{index}</{name}{suffix}>").unwrap();
                    }
                }
                output.push_str("</out>");
                (
                    fixtures::MODE_SHEET.into(),
                    fixtures::mode_xml(records),
                    output,
                )
            }
            "avt" => {
                for index in 0..records {
                    let position = index + 1;
                    write!(output, "<n id=\"{index}\" pos=\"row-{position}\" k=\"v-{position}-{index}\" class=\"c{position} x{index}\">{index}</n>").unwrap();
                }
                output.push_str("</out>");
                (
                    fixtures::AVT_SHEET.into(),
                    fixtures::avt_xml(records),
                    output,
                )
            }
            "nested" => {
                let stylesheet = "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'><xsl:output method='text'/><xsl:template match='/'><xsl:apply-templates select='r/item' mode='render'/></xsl:template><xsl:template match='item' mode='render'><xsl:call-template name='wrap'/></xsl:template><xsl:template name='wrap'><xsl:for-each select='v'><xsl:if test='true()'><xsl:value-of select=\"format-number(number(.),'0')\"/><xsl:text>;</xsl:text></xsl:if></xsl:for-each></xsl:template></xsl:stylesheet>";
                let mut input = String::from("<r>");
                output.clear();
                for index in 0..records {
                    write!(input, "<item><v>{index}</v><v>{}</v></item>", index + 1).unwrap();
                    write!(output, "{index};{};", index + 1).unwrap();
                }
                input.push_str("</r>");
                (stylesheet.into(), input, output)
            }
            "namespace" => {
                let stylesheet = "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:a='urn:mode' xmlns:b='urn:mode'><xsl:output method='text'/><xsl:template match='/'><xsl:apply-templates select='r/item' mode='a:render'/></xsl:template><xsl:template match='item' mode='b:render'><xsl:value-of select='count(namespace::*)'/><xsl:text>;</xsl:text></xsl:template></xsl:stylesheet>";
                (
                    stylesheet.into(),
                    format!("<r xmlns:p='urn:source'>{}</r>", "<item/>".repeat(records)),
                    "2;".repeat(records),
                )
            }
            _ => panic!("unknown interpreter fixture"),
        }
    }

    pub(crate) fn run(&self) -> InterpreterResult {
        let work = AtomicU64::new(0);
        let meter = |units| {
            let total = work.load(Ordering::Relaxed).checked_add(units).unwrap();
            assert!(total <= 1_000_000_000);
            work.store(total, Ordering::Relaxed);
            Ok(())
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        let mut output = Vec::new();
        for item in self
            .sheet
            .transform_with_options(&self.source, options, &self.memory)
        {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
                }
                _ => panic!("unexpected interpreter fixture effect"),
            }
        }
        InterpreterResult {
            output,
            work: work.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn verify(&self, result: &InterpreterResult) {
        assert_eq!(result.output, self.output);
        assert!(result.work > 0);
    }
}
