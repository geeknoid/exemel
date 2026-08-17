fn doc() -> Document {
    let mut s = String::from("<root>");
    for i in 0..300 {
        s.push_str(&format!("<item b=\"{i}\" a=\"x\">value</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Comment-heavy document (canonicalized with comments included).
fn comment_doc() -> Document {
    let mut s = String::from("<root>");
    for i in 0..300 {
        s.push_str(&format!("<!-- comment {i} --><item>v</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// A single element with a large, unsorted attribute set (the attribute document-order sort path).
fn wide_attr_doc() -> Document {
    let mut s = String::from("<root");
    for i in (0..200).rev() {
        s.push_str(&format!(" attr{i:03}=\"value {i}\""));
    }
    s.push_str("/>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    CANON,
    register_case_canon,
    C14N_GROUP,
    "canon",
    [canon(doc()),],
    fn canon(document: Document) -> usize {
        CanonicalizationEngine::builder()
            .build()
            .collect_document(black_box(&document))
            .len()
    }
);

// Exclusive canonicalization of a subtree (the visibly-utilized namespace computation path).
consuming_benchmark!(
    CANON_EXCLUSIVE,
    register_case_canon_exclusive,
    C14N_GROUP,
    "canon_exclusive",
    [excl(ns_doc()),],
    fn canon_exclusive(document: Document) -> usize {
        let root = document
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        (CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build())
        .collect_subtree(
            NavigatorExt::node(black_box(&document), root)
                .expect("retained source node"),
        )
        .len()
    }
);

consuming_benchmark!(
    CANON_WITH_COMMENTS,
    register_case_canon_with_comments,
    C14N_GROUP,
    "canon_with_comments",
    [comments(comment_doc()),],
    fn canon_with_comments(document: Document) -> usize {
        (CanonicalizationEngine::builder()
            .comments(true)
            .build())
        .collect_document(black_box(&document))
        .len()
    }
);

consuming_benchmark!(
    CANON_ATTRIBUTE_SORT,
    register_case_canon_attribute_sort,
    C14N_GROUP,
    "canon_attribute_sort",
    [attrs(wide_attr_doc()),],
    fn canon_attribute_sort(document: Document) -> usize {
        CanonicalizationEngine::builder()
            .build()
            .collect_document(black_box(&document))
            .len()
    }
);

// Chunked output across the sealed-chunk bounds in `chunk_output.rs`: the producer suspends after
// 32 complete chunks or 1,024 complete bytes, whichever comes first. The default chunk size and
// 1 KiB suspend after every chunk, 32 bytes reaches both bounds together, and 16 bytes reaches the
// chunk-count bound first.
consuming_benchmark!(
    CANON_CHUNK_SIZE,
    register_case_canon_chunk_size,
    C14N_GROUP,
    "canon_chunk_size",
    [
        default(doc_with_chunk_size(None)),
        b1024(doc_with_chunk_size(Some(1024))),
        b32(doc_with_chunk_size(Some(32))),
        b16(doc_with_chunk_size(Some(16))),
    ],
    fn canon_chunk_size(input: (Document, CanonicalizationEngine)) -> usize {
        let (document, engine) = input;
        let memory = bytesbuf::mem::GlobalPool::new();
        engine
            .canonicalize(black_box(&document), &memory)
            .map(|chunk| chunk.unwrap().len())
            .sum()
    }
);

fn doc_with_chunk_size(size: Option<usize>) -> (Document, CanonicalizationEngine) {
    let mut builder = CanonicalizationEngine::builder();
    if let Some(size) = size {
        builder = builder.output_chunk_size(NonZeroUsize::new(size).unwrap());
    }
    (doc(), builder.build())
}
