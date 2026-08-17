// Traversal of a parsed standard-corpus tree, unedited and after one edit. Any edit drops the
// parse-time child-order array, attribute counts, and element-name index for the rest of the life
// of the document, so the edited rows show what those structures save.


#[derive(Clone, Copy)]
enum TreeEdit {
    Unedited,
    Detach,
    AddAttribute,
}

struct EditedTree {
    doc: Document,
    query: XPath,
}

fn edited_tree(shape: corpus::Shape, edit: TreeEdit) -> EditedTree {
    let mut doc = Document::parse(StringEventReader::from_str(&corpus::default_document(
        shape,
    )))
    .unwrap();
    let element = doc.document_element_handle().unwrap();
    match edit {
        TreeEdit::Unedited => {}
        TreeEdit::Detach => {
            let last = doc
                .root()
                .as_node().descendants()
                .filter(|node| node.is_element())
                .last()
                .unwrap()
                .handle();
            doc.edit(last).unwrap().detach().unwrap();
        }
        TreeEdit::AddAttribute => {
            doc.edit_element(element)
                .unwrap()
                .set_attribute("edited", "true")
                .unwrap();
        }
    }
    let query = match shape {
        corpus::Shape::Wide => "//name",
        _ => "//leaf",
    };
    EditedTree {
        doc,
        query: XPath::compile(query).unwrap(),
    }
}

// The walk that application code writes: `descendants()`, then `as_element()` and `attributes()`.
prepared_benchmark!(
    EDITED_DESCENDANTS,
    register_case_edited_descendants,
    DOM_GROUP,
    "edited_descendants",
    [
        wide_unedited(edited_tree(corpus::Shape::Wide, TreeEdit::Unedited)),
        wide_detached(edited_tree(corpus::Shape::Wide, TreeEdit::Detach)),
        wide_attribute(edited_tree(corpus::Shape::Wide, TreeEdit::AddAttribute)),
        deep_unedited(edited_tree(corpus::Shape::Deep, TreeEdit::Unedited)),
        deep_detached(edited_tree(corpus::Shape::Deep, TreeEdit::Detach)),
        deep_attribute(edited_tree(corpus::Shape::Deep, TreeEdit::AddAttribute)),
    ],
    fn edited_descendants(tree: &EditedTree) -> u64 {
        let mut total = 1;
        for node in black_box(&tree.doc).root().as_node().descendants() {
            total += 1;
            if let Some(element) = node.as_element() {
                total += element.attributes().count() as u64;
            }
        }
        total
    }
);

prepared_benchmark!(
    EDITED_ATTRIBUTE_COUNT_WALK,
    register_case_edited_attribute_count_walk,
    DOM_GROUP,
    "edited_attribute_count_walk",
    [
        wide_unedited(edited_tree(corpus::Shape::Wide, TreeEdit::Unedited)),
        wide_detached(edited_tree(corpus::Shape::Wide, TreeEdit::Detach)),
        wide_attribute(edited_tree(corpus::Shape::Wide, TreeEdit::AddAttribute)),
        deep_unedited(edited_tree(corpus::Shape::Deep, TreeEdit::Unedited)),
        deep_detached(edited_tree(corpus::Shape::Deep, TreeEdit::Detach)),
        deep_attribute(edited_tree(corpus::Shape::Deep, TreeEdit::AddAttribute)),
    ],
    fn edited_attribute_count_walk(tree: &EditedTree) -> u64 {
        let mut total = 1;
        black_box(&tree.doc)
            .root()
            .as_node().for_each_descendant_with_attribute_count(|_, count| {
                total += 1;
                total += count as u64;
            });
        total
    }
);

// `//name` on the wide shape and `//leaf` on the deep shape.
prepared_benchmark!(
    EDITED_XPATH_NAME,
    register_case_edited_xpath_name,
    DOM_GROUP,
    "edited_xpath_name",
    [
        wide_unedited(edited_tree(corpus::Shape::Wide, TreeEdit::Unedited)),
        wide_detached(edited_tree(corpus::Shape::Wide, TreeEdit::Detach)),
        wide_attribute(edited_tree(corpus::Shape::Wide, TreeEdit::AddAttribute)),
        deep_unedited(edited_tree(corpus::Shape::Deep, TreeEdit::Unedited)),
        deep_detached(edited_tree(corpus::Shape::Deep, TreeEdit::Detach)),
        deep_attribute(edited_tree(corpus::Shape::Deep, TreeEdit::AddAttribute)),
    ],
    fn edited_xpath_name(tree: &EditedTree) -> usize {
        tree.query
            .select_nodes(black_box(&tree.doc).root().as_node())
            .unwrap()
            .len()
    }
);
