fn attr_document() -> Document {
    let mut s = String::from("<root>");
    for i in 0..500 {
        s.push_str(&format!(
            "<item id=\"{i}\" class=\"c\" role=\"r\" data-x=\"1\" lang=\"en\">v{i}</item>"
        ));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

/// A flat document of 200 elements, each carrying `n` attributes, for attribute-count scaling.
fn attrs_per_element_n(n: usize) -> Document {
    let mut s = String::from("<root>");
    for i in 0..200 {
        s.push_str("<item");
        for a in 0..n {
            s.push_str(&format!(" a{a}=\"{i}\""));
        }
        s.push_str(">x</item>");
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Attribute lookups across every element: a present attribute (`id`), a later one (`lang`), and an
// absent name (`missing`, which should early-out without scanning).
consuming_benchmark!(
    ATTRIBUTE_LOOKUPS,
    register_case_attribute_lookups,
    DOM_GROUP,
    "attribute_lookups",
    [doc(attr_document()),],
    fn attribute_lookups(doc: Document) -> usize {
        let mut acc = 0usize;
        for item in doc.document_element().unwrap().as_node().child_elements() {
            let item = black_box(item);
            acc += item.attribute("id").as_deref().map_or(0, str::len);
            acc += item.attribute("lang").as_deref().map_or(0, str::len);
            acc += item.attribute("missing").as_deref().map_or(0, str::len);
        }
        acc
    }
);

// Set-attribute mutation across many elements, including overwriting an existing value (the
// dedup/update path) as well as inserting a brand-new one.
consuming_benchmark!(
    SET_ATTRIBUTE_MUTATION,
    register_case_set_attribute_mutation,
    DOM_GROUP,
    "set_attribute_mutation",
    [doc(attr_document()),],
    fn set_attribute_mutation(mut doc: Document) -> usize {
        let items: Vec<_> = doc
            .document_element()
            .unwrap()
            .as_node().child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        for item in &items {
            doc.edit(black_box(*item))
                .unwrap()
                .into_element()
                .unwrap()
                .set_attribute("id", "overwritten")
                .unwrap();
            doc.edit(black_box(*item))
                .unwrap()
                .into_element()
                .unwrap()
                .set_attribute("new-attr", "v")
                .unwrap();
        }
        items.len()
    }
);

// Attribute-count scaling: 4 / 16 / 64 attributes per element (per-element attribute-chain cost).
consuming_benchmark!(
    ATTRIBUTE_COUNT_SCALE,
    register_case_attribute_count_scale,
    DOM_GROUP,
    "attribute_count_scale",
    [
        a4(attrs_per_element_n(4)),
        a16(attrs_per_element_n(16)),
        a64(attrs_per_element_n(64)),
    ],
    fn attribute_count_scale(doc: Document) -> usize {
        let mut acc = 0usize;
        for item in doc.document_element().unwrap().as_node().child_elements() {
            acc += black_box(item).attributes().count();
        }
        acc
    }
);
