// Document with DTD-declared ID attributes so `element_by_id` has IDs to resolve.

fn id_document() -> Document {
    let mut s = String::from("<!DOCTYPE root [<!ATTLIST item ref ID #IMPLIED>]><root>");
    for i in 0..500 {
        s.push_str(&format!("<item ref=\"i{i}\">v{i}</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

fn id_ro_document() -> ReadOnlyDocument {
    ReadOnlyDocument::from_document(&id_document()).expect("document fits read-only storage")
}

/// A document whose parsed ID index has been invalidated by one structural append.
fn mutated_id_document(n: usize) -> Document {
    let mut input = String::from("<!DOCTYPE root [<!ATTLIST item ref ID #IMPLIED>]><root>");
    for id in 0..n {
        input.push_str(&format!(r#"<item ref="i{id}"/>"#));
    }
    input.push_str("</root>");
    let mut doc = Document::parse(
        StringEventReader::from_str(&input),
    )
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let marker = doc
        .create_element("mutation")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(marker).unwrap();
    doc
}

fn mutated_id_fixture(n: usize, id: String) -> (Document, String) {
    (mutated_id_document(n), id)
}

fn varied_mutated_id_fixture(n: usize) -> (Document, Vec<String>) {
    let queries = (0..100)
        .map(|query| format!("i{}", query * 4_099 % n))
        .collect();
    (mutated_id_document(n), queries)
}

// `element_by_id` on a mutable `Document` (builds the ID index from DTD-declared IDs).
consuming_benchmark!(
    ELEMENT_BY_ID,
    register_case_element_by_id,
    DOM_GROUP,
    "element_by_id",
    [doc(id_document()),],
    fn element_by_id(doc: Document) -> bool {
        black_box(&doc).element_by_id("i250").is_some()
    }
);

// A single lookup costs one index build, so it cannot distinguish an index built once from one
// rebuilt on every call. Resolving repeatedly over the same document is what separates them: if
// the index is cached this is roughly the cost of one build plus 100 hash lookups, and if it is
// rebuilt per call it is 100 builds. The gap between this and `element_by_id` above shows
// whether the index is cached.
consuming_benchmark!(
    REPEATED_GET_ELEMENT_BY_ID,
    register_case_repeated_get_element_by_id,
    DOM_GROUP,
    "repeated_get_element_by_id",
    [doc(id_document()),],
    fn repeated_get_element_by_id(doc: Document) -> usize {
        let doc = black_box(&doc);
        (0..100)
            .filter(|i| doc.element_by_id(format!("i{i}")).is_some())
            .count()
    }
);

// A structural append invalidates the parse-time index. These fixtures cover the
// document-order extremes, a miss, and repeated mutable lookups at three realistic ID counts.
consuming_benchmark!(
    MUTATED_ELEMENT_BY_ID_EARLY,
    register_case_mutated_element_by_id_early,
    DOM_GROUP,
    "mutated_element_by_id_early",
    [
        n500(mutated_id_fixture(500, String::from("i0"))),
        n5k(mutated_id_fixture(5_000, String::from("i0"))),
        n50k(mutated_id_fixture(50_000, String::from("i0"))),
    ],
    fn mutated_element_by_id_early((doc, id): (Document, String)) -> bool {
        black_box(&doc).element_by_id(black_box(&id)).is_some()
    }
);

consuming_benchmark!(
    MUTATED_ELEMENT_BY_ID_LATE,
    register_case_mutated_element_by_id_late,
    DOM_GROUP,
    "mutated_element_by_id_late",
    [
        n500(mutated_id_fixture(500, String::from("i499"))),
        n5k(mutated_id_fixture(5_000, String::from("i4999"))),
        n50k(mutated_id_fixture(50_000, String::from("i49999"))),
    ],
    fn mutated_element_by_id_late((doc, id): (Document, String)) -> bool {
        black_box(&doc).element_by_id(black_box(&id)).is_some()
    }
);

consuming_benchmark!(
    MUTATED_ELEMENT_BY_ID_MISS,
    register_case_mutated_element_by_id_miss,
    DOM_GROUP,
    "mutated_element_by_id_miss",
    [
        n500(mutated_id_fixture(500, String::from("missing"))),
        n5k(mutated_id_fixture(5_000, String::from("missing"))),
        n50k(mutated_id_fixture(50_000, String::from("missing"))),
    ],
    fn mutated_element_by_id_miss((doc, id): (Document, String)) -> bool {
        black_box(&doc).element_by_id(black_box(&id)).is_some()
    }
);

consuming_benchmark!(
    REPEATED_MUTATED_ELEMENT_BY_ID,
    register_case_repeated_mutated_element_by_id,
    DOM_GROUP,
    "repeated_mutated_element_by_id",
    [
        n500(mutated_id_fixture(500, String::from("i0"))),
        n5k(mutated_id_fixture(5_000, String::from("i0"))),
        n50k(mutated_id_fixture(50_000, String::from("i0"))),
    ],
    fn repeated_mutated_element_by_id((doc, id): (Document, String)) -> usize {
        let doc = black_box(&doc);
        (0..100)
            .filter(|_| doc.element_by_id(black_box(&id)).is_some())
            .count()
    }
);

consuming_benchmark!(
    VARIED_MUTATED_ELEMENT_BY_ID,
    register_case_varied_mutated_element_by_id,
    DOM_GROUP,
    "varied_mutated_element_by_id",
    [
        n500(varied_mutated_id_fixture(500)),
        n5k(varied_mutated_id_fixture(5_000)),
        n50k(varied_mutated_id_fixture(50_000)),
    ],
    fn varied_mutated_element_by_id((doc, ids): (Document, Vec<String>)) -> usize {
        let doc = black_box(&doc);
        ids.iter()
            .filter(|id| doc.element_by_id(black_box(id)).is_some())
            .count()
    }
);

consuming_benchmark!(
    INTERLEAVED_MUTATION_AND_ELEMENT_BY_ID,
    register_case_interleaved_mutation_and_element_by_id,
    DOM_GROUP,
    "interleaved_mutation_and_element_by_id",
    [
        n500(varied_mutated_id_fixture(500)),
        n5k(varied_mutated_id_fixture(5_000)),
        n50k(varied_mutated_id_fixture(50_000)),
    ],
    fn interleaved_mutation_and_element_by_id((mut doc, ids): (Document, Vec<String>)) -> usize {
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        ids.iter()
            .filter(|id| {
                let marker = doc
                    .create_element("mutation")
                    .unwrap()
                    .into_handle()
                    .as_node();
                doc.edit(root).unwrap().append_child(marker).unwrap();
                doc.element_by_id(black_box(id)).is_some()
            })
            .count()
    }
);

// The read-only store's counterpart, whose `id_index` is precomputed at build time. Contrasting
// the two under repetition shows what the mutable store's on-demand build costs when a workload
// resolves many IDs.
consuming_benchmark!(
    REPEATED_RO_STORE_GET_ELEMENT_BY_ID,
    register_case_repeated_ro_store_get_element_by_id,
    DOM_GROUP,
    "repeated_ro_store_get_element_by_id",
    [doc(id_ro_document()),],
    fn repeated_ro_store_get_element_by_id(doc: ReadOnlyDocument) -> usize {
        let doc = black_box(&doc);
        (0..100)
            .filter(|i| doc.element_by_id(format!("i{i}")).is_some())
            .count()
    }
);

// The same ID lookup against the read-only compact store, to contrast its precomputed `id_index`
// against the mutable store's on-demand index build.
consuming_benchmark!(
    RO_STORE_GET_ELEMENT_BY_ID,
    register_case_ro_store_get_element_by_id,
    DOM_GROUP,
    "ro_store_get_element_by_id",
    [doc(id_ro_document()),],
    fn ro_store_get_element_by_id(doc: ReadOnlyDocument) -> bool {
        black_box(&doc).element_by_id("i250").is_some()
    }
);

// An XHTML-like DTD that declares a scoped `ID` attribute for `declarations` element names,
// every fourth one prefixed, over 5,000 elements with two attributes each (10,000 attributes).
// Each element takes the next declared name in turn, so every declaration has bearers. With no
// declarations, `d0` is the same body without the index work, the control for the parse.
fn scoped_id_source(declarations: usize) -> String {
    let prefixed = |name: usize| name % 4 == 3;
    let mut s = String::from("<!DOCTYPE root [");
    for name in 0..declarations {
        if prefixed(name) {
            s.push_str(&format!("<!ATTLIST x:e{name} x:key ID #IMPLIED>"));
        } else {
            s.push_str(&format!("<!ATTLIST e{name} key ID #IMPLIED>"));
        }
    }
    s.push_str(r#"]><root xmlns:x="urn:x">"#);
    for element in 0..5_000 {
        let name = element % declarations.max(1);
        if prefixed(name) {
            s.push_str(&format!(r#"<x:e{name} x:key="i{element}" class="c"/>"#));
        } else {
            s.push_str(&format!(r#"<e{name} key="i{element}" class="c"/>"#));
        }
    }
    s.push_str("</root>");
    s
}

/// The scoped-ID document after one structural append, so lookups test each attribute in turn.
fn scoped_id_mutated(declarations: usize) -> Document {
    let mut doc = Document::parse(StringEventReader::from_str(&scoped_id_source(declarations)))
        .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let marker = doc
        .create_element("mutation")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(marker).unwrap();
    doc
}

// The parse builds the ID index, testing all 10,000 attributes against the declarations.
consuming_benchmark!(
    SCOPED_ID_DECLARATIONS_PARSE,
    register_case_scoped_id_declarations_parse,
    DOM_GROUP,
    "scoped_id_declarations_parse",
    [
        d0(scoped_id_source(0)),
        d1(scoped_id_source(1)),
        d16(scoped_id_source(16)),
        d64(scoped_id_source(64)),
        d128(scoped_id_source(128)),
    ],
    fn scoped_id_declarations_parse(xml: String) -> bool {
        let doc = Document::parse(StringEventReader::from_str(black_box(&xml))).unwrap();
        doc.element_by_id("i4999").is_some()
    }
);

// A miss after an edit runs the ID test on every attribute without the parse around it.
consuming_benchmark!(
    SCOPED_ID_DECLARATIONS_SCAN,
    register_case_scoped_id_declarations_scan,
    DOM_GROUP,
    "scoped_id_declarations_scan",
    [
        d0(scoped_id_mutated(0)),
        d1(scoped_id_mutated(1)),
        d16(scoped_id_mutated(16)),
        d64(scoped_id_mutated(64)),
        d128(scoped_id_mutated(128)),
    ],
    fn scoped_id_declarations_scan(doc: Document) -> bool {
        black_box(&doc).element_by_id("missing").is_some()
    }
);
