fn key_source() -> Document {
    let mut s = String::from("<root>");
    for i in 0..200 {
        s.push_str(&format!("<item k=\"{}\">{i}</item>", i % 20));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    KEY_LOOKUP,
    register_case_key_lookup,
    XSLT_GROUP,
    "key_lookup",
    gungraun_config = workload_heap_config(),
    [key((compile_sheet(KEY_SHEET), key_source())),],
    fn key_lookup(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

// A fixed number of key values over a growing input, so each `key()` bucket grows with N.
const KEY_GROUPS: usize = 10;

const KEY_GROUP_FIRST_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:key name="k" match="item" use="@g"/>
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:if test="count(. | key('k', @g)[1]) = 1"><g><xsl:value-of select="@g"/></g></xsl:if></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

const KEY_GROUP_COUNT_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:key name="k" match="item" use="@g"/>
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:value-of select="count(key('k', @g))"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// Each item runs its own `key()` test, so one XPath evaluation never walks every bucket.
// The work limit is lifted so the largest cases measure lookups, not the limit.
fn unlimited() -> TransformationOptions<'static> {
    TransformationOptions::new().without_work_limit()
}

fn key_group_inputs(sheet: &str, items: usize) -> (Stylesheet, Document) {
    let mut s = String::from("<root>");
    for i in 0..items {
        write!(s, "<item g=\"{}\">{i}</item>", i % KEY_GROUPS).unwrap();
    }
    s.push_str("</root>");
    (
        compile_sheet(sheet),
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
}

consuming_benchmark!(
    KEY_GROUP_FIRST_SCALE,
    register_case_key_group_first_scale,
    XSLT_GROUP,
    "key_group_first_scale",
    [
        n100(key_group_inputs(KEY_GROUP_FIRST_SHEET, 100)),
        n1000(key_group_inputs(KEY_GROUP_FIRST_SHEET, 1_000)),
        n10000(key_group_inputs(KEY_GROUP_FIRST_SHEET, 10_000)),
    ],
    fn key_group_first_scale(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform_with_options(black_box(&src), &unlimited())
            .unwrap()
            .into_output()
            .len()
    }
);

consuming_benchmark!(
    KEY_GROUP_COUNT_SCALE,
    register_case_key_group_count_scale,
    XSLT_GROUP,
    "key_group_count_scale",
    [
        n100(key_group_inputs(KEY_GROUP_COUNT_SHEET, 100)),
        n1000(key_group_inputs(KEY_GROUP_COUNT_SHEET, 1_000)),
        n10000(key_group_inputs(KEY_GROUP_COUNT_SHEET, 10_000)),
    ],
    fn key_group_count_scale(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform_with_options(black_box(&src), &unlimited())
            .unwrap()
            .into_output()
            .len()
    }
);
