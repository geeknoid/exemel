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

struct AttributeBatch {
    doc: Document,
    items: Vec<NodeHandle>,
    names: Vec<String>,
    target: usize,
}

impl AttributeBatch {
    fn new(width: usize, target: usize) -> Box<Self> {
        let doc = attrs_per_element_n(width);
        let items = doc
            .document_element()
            .unwrap()
            .as_node()
            .children()
            .map(NodeRef::handle)
            .collect();
        let names = (0..width.max(target + 1))
            .map(|i| format!("a{i}"))
            .collect();
        Box::new(Self {
            doc,
            items,
            names,
            target,
        })
    }
}

// The measured function returns the edited document so these checks are not timed.
impl Drop for AttributeBatch {
    fn drop(&mut self) {
        for (row, item) in self
            .doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .enumerate()
        {
            let original = row.to_string();
            let mut attrs = item.attributes();
            for (i, name) in self.names.iter().enumerate() {
                let attr = attrs.next().unwrap();
                assert_eq!(attr.local_name(), name);
                assert_eq!(
                    attr.value(),
                    if i == self.target {
                        "changed"
                    } else {
                        &original
                    }
                );
            }
            assert!(attrs.next().is_none());
        }
    }
}

consuming_benchmark!(
    SET_ATTRIBUTE_SCALE,
    register_case_set_attribute_scale,
    DOM_GROUP,
    "set_attribute_scale",
    [
        insert_4(AttributeBatch::new(4, 4)),
        first_4(AttributeBatch::new(4, 0)),
        last_4(AttributeBatch::new(4, 3)),
        insert_16(AttributeBatch::new(16, 16)),
        first_16(AttributeBatch::new(16, 0)),
        last_16(AttributeBatch::new(16, 15)),
        insert_64(AttributeBatch::new(64, 64)),
        first_64(AttributeBatch::new(64, 0)),
        last_64(AttributeBatch::new(64, 63)),
    ],
    fn set_attribute_scale(mut batch: Box<AttributeBatch>) -> Box<AttributeBatch> {
        let name = &batch.names[batch.target];
        for &item in &batch.items {
            batch
                .doc
                .edit(item)
                .unwrap()
                .into_element()
                .unwrap()
                .set_attribute(name, "changed")
                .unwrap();
        }
        batch
    }
);

// Each item has `id` first and `lang` last. Looking up `missing` scans all five attributes.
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

// `Document` stores the count, so `attributes().count()` need not walk the attribute chain.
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
