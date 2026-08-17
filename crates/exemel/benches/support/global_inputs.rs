use bytesbuf::mem::GlobalPool;
use exemel::dom::{Document, Navigator, NodeRef};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Arity, Value};
use exemel::xslt::{
    ExtensionFunction, ExtensionFunctions, Stylesheet, TransformationItem, TransformationOptions,
};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) struct GlobalInputs {
    sheet: Stylesheet,
    source: Document,
    memory: GlobalPool,
    width: usize,
    transforms: usize,
    host: bool,
    counter: AtomicUsize,
    expected: String,
}

impl GlobalInputs {
    pub(crate) fn new(width: usize, detail: &str) -> Self {
        let (kind, reuse) = detail.split_once('-').unwrap();
        assert!(width > 0 || kind == "unused");
        assert!(matches!(
            kind,
            "unused" | "used" | "chain" | "source" | "host" | "hostvars"
        ));
        let transforms = match reuse {
            "single" => 1,
            "many" => 8,
            _ => panic!("unknown global reuse case"),
        };
        let mut xml = String::from(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:h='urn:instruction-global-study'><xsl:output method='text'/>",
        );
        for index in 0..width {
            let select = match kind {
                "chain" if index == 0 => "0".into(),
                "chain" => format!("$g{} + 1", index - 1),
                "source" => "count(/r/i)".into(),
                "host" => "h:tick()".into(),
                "hostvars" => format!("h:tick() + {index}"),
                _ => "'value'".into(),
            };
            write!(xml, "<xsl:variable name='g{index}' select=\"{select}\"/>").unwrap();
        }
        if kind == "unused" {
            xml.push_str("<xsl:template match='/'>ok</xsl:template>");
        } else {
            write!(
                xml,
                "<xsl:template match='/'><xsl:value-of select='$g{}'/></xsl:template>",
                width - 1
            )
            .unwrap();
        }
        xml.push_str("</xsl:stylesheet>");
        let sheet =
            Stylesheet::compile(Document::parse(StringEventReader::from_str(&xml)).unwrap())
                .unwrap()
                .into_result()
                .unwrap();
        Self {
            sheet,
            source: Document::parse(StringEventReader::from_str("<r><i/><i/><i/></r>")).unwrap(),
            memory: GlobalPool::new(),
            width,
            transforms,
            host: matches!(kind, "host" | "hostvars"),
            counter: AtomicUsize::new(0),
            expected: match kind {
                "unused" => "ok".into(),
                "chain" => (width - 1).to_string(),
                "source" => "3".into(),
                "host" => width.to_string(),
                "hostvars" => (2 * width - 1).to_string(),
                _ => "value".into(),
            },
        }
    }

    pub(crate) fn run(&self) {
        for _ in 0..self.transforms {
            self.counter.store(0, Ordering::Relaxed);
            let options = if self.host {
                TransformationOptions::new().with_functions(self)
            } else {
                TransformationOptions::new()
            };
            let mut output = Vec::new();
            for item in self
                .sheet
                .transform_with_options(&self.source, options, &self.memory)
            {
                let TransformationItem::Output(mut bytes) = item.unwrap() else {
                    panic!("unexpected global transformation effect")
                };
                bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            assert_eq!(output, self.expected.as_bytes());
            assert_eq!(
                self.counter.load(Ordering::Relaxed),
                if self.host { self.width } else { 0 }
            );
        }
    }
}

impl ExtensionFunctions for GlobalInputs {
    fn declarations(&self) -> &[ExtensionFunction<'_>] {
        &[ExtensionFunction {
            namespace: "urn:instruction-global-study",
            local: "tick",
            arity: Arity::Exactly(0),
            id: 0,
        }]
    }

    fn call(
        &self,
        id: usize,
        _: &[Value],
        _: NodeRef<'_, dyn Navigator + '_>,
    ) -> exemel::Result<Option<Value>> {
        if id != 0 {
            return Ok(None);
        }
        let value = self.counter.load(Ordering::Relaxed) + 1;
        self.counter.store(value, Ordering::Relaxed);
        Ok(Some(Value::Num(f64::from(u32::try_from(value).unwrap()))))
    }
}
