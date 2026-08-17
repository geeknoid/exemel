// The 20 000 case separates a per-evaluation copy of the global from a one-time copy; the two are
// indistinguishable at 2 000.

consuming_benchmark!(
    GLOBAL_ABSENT,
    register_case_global_absent,
    XSLT_GROUP,
    "global_absent",
    [
        x1(compiled(GLOBAL_ABSENT_SHEET, 200)),
        x10(compiled(GLOBAL_ABSENT_SHEET, 2_000)),
        x100(compiled(GLOBAL_ABSENT_SHEET, 20_000)),
    ],
    fn global_absent(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

consuming_benchmark!(
    GLOBAL_UNUSED,
    register_case_global_unused,
    XSLT_GROUP,
    "global_unused",
    [
        x1(compiled(GLOBAL_UNUSED_SHEET, 200)),
        x10(compiled(GLOBAL_UNUSED_SHEET, 2_000)),
        x100(compiled(GLOBAL_UNUSED_SHEET, 20_000)),
    ],
    fn global_unused(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

fn global_used_inputs(records: usize) -> (Stylesheet, Document, Box<str>) {
    let (sheet, source) = compiled(GLOBAL_USED_SHEET, records);
    let expected = format!(
        "<out>{}</out>",
        format!("<n>{records}</n>").repeat(records)
    )
    .into_boxed_str();
    (sheet, source, expected)
}

fn run_global_used(inputs: (Stylesheet, Document, Box<str>)) -> usize {
    // These fixed, trusted global-read stress cases exceed the default work limit.
    run_global_used_with(inputs, &TransformationOptions::new().without_work_limit())
}

fn run_global_used_with(
    inputs: (Stylesheet, Document, Box<str>),
    options: &TransformationOptions,
) -> usize {
    let (sheet, src, expected) = inputs;
    let output = sheet
        .collect_transform_with_options(black_box(&src), options)
        .unwrap()
        .into_output();
    let body = if output.starts_with("<?xml ") {
        output[output.find("?>").unwrap() + 2..].trim_start_matches('\n')
    } else {
        &output
    };
    assert_eq!(body, &*expected);
    black_box(output.len())
}

consuming_benchmark!(
    GLOBAL_USED,
    register_case_global_used,
    XSLT_GROUP,
    "global_used",
    gungraun_config = workload_heap_config(),
    [
        x1(global_used_inputs(200)),
        x10(global_used_inputs(2_000)),
        x100(global_used_inputs(20_000)),
    ],
    fn global_used(inputs: (Stylesheet, Document, Box<str>)) -> usize {
        run_global_used(inputs)
    }
);

/// The `GLOBAL_USED` transform with `select` in place of `count($all)`, and the row each item
/// produces.
///
/// The source is `scale_source`, as for `count($all)`, so the three read shapes compare on one
/// input. Its items carry no `id`, so `$all[1]/@id` selects nothing and only the read is measured.
fn global_read_inputs(
    select: &str,
    records: usize,
    row: impl Fn(usize) -> String,
) -> (Stylesheet, Document, Box<str>) {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:variable name="all" select="//item"/>
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:value-of select="{select}"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#
    );
    let (sheet, source) = compiled(&sheet, records);
    let expected = format!("<out>{}</out>", (0..records).map(&row).collect::<String>());
    (sheet, source, expected.into_boxed_str())
}

fn global_first_inputs(records: usize) -> (Stylesheet, Document, Box<str>) {
    global_read_inputs("$all[1]/@id", records, |_| String::from("<n></n>"))
}

fn global_last_inputs(records: usize) -> (Stylesheet, Document, Box<str>) {
    global_read_inputs("$all[last()]", records, |_| format!("<n>{}</n>", records - 1))
}

// The global as a filter primary followed by a path step.
consuming_benchmark!(
    GLOBAL_USED_FIRST,
    register_case_global_used_first,
    XSLT_GROUP,
    "global_used_first",
    gungraun_config = workload_heap_config(),
    [
        x1(global_first_inputs(200)),
        x10(global_first_inputs(2_000)),
        x100(global_first_inputs(20_000)),
    ],
    fn global_used_first(inputs: (Stylesheet, Document, Box<str>)) -> usize {
        run_global_used(inputs)
    }
);

// The global as a filter primary whose predicate needs the size of the whole set.
//
// Each evaluation charges the transform's materialization budget only for the node it keeps, and
// its work budget only for the node it visits, so the rows run with the default limits and show
// whether the cost grows linearly with the record count.
consuming_benchmark!(
    GLOBAL_USED_LAST,
    register_case_global_used_last,
    XSLT_GROUP,
    "global_used_last",
    gungraun_config = workload_heap_config(),
    [
        x1(global_last_inputs(200)),
        x10(global_last_inputs(2_000)),
        x100(global_last_inputs(20_000)),
    ],
    fn global_used_last(inputs: (Stylesheet, Document, Box<str>)) -> usize {
        run_global_used_with(inputs, &TransformationOptions::new())
    }
);

/// A whole-document global and a loop body of `instructions` `xsl:value-of` instructions, of which
/// only the last reads the global.
///
/// The others use `string(.)` because a bare `.` is written without an evaluation context. Each
/// instruction owns its own evaluation context, so the rows show how that context's construction
/// grows with the instruction count.
fn global_instruction_inputs(
    instructions: usize,
    records: usize,
) -> (Stylesheet, Document, Box<str>) {
    let mut sheet = String::from(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:variable name="all" select="//item"/>
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n>"#,
    );
    for _ in 1..instructions {
        sheet.push_str(r#"<xsl:value-of select="string(.)"/>"#);
    }
    sheet.push_str(
        r#"<xsl:value-of select="count($all)"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#,
    );
    let (sheet, source) = compiled(&sheet, records);
    let mut expected = String::from("<out>");
    for item in 0..records {
        expected.push_str("<n>");
        for _ in 1..instructions {
            let _ = write!(expected, "{item}");
        }
        let _ = write!(expected, "{records}</n>");
    }
    expected.push_str("</out>");
    (sheet, source, expected.into_boxed_str())
}

consuming_benchmark!(
    GLOBAL_INSTRUCTIONS,
    register_case_global_instructions,
    XSLT_GROUP,
    "global_instructions",
    gungraun_config = workload_heap_config(),
    [
        k1_200(global_instruction_inputs(1, 200)),
        k1_2000(global_instruction_inputs(1, 2_000)),
        k8_200(global_instruction_inputs(8, 200)),
        k8_2000(global_instruction_inputs(8, 2_000)),
        k64_200(global_instruction_inputs(64, 200)),
        k64_2000(global_instruction_inputs(64, 2_000)),
    ],
    fn global_instructions(inputs: (Stylesheet, Document, Box<str>)) -> usize {
        run_global_used(inputs)
    }
);

fn global_width_inputs(width: usize) -> (Stylesheet, Document) {
    let mut sheet = String::from(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/>"#,
    );
    for i in 0..width {
        let _ = write!(sheet, r#"<xsl:variable name="g{i}" select="'value'"/>"#);
    }
    sheet.push_str(r#"<xsl:template match="/">ok</xsl:template></xsl:stylesheet>"#);
    (
        Document::parse(StringEventReader::from_str(
            &sheet,
        ))
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap(),
        scale_source(1),
    )
}

fn run_global_width(inputs: (Stylesheet, Document)) -> u64 {
    let (sheet, source) = inputs;
    let result = sheet
        .collect_transform(black_box(&source))
        .unwrap()
        .into_output();
    black_box(output_checksum(&result))
}

consuming_benchmark!(
    GLOBAL_WIDTH,
    register_case_global_width,
    XSLT_GROUP,
    "global_width",
    [
        g16(global_width_inputs(16)),
        g128(global_width_inputs(128)),
        g512(global_width_inputs(512)),
    ],
    fn global_width(inputs: (Stylesheet, Document)) -> u64 {
        run_global_width(inputs)
    }
);

fn global_width_many_inputs(width: usize) -> (Stylesheet, Vec<Document>) {
    let (sheet, _) = global_width_inputs(width);
    (sheet, (0..8).map(|_| scale_source(1)).collect())
}

consuming_benchmark!(
    GLOBAL_WIDTH_MANY,
    register_case_global_width_many,
    XSLT_GROUP,
    "global_width_many",
    [
        g16(global_width_many_inputs(16)),
        g128(global_width_many_inputs(128)),
        g512(global_width_many_inputs(512)),
    ],
    fn global_width_many(inputs: (Stylesheet, Vec<Document>)) -> u64 {
        let (sheet, sources) = inputs;
        sources.into_iter().fold(0, |sum, source| {
            let result = sheet
                .collect_transform(black_box(&source))
                .unwrap()
                .into_output();
            sum.wrapping_add(black_box(output_checksum(&result)))
        })
    }
);

consuming_benchmark!(
    RTF_STRING_ONLY,
    register_case_rtf_string_only,
    XSLT_GROUP,
    "rtf_string_only",
    [
        x1(compiled(RTF_STRING_SHEET, 200)),
        x10(compiled(RTF_STRING_SHEET, 2_000)),
    ],
    fn rtf_string_only(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

consuming_benchmark!(
    RTF_NODE_SET,
    register_case_rtf_node_set,
    XSLT_GROUP,
    "rtf_node_set",
    [
        x1(compiled(RTF_NODESET_SHEET, 200)),
        x10(compiled(RTF_NODESET_SHEET, 2_000)),
    ],
    fn rtf_node_set(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);
