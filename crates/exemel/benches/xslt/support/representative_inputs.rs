use bytesbuf::mem::GlobalPool;
use exemel::dom::{Document, Navigator, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::str;
use std::sync::atomic::{AtomicU64, Ordering};

const REPORT_NS: &str = "urn:exemel:report";
const DATA_NS: &str = "urn:exemel:data";

pub(crate) struct RepresentativeInputs {
    sheet: Stylesheet,
    source: Document,
    readonly: Option<ReadOnlyDocument>,
    memory: GlobalPool,
    records: usize,
    pub(crate) source_bytes: usize,
    pub(crate) stylesheet_lines: usize,
}

impl RepresentativeInputs {
    pub(crate) fn stylesheet() -> String {
        let mut stylesheet = format!(
            "<xsl:stylesheet version='1.0'\n\
             xmlns:xsl='http://www.w3.org/1999/XSL/Transform'\n\
             xmlns:r='{REPORT_NS}' xmlns:d='{DATA_NS}' exclude-result-prefixes='d'>\n\
             <xsl:output method='xml' omit-xml-declaration='yes'/>\n\
             <xsl:key name='products' match='lookup/product' use='@id'/>\n\
             <xsl:template match='/'>\n\
               <r:report><xsl:apply-templates select='source/items/item' mode='render'>\n\
                 <xsl:sort select='@id' data-type='number' order='descending'/>\n\
                 <xsl:with-param name='currency' select=\"'USD'\"/>\n\
               </xsl:apply-templates></r:report>\n\
             </xsl:template>\n\
             <xsl:template match='item' mode='render'>\n\
               <xsl:param name='currency'/>\n\
               <xsl:choose>\n"
        );
        for kind in 0..16 {
            writeln!(
                stylesheet,
                "    <xsl:when test=\"@kind='{kind}'\"><xsl:call-template name='map{kind}'>\n\
                       <xsl:with-param name='currency' select='$currency'/>\n\
                       <xsl:with-param name='label' select=\"key('products', @product)/@label\"/>\n\
                       <xsl:with-param name='price' select='number(@price)'/>\n\
                     </xsl:call-template></xsl:when>"
            )
            .unwrap();
        }
        stylesheet.push_str("  </xsl:choose>\n</xsl:template>\n");
        for kind in 0..16 {
            writeln!(
                stylesheet,
                "<xsl:template name='map{kind}'>\n\
                   <xsl:param name='currency'/>\n\
                   <xsl:param name='label'/>\n\
                   <xsl:param name='price'/>\n\
                   <r:row>\n\
                     <xsl:attribute name='id'><xsl:value-of select='@id'/></xsl:attribute>\n\
                     <xsl:attribute name='kind'>{kind}</xsl:attribute>\n\
                     <xsl:attribute name='product'><xsl:value-of select='@product'/></xsl:attribute>\n\
                     <xsl:attribute name='label'><xsl:value-of select='$label'/></xsl:attribute>\n\
                     <xsl:attribute name='currency'><xsl:value-of select='$currency'/></xsl:attribute>\n\
                     <r:amount><xsl:value-of select=\"format-number($price, '0.00')\"/></r:amount>\n\
                     <r:fields><xsl:apply-templates select='fields/field' mode='field'/></r:fields>\n\
                     <xsl:copy-of select='d:payload'/>\n\
                   </r:row>\n\
                 </xsl:template>"
            )
            .unwrap();
        }
        stylesheet.push_str(
            "<xsl:template match='field' mode='field'>\n\
               <r:field name='{@name}'><xsl:value-of select='.'/></r:field>\n\
             </xsl:template>\n\
             </xsl:stylesheet>",
        );
        stylesheet.replace('\n', "\n  ")
    }

    pub(crate) fn new(bytes: usize) -> Self {
        assert!(bytes >= 65_536);
        let stylesheet = Self::stylesheet();
        let stylesheet_lines = stylesheet.lines().count();
        assert!((300..=400).contains(&stylesheet_lines));
        let mut source = String::with_capacity(bytes.checked_add(8192).unwrap());
        write!(source, "<source xmlns:d='{DATA_NS}'><lookup>").unwrap();
        for index in 0..128 {
            write!(source, "<product id='p{index}' label='Product {index}'/>").unwrap();
        }
        source.push_str("</lookup><items>");
        let mut records = 0_usize;
        while source.len() < bytes {
            write!(
                source,
                "<item id='{records}' kind='{}' product='p{}' price='{records}.25'><fields>",
                records % 16,
                records % 128
            )
            .unwrap();
            for field in 0..8 {
                write!(
                    source,
                    "<field name='f{field}'>v{records}:{field}&amp;&lt;value&gt;</field>"
                )
                .unwrap();
            }
            write!(
                source,
                "</fields><d:payload xmlns:q='urn:detail:{}'><q:code>{records}</q:code>\
                 <d:branch><d:leaf>",
                records % 2
            )
            .unwrap();
            let repeats = if records.is_multiple_of(32) { 48 } else { 1 };
            for _ in 0..repeats {
                source.push_str("payload &amp; &lt; &gt; ");
            }
            source.push_str("</d:leaf></d:branch></d:payload></item>");
            records += 1;
        }
        source.push_str("</items></source>");
        assert!(source.len() <= bytes + 8192);
        let source_bytes = source.len();
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            sheet: Stylesheet::compile(parse(&stylesheet))
                .unwrap()
                .into_result()
                .unwrap(),
            source: parse(&source),
            readonly: None,
            memory: GlobalPool::new(),
            records,
            source_bytes,
            stylesheet_lines,
        }
    }

    pub(crate) fn new_readonly(bytes: usize) -> Self {
        let mut input = Self::new(bytes);
        input.readonly = Some(ReadOnlyDocument::from_document(&input.source).unwrap());
        input
    }

    pub(crate) fn run(&self) -> Vec<u8> {
        self.run_with(&self.sheet)
    }

    pub(crate) fn run_with(&self, sheet: &Stylesheet) -> Vec<u8> {
        match &self.readonly {
            Some(source) => self.run_on(sheet, source),
            None => self.run_on(sheet, &self.source),
        }
    }

    fn run_on<S: Navigator + ?Sized>(&self, sheet: &Stylesheet, source: &S) -> Vec<u8> {
        let work = AtomicU64::new(0);
        let meter = |units| {
            let total = work.load(Ordering::Relaxed).checked_add(units).unwrap();
            assert!(
                total <= 1_000_000_000,
                "representative XSLT work budget exceeded"
            );
            work.store(total, Ordering::Relaxed);
            Ok(())
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        let mut output = Vec::new();
        for item in sheet.transform_with_options(source, options, &self.memory) {
            let TransformationItem::Output(mut bytes) = item.unwrap() else {
                panic!("unexpected representative XSLT effect");
            };
            bytes.consume_all_slices(|bytes| output.extend_from_slice(bytes));
        }
        output
    }

    pub(crate) fn verify(&self, output: &[u8]) {
        let output =
            Document::parse(StringEventReader::from_str(str::from_utf8(output).unwrap())).unwrap();
        let root = output.document_element().unwrap();
        assert_eq!(root.local_name(), "report");
        assert_eq!(root.namespace_uri(), Some(REPORT_NS));
        let rows: Vec<_> = root.as_node().child_elements().collect();
        assert_eq!(rows.len(), self.records);
        for (row, index) in rows.into_iter().zip((0..self.records).rev()) {
            assert_eq!(row.local_name(), "row");
            assert_eq!(row.namespace_uri(), Some(REPORT_NS));
            let attributes: BTreeMap<_, _> = row
                .attributes()
                .map(|attribute| {
                    assert_eq!(attribute.namespace_uri(), None);
                    (
                        attribute.local_name().to_string(),
                        attribute.as_node().string_value().into_owned(),
                    )
                })
                .collect();
            assert_eq!(
                attributes,
                BTreeMap::from([
                    ("id".into(), index.to_string()),
                    ("kind".into(), (index % 16).to_string()),
                    ("product".into(), format!("p{}", index % 128)),
                    ("label".into(), format!("Product {}", index % 128)),
                    ("currency".into(), "USD".into()),
                ])
            );
            let children: Vec<_> = row.as_node().child_elements().collect();
            assert_eq!(children.len(), 3);
            assert_eq!(children[0].local_name(), "amount");
            assert_eq!(children[0].namespace_uri(), Some(REPORT_NS));
            assert_eq!(children[0].as_node().string_value(), format!("{index}.25"));
            assert_eq!(children[1].local_name(), "fields");
            assert_eq!(children[1].namespace_uri(), Some(REPORT_NS));
            let fields: Vec<_> = children[1].as_node().child_elements().collect();
            assert_eq!(fields.len(), 8);
            for (field, slot) in fields.into_iter().zip(0..8) {
                assert_eq!(field.local_name(), "field");
                assert_eq!(field.namespace_uri(), Some(REPORT_NS));
                let name = field.attributes().next().unwrap();
                assert_eq!(name.local_name(), "name");
                assert_eq!(name.as_node().string_value(), format!("f{slot}"));
                assert_eq!(
                    field.as_node().string_value(),
                    format!("v{index}:{slot}&<value>")
                );
            }
            let payload = children[2];
            assert_eq!(payload.local_name(), "payload");
            assert_eq!(payload.namespace_uri(), Some(DATA_NS));
            let payload_children: Vec<_> = payload.as_node().child_elements().collect();
            assert_eq!(payload_children.len(), 2);
            assert_eq!(payload_children[0].local_name(), "code");
            assert_eq!(
                payload_children[0].namespace_uri(),
                Some(format!("urn:detail:{}", index % 2).as_str())
            );
            assert_eq!(
                payload_children[0].as_node().string_value(),
                index.to_string()
            );
            assert_eq!(payload_children[1].local_name(), "branch");
            assert_eq!(payload_children[1].namespace_uri(), Some(DATA_NS));
            let leaf = payload_children[1]
                .as_node()
                .child_elements()
                .next()
                .unwrap();
            assert_eq!(leaf.local_name(), "leaf");
            assert_eq!(leaf.namespace_uri(), Some(DATA_NS));
            assert_eq!(
                leaf.as_node().string_value(),
                "payload & < > ".repeat(if index.is_multiple_of(32) { 48 } else { 1 })
            );
        }
    }
}
