fn sort_source() -> Document {
    let mut s = String::from("<root>");
    for i in 0..200 {
        s.push_str(&format!("<item k=\"{}\">{i}</item>", (i * 7) % 200));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// `xsl:sort` over 200 nodes: the sort spec's static config (select/data-type/order/case-order) is
// resolved once, not re-parsed per node.
consuming_benchmark!(
    SORT,
    register_case_sort,
    XSLT_GROUP,
    "sort",
    [sort((compile_sheet(SORT_SHEET), sort_source())),],
    fn sort(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

const TEXT_SORT_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:sort select="@k" data-type="text"/><n><xsl:value-of select="@k"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

const TEXT_SORT_ASCII_PREFIX: &str = "shared-prefix-that-every-sort-key-in-this-set-starts-with-";

const TEXT_SORT_UNICODE_PREFIX: &str = "gemeinsamer-präfix-für-jeden-schlüssel-ÄÖÜ-ñandú-";

// 200 keys over 100 distinct case-folded values, so half of the comparisons that reach the end
// of the shared prefix also need the case-order tie-break.
fn text_sort_inputs(prefix: &str, lower: char, upper: char) -> (Stylesheet, Document) {
    let mut s = String::from("<root>");
    for i in 0..200 {
        let key = (i * 7) % 200;
        let tail = if key % 2 == 0 { lower } else { upper };
        write!(s, "<item k=\"{prefix}{:03}{tail}\"/>", key / 2).unwrap();
    }
    s.push_str("</root>");
    (
        compile_sheet(TEXT_SORT_SHEET),
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
}

consuming_benchmark!(
    TEXT_SORT,
    register_case_text_sort,
    XSLT_GROUP,
    "text_sort",
    gungraun_config = workload_heap_config(),
    [
        ascii(text_sort_inputs(TEXT_SORT_ASCII_PREFIX, 'x', 'X')),
        unicode(text_sort_inputs(TEXT_SORT_UNICODE_PREFIX, 'é', 'É')),
    ],
    fn text_sort(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);
