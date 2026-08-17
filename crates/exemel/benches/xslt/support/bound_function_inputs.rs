use bytesbuf::mem::GlobalPool;
use core::sync::atomic::{AtomicUsize, Ordering};
use core::fmt::Write as _;
use exemel::dom::{Document, Navigator, NodeRef};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Arity, Value};
use exemel::xslt::{
    ExtensionFunction, ExtensionFunctions, Stylesheet, TransformationItem, TransformationOptions,
};
use std::hint::black_box;

pub(super) struct BoundFunctionInputs {
    sheet: Stylesheet,
    source: Document,
    expected: Box<str>,
    memory: GlobalPool,
    host: bool,
    calls: AtomicUsize,
    expected_calls: usize,
}

impl BoundFunctionInputs {
    pub(super) fn new(kind: &str, records: usize) -> Self {
        let host = kind == "host";
        assert!(matches!(kind, "host" | "key" | "format"));
        let mut sheet = String::from(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:bench-scale"><xsl:output method="text"/>"#,
        );
        if kind == "key" {
            sheet.push_str(r#"<xsl:key name="k" match="item" use="@id"/>"#);
        }
        sheet.push_str(r#"<xsl:template match="/"><xsl:for-each select="r/item">"#);
        let mut row = String::with_capacity(64);
        for index in 0..8 {
            let expression = match kind {
                "host" => format!("concat(p:scale({index}), ';')"),
                "key" => String::from("count(key('k', @id))"),
                "format" => String::from("format-number(@x, '#.00')"),
                _ => unreachable!("checked fixture kind"),
            };
            write!(sheet, r#"<xsl:value-of select="{expression}"/>"#).unwrap();
            if !host {
                sheet.push_str("<xsl:text>;</xsl:text>");
            }
            match kind {
                "host" => write!(row, "{};", index * 2).unwrap(),
                "key" => row.push_str("1;"),
                "format" => row.push_str("1.25;"),
                _ => unreachable!("checked fixture kind"),
            }
        }
        sheet.push_str("</xsl:for-each></xsl:template></xsl:stylesheet>");
        let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(&sheet)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        let mut source = String::with_capacity(records * 40 + 7);
        source.push_str("<r>");
        for index in 0..records {
            write!(source, r#"<item id="{index}" x="1.25"/>"#).unwrap();
        }
        source.push_str("</r>");
        Self {
            sheet,
            source: Document::parse(StringEventReader::from_str(&source)).unwrap(),
            expected: row.repeat(records).into_boxed_str(),
            memory: GlobalPool::new(),
            host,
            calls: AtomicUsize::new(0),
            expected_calls: if host { records * 8 } else { 0 },
        }
    }

    pub(super) fn run(self) -> usize {
        let options = if self.host {
            TransformationOptions::new().with_functions(&self)
        } else {
            TransformationOptions::new()
        };
        let mut received = 0;
        for item in black_box(&self.sheet).transform_with_options(
            black_box(&self.source),
            black_box(options),
            black_box(&self.memory),
        ) {
            let TransformationItem::Output(mut chunk) = item.unwrap() else {
                panic!("unexpected transformation effect");
            };
            chunk.consume_all_slices(|bytes| {
                let end = received + bytes.len();
                assert_eq!(bytes, &self.expected.as_bytes()[received..end]);
                received = end;
            });
        }
        assert_eq!(received, self.expected.len());
        assert_eq!(self.calls.load(Ordering::Relaxed), self.expected_calls);
        black_box(received)
    }
}

impl ExtensionFunctions for BoundFunctionInputs {
    fn declarations(&self) -> &[ExtensionFunction<'_>] {
        &[ExtensionFunction {
            namespace: "urn:bench-scale",
            local: "scale",
            arity: Arity::Exactly(1),
            id: 7,
        }]
    }

    fn call(
        &self,
        id: usize,
        args: &[Value],
        _context: NodeRef<'_, dyn Navigator + '_>,
    ) -> exemel::Result<Option<Value>> {
        assert_eq!(id, 7);
        let [Value::Num(value)] = args else {
            panic!("expected one numeric host argument");
        };
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Some(Value::Num(value * 2.0)))
    }
}
