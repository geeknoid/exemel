consuming_benchmark!(
    COPY_OF_SUBTREES,
    register_case_copy_of_subtrees,
    XSLT_GROUP,
    "copy_of_subtrees",
    gungraun_config = workload_heap_config(),
    [copy((compile_sheet(COPY_SHEET), if_source())),],
    fn copy_of_subtrees(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

fn avt_source() -> Document {
    let s = interpreter_fixtures::avt_xml(200);
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    ATTRIBUTE_VALUE_TEMPLATES,
    register_case_attribute_value_templates,
    XSLT_GROUP,
    "attribute_value_templates",
    [avt(avt_source()),],
    fn attribute_value_templates(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(AVT_SHEET),
        )
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

consuming_benchmark!(
    COPY_SHALLOW,
    register_case_copy_shallow,
    XSLT_GROUP,
    "copy_shallow",
    [copy_shallow(if_source()),],
    fn copy_shallow(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(COPY_SHALLOW_SHEET),
        )
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

fn escaping_source() -> Document {
    let mut s = String::from("<root>");
    for i in 0..200 {
        s.push_str(&format!(
            "<item>{i} &amp;amp; &amp;lt;tag&amp;gt; \"quoted\" 'val'</item>"
        ));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    OUTPUT_SERIALIZATION,
    register_case_output_serialization,
    XSLT_GROUP,
    "output_serialization",
    [serialize(escaping_source()),],
    fn output_serialization(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(SERIALIZE_SHEET),
        )
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

fn output_checksum(output: &str) -> u64 {
    output.bytes().fold(0_u64, |hash, byte| {
        hash.wrapping_mul(16_777_619).wrapping_add(u64::from(byte))
    })
}

#[path = "support/body_inputs.rs"]
mod body_inputs;
use body_inputs::BodyInputs;

fn body_case(kind: &str) -> BodyInputs {
    let inputs = BodyInputs::new(500, kind);
    inputs.verify(&inputs.run());
    inputs
}

// `xsl:attribute` and `xsl:comment` bodies built from literal text and `xsl:value-of`.
consuming_benchmark!(
    XSLT_BODY,
    register_case_xslt_body,
    XSLT_GROUP,
    "xslt_body",
    gungraun_config = workload_heap_config(),
    [
        attributes(body_case("attributes")),
        comment(body_case("comment")),
    ],
    fn xslt_body(inputs: BodyInputs) -> u64 {
        black_box(inputs.run()).work
    }
);

const WIDE_COPY_OF_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:template match="/"><out><xsl:copy-of select="/root/e"/></out></xsl:template>
</xsl:stylesheet>"#;

const WIDE_ATTRIBUTE_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:template match="/"><out><xsl:for-each select="/root/e"><e><xsl:for-each select="@*"><xsl:attribute name="{name()}"><xsl:value-of select="."/></xsl:attribute></xsl:for-each></e></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

/// 32 elements with `width` distinct attributes each, the compiled `sheet`, and the output that
/// both wide-attribute sheets produce: a copy of every element.
fn wide_attribute_inputs(sheet: &str, width: usize) -> (Stylesheet, Document, Box<str>) {
    let mut attributes = String::new();
    for attribute in 0..width {
        let _ = write!(attributes, " a{attribute}=\"{attribute}\"");
    }
    let source = format!("<root>{}</root>", format!("<e{attributes}/>").repeat(32));
    let expected = format!("<out>{}</out>", format!("<e{attributes}></e>").repeat(32));
    (
        compile_sheet(sheet),
        Document::parse(StringEventReader::from_str(
            &source,
        ))
        .unwrap(),
        expected.into_boxed_str(),
    )
}

consuming_benchmark!(
    WIDE_ATTRIBUTES,
    register_case_wide_attributes,
    XSLT_GROUP,
    "wide_attributes",
    [
        copy_of_8(wide_attribute_inputs(WIDE_COPY_OF_SHEET, 8)),
        copy_of_64(wide_attribute_inputs(WIDE_COPY_OF_SHEET, 64)),
        copy_of_256(wide_attribute_inputs(WIDE_COPY_OF_SHEET, 256)),
        attribute_8(wide_attribute_inputs(WIDE_ATTRIBUTE_SHEET, 8)),
        attribute_64(wide_attribute_inputs(WIDE_ATTRIBUTE_SHEET, 64)),
        attribute_256(wide_attribute_inputs(WIDE_ATTRIBUTE_SHEET, 256)),
    ],
    fn wide_attributes(inputs: (Stylesheet, Document, Box<str>)) -> usize {
        let (sheet, src, expected) = inputs;
        let output = sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output();
        assert_eq!(output, *expected);
        black_box(output.len())
    }
);
