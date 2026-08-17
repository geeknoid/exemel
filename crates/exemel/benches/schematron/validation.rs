fn schema() -> Schematron {
    compile_schematron(
        Document::parse(StringEventReader::from_str(
            SCHEMA,
        ))
        .unwrap(),
    )
    .unwrap()
}

fn document() -> Document {
    doc_n(300)
}

/// A `<catalog>` with `n` `<item price="…"><title>…</title></item>` children.
fn catalog_xml(n: usize) -> String {
    let mut s = String::from("<catalog>");
    for i in 0..n {
        s.push_str(&format!(
            "<item price=\"{i}\"><title>Item {i}</title></item>"
        ));
    }
    s.push_str("</catalog>");
    s
}

/// [`catalog_xml`] as a read-write `Document`, for size-scaling.
fn doc_n(n: usize) -> Document {
    Document::parse(StringEventReader::from_str(
        &catalog_xml(n),
    ))
    .unwrap()
}

/// [`catalog_xml`] as the `ReadOnlyDocument` that Schematron validation takes by default. Unlike
/// `Document`, it has no element-name index, so every pattern walks the tree.
fn read_only_doc_n(n: usize) -> ReadOnlyDocument {
    ReadOnlyDocument::parse(StringEventReader::from_str(
        &catalog_xml(n),
    ))
    .unwrap()
}

fn document_ref_schema() -> Schematron {
    compile_schematron(
        Document::parse(StringEventReader::from_str(
            DOCUMENT_REF_SCHEMA,
        ))
        .unwrap(),
    )
    .unwrap()
}

consuming_benchmark!(
    BENCH_VALIDATE,
    register_case_bench_validate,
    SCHEMATRON_GROUP,
    "bench_validate",
    [validate((schema(), document())),],
    fn bench_validate(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

consuming_benchmark!(
    BENCH_VALIDATE_OWNED,
    register_case_bench_validate_owned,
    SCHEMATRON_GROUP,
    "bench_validate_owned",
    [document((schema(), document())),],
    fn bench_validate_owned(input: (Schematron, Document)) -> bool {
        let (schema, document) = input;
        schema
            .collect_validation(black_box(&document))
            .unwrap()
            .is_valid()
    }
);

consuming_benchmark!(
    BENCH_VALIDATE_DOCUMENT_REFERENCE,
    register_case_bench_validate_document_reference,
    SCHEMATRON_GROUP,
    "bench_validate_document_reference",
    [resolver((document_ref_schema(), doc_n(300))),],
    fn bench_validate_document_reference(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        let mut valid = true;
        for item in sch.validate(black_box(&doc)) {
            match item.unwrap() {
                ValidationItem::Message(message) => {
                    valid &= message.kind() != MessageKind::Assert;
                }
                ValidationItem::Document(request) => {
                    assert_eq!(request.location(), "aux.xml");
                    request
                        .provide(
                            Document::parse(
                                StringEventReader::from_str(
                                    "<aux><item/><item/></aux>",
                                ),
                            )
                            .unwrap(),
                        )
                        .unwrap();
                }
            }
        }
        valid
    }
);
