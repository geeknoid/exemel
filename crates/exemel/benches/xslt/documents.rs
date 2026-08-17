consuming_benchmark!(
    GENERATE_ID_SCALE,
    register_case_generate_id_scale,
    XSLT_GROUP,
    "generate_id_scale",
    [
        x1(compiled(GENERATE_ID_SHEET, 200)),
        x10(compiled(GENERATE_ID_SHEET, 2_000)),
        x100(compiled(GENERATE_ID_SHEET, 20_000)),
    ],
    fn generate_id_scale(inputs: (Stylesheet, Document)) -> u64 {
        let (sheet, src) = inputs;
        let output = sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output();
        black_box(output_checksum(&output))
    }
);

fn lookup_resolver(uri: &str) -> Option<String> {
    (uri == "lookup.xml").then(|| LOOKUP_DOCUMENT.to_string())
}

fn run_external_document(inputs: (Stylesheet, Document)) -> u64 {
    let (sheet, src) = inputs;
    let options = TransformationOptions::new();
    let output = sheet
        .collect_transform_with_documents(black_box(&src), &options, &lookup_resolver)
        .unwrap()
        .into_output();
    black_box(output_checksum(&output))
}

consuming_benchmark!(
    DOCUMENT_EXTERNAL_SCALE,
    register_case_document_external_scale,
    XSLT_GROUP,
    "document_external_scale",
    [
        x1(compiled(DOCUMENT_EXTERNAL_SHEET, 200)),
        x10(compiled(DOCUMENT_EXTERNAL_SHEET, 2_000)),
        x100(compiled(DOCUMENT_EXTERNAL_SHEET, 20_000)),
    ],
    fn document_external_scale(inputs: (Stylesheet, Document)) -> u64 {
        run_external_document(inputs)
    }
);

type UniqueDocumentInputs = (
    Stylesheet,
    Document,
    VecDeque<(Box<str>, Document)>,
    Box<str>,
    GlobalPool,
);

fn unique_document_inputs(records: usize, by_id: bool) -> UniqueDocumentInputs {
    let value = if by_id { "id('target')" } else { "v" };
    let source = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="text"/><xsl:template match="/">
        <xsl:for-each select="r/item"><xsl:for-each select="document(@href)/d">
        <xsl:value-of select="{value}"/></xsl:for-each><xsl:text>;</xsl:text>
        </xsl:for-each></xsl:template></xsl:stylesheet>"#
    );
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let mut input = String::with_capacity(records * 40 + 7);
    input.push_str("<r>");
    let mut documents = VecDeque::with_capacity(records);
    let mut expected = String::with_capacity(records * 8);
    for index in 0..records {
        let location = format!("doc{index}.xml").into_boxed_str();
        write!(input, r#"<item href="{location}"/>"#).unwrap();
        let document = Document::parse(StringEventReader::from_str(&format!(
            r#"<d><v xml:id="target">{index}</v></d>"#
        )))
        .unwrap();
        documents.push_back((location, document));
        write!(expected, "{index};").unwrap();
    }
    input.push_str("</r>");
    (
        sheet,
        Document::parse(StringEventReader::from_str(&input)).unwrap(),
        documents,
        expected.into_boxed_str(),
        GlobalPool::new(),
    )
}

fn run_unique_documents(inputs: UniqueDocumentInputs) -> usize {
    let (sheet, input, mut documents, expected, memory) = inputs;
    let options = TransformationOptions::new().with_max_secondary_documents(documents.len());
    let mut received = 0;
    for item in sheet.transform_with_options(black_box(&input), options, &memory) {
        match item.unwrap() {
            TransformationItem::Document(request) => {
                let (location, document) = documents.pop_front().unwrap();
                assert_eq!(request.location(), &*location);
                request.provide(document).unwrap();
            }
            TransformationItem::Output(mut chunk) => {
                chunk.consume_all_slices(|bytes| {
                    let end = received + bytes.len();
                    assert_eq!(bytes, &expected.as_bytes()[received..end]);
                    received = end;
                });
            }
            TransformationItem::Message(_) => panic!("unexpected transformation message"),
        }
    }
    assert!(documents.is_empty());
    assert_eq!(received, expected.len());
    black_box(received)
}

consuming_benchmark!(
    DOCUMENT_UNIQUE_SCALE,
    register_case_document_unique_scale,
    XSLT_GROUP,
    "document_unique_scale",
    gungraun_config = workload_heap_config(),
    [
        documents_200(unique_document_inputs(200, false)),
        documents_2000(unique_document_inputs(2_000, false)),
    ],
    fn document_unique_scale(inputs: UniqueDocumentInputs) -> usize {
        run_unique_documents(inputs)
    }
);

consuming_benchmark!(
    DOCUMENT_UNIQUE_ID_SCALE,
    register_case_document_unique_id_scale,
    XSLT_GROUP,
    "document_unique_id_scale",
    gungraun_config = workload_heap_config(),
    [
        documents_200(unique_document_inputs(200, true)),
        documents_2000(unique_document_inputs(2_000, true)),
    ],
    fn document_unique_id_scale(inputs: UniqueDocumentInputs) -> usize {
        run_unique_documents(inputs)
    }
);

// Exact DHAT ratchet for the representative external case; setup allocations are excluded.
consuming_benchmark!(
    DOCUMENT_EXTERNAL_ALLOCATIONS,
    register_case_document_external_allocations,
    XSLT_GROUP,
    "document_external_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 1_397_201),
            (DhatMetric::TotalBlocks, 4_420),
        ])
    ),
    [representative(compiled(DOCUMENT_EXTERNAL_SHEET, 200)),],
    fn document_external_allocations(inputs: (Stylesheet, Document)) -> u64 {
        run_external_document(inputs)
    }
);

fn variable_rich_external_sheet() -> String {
    let mut sheet = String::from(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>"#,
    );
    for i in 0..16 {
        if i == 0 {
            sheet.push_str(r#"<xsl:variable name="g0" select="'global'"/>"#);
        } else {
            let _ = write!(
                sheet,
                r#"<xsl:variable name="g{i}" select="concat($g{}, '-{i}')"/>"#,
                i - 1
            );
        }
    }
    sheet.push_str(r#"<xsl:template match="/"><xsl:for-each select="/root/item">"#);
    for i in 0..16 {
        if i == 0 {
            sheet.push_str(r#"<xsl:variable name="l0" select="concat($g0, '-', @id)"/>"#);
        } else {
            let _ = write!(
                sheet,
                r#"<xsl:variable name="l{i}" select="concat($l{}, '-{i}')"/>"#,
                i - 1
            );
        }
    }
    sheet.push_str(
        r#"<xsl:for-each select="document(concat('lookup-', @id, '.xml'))/lookup/value">
      <xsl:variable name="external" select="concat($l15, ':', $g15, ':', .)"/>
      <xsl:call-template name="recurse">
        <xsl:with-param name="n" select="2"/>
        <xsl:with-param name="label" select="$external"/>
      </xsl:call-template>
    </xsl:for-each></xsl:for-each></xsl:template>
    <xsl:template name="recurse">
      <xsl:param name="n"/><xsl:param name="label"/>
      <xsl:value-of select="$label"/><xsl:text>|</xsl:text>
      <xsl:if test="$n &gt; 0"><xsl:call-template name="recurse">
        <xsl:with-param name="n" select="$n - 1"/>
        <xsl:with-param name="label" select="$label"/>
      </xsl:call-template></xsl:if>
    </xsl:template></xsl:stylesheet>"#,
    );
    sheet
}

fn variable_rich_external_source() -> Document {
    let mut source = String::from("<root>");
    for id in 0..VARIABLE_RICH_EXTERNAL_DOCUMENTS {
        let _ = write!(source, r#"<item id="{id}"/>"#);
    }
    source.push_str("</root>");
    Document::parse(StringEventReader::from_str(
        &source,
    ))
    .unwrap()
}

fn variable_rich_external_resolver(uri: &str) -> Option<String> {
    let id = uri
        .strip_prefix("lookup-")?
        .strip_suffix(".xml")?
        .parse::<usize>()
        .ok()?;
    (id < VARIABLE_RICH_EXTERNAL_DOCUMENTS).then(|| format!("<lookup><value>{id}</value></lookup>"))
}

fn variable_rich_external_inputs() -> (Stylesheet, Document) {
    (
        Document::parse(StringEventReader::from_str(
            &(variable_rich_external_sheet()),
        ))
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap(),
        variable_rich_external_source(),
    )
}

fn run_variable_rich_external_documents(inputs: (Stylesheet, Document)) -> u64 {
    let (sheet, source) = inputs;
    let options =
        TransformationOptions::new().with_max_secondary_documents(VARIABLE_RICH_EXTERNAL_DOCUMENTS);
    let output = sheet
        .collect_transform_with_documents(
            black_box(&source),
            &options,
            &variable_rich_external_resolver,
        )
        .unwrap()
        .into_output();
    black_box(output_checksum(&output))
}

// This amplifies the external-transform binding hand-off: 16 immutable globals, 16 caller-local
// bindings, a child-local binding, and recursive parameter frames for each of 200 documents.
consuming_benchmark!(
    BENCH_VARIABLE_RICH_EXTERNAL_DOCUMENTS,
    register_case_variable_rich_external_documents,
    XSLT_GROUP,
    "variable_rich_external_documents",
    [documents_200(variable_rich_external_inputs()),],
    fn variable_rich_external_documents(inputs: (Stylesheet, Document)) -> u64 {
        run_variable_rich_external_documents(inputs)
    }
);

consuming_benchmark!(
    VARIABLE_RICH_EXTERNAL_DOCUMENT_ALLOCATIONS,
    register_case_variable_rich_external_document_allocations,
    XSLT_GROUP,
    "variable_rich_external_document_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 14_795_961),
            (DhatMetric::TotalBlocks, 72_586),
        ])
    ),
    [documents_200(variable_rich_external_inputs()),],
    fn variable_rich_external_document_allocations(inputs: (Stylesheet, Document)) -> u64 {
        run_variable_rich_external_documents(inputs)
    }
);

fn self_document_sheet(dynamic: bool) -> String {
    let mut sheet = String::from(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:d="urn:data"><xsl:output method="text"/>"#,
    );
    if dynamic {
        sheet.push_str(r#"<xsl:variable name="empty" select="''"/>"#);
    }
    let select = if dynamic {
        "document($empty)/xsl:stylesheet/d:data[@id='target']"
    } else {
        "document('')/xsl:stylesheet/d:data[@id='target']"
    };
    let _ = write!(
        sheet,
        r#"<xsl:template match="/"><xsl:value-of select="{select}"/></xsl:template>"#
    );
    for i in 0..256 {
        let id = if i == 192 { "target" } else { "filler" };
        let _ = write!(sheet, r#"<d:data id="{id}">{i:04}</d:data>"#);
    }
    sheet.push_str("</xsl:stylesheet>");
    sheet
}

fn self_document_inputs(dynamic: bool) -> (Stylesheet, Document) {
    (
        Document::parse(StringEventReader::from_str(
            &(self_document_sheet(dynamic)),
        ))
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap(),
        Document::parse(StringEventReader::from_str(
            "<root/>",
        ))
        .unwrap(),
    )
}

fn run_self_document(inputs: (Stylesheet, Document)) -> u64 {
    let (sheet, src) = inputs;
    let output = sheet
        .collect_transform(black_box(&src))
        .unwrap()
        .into_output();
    black_box(output_checksum(&output))
}

consuming_benchmark!(
    DOCUMENT_SELF,
    register_case_document_self,
    XSLT_GROUP,
    "document_self",
    [
        literal(self_document_inputs(false)),
        dynamic(self_document_inputs(true)),
    ],
    fn document_self(inputs: (Stylesheet, Document)) -> u64 {
        run_self_document(inputs)
    }
);

// Exact DHAT ratchet for dynamic `document('')` over the large stylesheet above.
consuming_benchmark!(
    DOCUMENT_SELF_ALLOCATIONS,
    register_case_document_self_allocations,
    XSLT_GROUP,
    "document_self_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 697_503),
            (DhatMetric::TotalBlocks, 1_777),
        ])
    ),
    [dynamic(self_document_inputs(true)),],
    fn document_self_allocations(inputs: (Stylesheet, Document)) -> u64 {
        run_self_document(inputs)
    }
);
use bytesbuf::mem::GlobalPool;
use exemel::xslt::TransformationItem;
use std::collections::VecDeque;

