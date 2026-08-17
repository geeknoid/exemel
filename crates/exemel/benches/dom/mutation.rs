fn append_destination(n: usize) -> (Document, NodeHandle, usize) {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<host xmlns="urn:destination" xmlns:p="urn:p" xmlns:q="urn:q"><parent/></host>"#,
    ))
    .unwrap();
    let host = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let parent = doc
        .resolve(host)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    (doc, parent, n)
}

// Programmatic tree construction + mutation: build a root, append many children, then remove and
// re-insert a subset (the sibling-relink path; the arena never reuses a slot).
consuming_benchmark!(
    MUTATE_TREE,
    register_case_mutate_tree,
    DOM_GROUP,
    "mutate_tree",
    [n(1000),],
    fn mutate_tree(n: usize) -> usize {
        let mut doc = Document::parse(
            StringEventReader::from_str("<root/>"),
        )
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let mut created = Vec::with_capacity(n);
        for i in 0..n {
            let el = doc.create_element("item").unwrap().into_handle().as_node();
            let text = doc.create_text(format!("v{i}")).unwrap().into_handle();
            doc.edit(el).unwrap().append_child(text).unwrap();
            doc.edit(root).unwrap().append_child(el).unwrap();
            created.push(el);
        }
        // Remove every other child, then re-insert each removed node before the first child.
        for &el in created.iter().step_by(2) {
            doc.edit(black_box(el)).unwrap().detach().unwrap();
        }
        let first = doc
            .resolve(root)
            .unwrap()
            .child_elements()
            .map(|element| element.as_node().handle())
            .next();
        if let Some(anchor) = first {
            for &el in created.iter().step_by(2) {
                doc.edit(anchor).unwrap().insert_before(el).unwrap();
            }
        }
        doc.resolve(root).unwrap().descendants().count()
    }
);

// Targeted mutation: replace every other child with a freshly created element (the
// replace/detach/relink path, as opposed to `mutate_tree`'s append/remove/re-insert path).
consuming_benchmark!(
    REPLACE_CHILDREN,
    register_case_replace_children,
    DOM_GROUP,
    "replace_children",
    [n(1000),],
    fn replace_children(n: usize) -> usize {
        let mut doc = Document::parse(
            StringEventReader::from_str("<root/>"),
        )
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let mut created = Vec::with_capacity(n);
        for i in 0..n {
            let el = doc.create_element("item").unwrap().into_handle().as_node();
            let text = doc.create_text(format!("v{i}")).unwrap().into_handle();
            doc.edit(el).unwrap().append_child(text).unwrap();
            doc.edit(root).unwrap().append_child(el).unwrap();
            created.push(el);
        }
        for &el in created.iter().step_by(2) {
            let replacement = doc
                .create_element("replaced")
                .unwrap()
                .into_handle()
                .as_node();
            doc.edit(black_box(el))
                .unwrap()
                .replace_with(replacement)
                .unwrap();
        }
        doc.resolve(root).unwrap().descendants().count()
    }
);
