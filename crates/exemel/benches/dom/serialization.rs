consuming_benchmark!(
    SERIALIZE,
    register_case_serialize,
    DOM_GROUP,
    "serialize",
    [doc(walk_document()), ns(ns_document()),],
    fn serialize(doc: Document) -> usize {
        black_box(&doc).to_xml_string().unwrap().len()
    }
);

// Pretty-printed serialization (indentation/formatting path, distinct from the compact `to_xml_string`).
consuming_benchmark!(
    SERIALIZE_PRETTY,
    register_case_serialize_pretty,
    DOM_GROUP,
    "serialize_pretty",
    [doc(walk_document()),],
    fn serialize_pretty(doc: Document) -> usize {
        black_box(&doc)
            .to_xml_string_with_options(
                &WriterOptions::default()
                    .with_write_declaration(doc.declaration().is_some())
                    .with_indent(Some("  ".into())),
            )
            .unwrap()
            .len()
    }
);
