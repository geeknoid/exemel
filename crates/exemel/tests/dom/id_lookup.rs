//! ID lookup through `xml:id` and DTD-declared ID attributes.
#![expect(clippy::too_many_lines, clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::LegacyNavigatorExt;
use crate::support::parse;
use exemel::dom::DocumentHandle;
use exemel::dom::ElementHandle;
#[cfg(feature = "std")]
use exemel::dom::ElementRef;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, Navigator, NodeAccessError, NodeRef};
use exemel::stream::adapters::StringEventReader;
use std::borrow::Cow;
#[cfg(feature = "std")]
use std::iter;
#[cfg(feature = "std")]
use std::thread;

#[test]
fn element_by_id_in_finds_xml_id_within_context_tree() {
    // `element_by_id_in` must resolve an xml:id within the context node's tree; a constant
    // `None` would break id()/idref resolution scoped to a document.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:id="target"><c/></r>"#,
    ))
    .unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        doc.resolve(r)
            .unwrap()
            .element_by_id("target")
            .map(|element| element.as_node().handle()),
        Some(r)
    );
}

#[test]
fn id_declarations_do_not_confuse_colliding_foreign_atoms() {
    let foreign = parse("<r code='foreign'/>");
    let name = foreign
        .document_element()
        .unwrap()
        .attributes()
        .next()
        .unwrap();
    let mut doc = parse("<r wrong='not-id' code='key'/>");
    let wrong = doc.document_element().unwrap().attributes().next().unwrap();
    assert_ne!(name.expanded_name().local, wrong.expanded_name().local);
    assert_ne!(name.local_name(), wrong.local_name());
    doc.declare_id_attribute(name.namespace_uri(), name.local_name())
        .unwrap();
    assert!(doc.element_by_id("not-id").is_none());
    assert_eq!(doc.element_by_id("key").unwrap().local_name(), "r");
}

#[test]
fn id_declarations_resolve_foreign_names_without_copying_atoms() {
    let foreign = parse("<other xmlns:p='urn:codes' p:code='unused'/>");
    let foreign_attribute = foreign
        .document_element()
        .unwrap()
        .attributes()
        .next()
        .unwrap();
    let mut doc = parse("<r extra='padding'><item xmlns:q='urn:codes' q:code='key'/></r>");
    let item = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    let local_attribute = doc
        .resolve_element(item)
        .unwrap()
        .attributes()
        .next()
        .unwrap();
    assert_eq!(
        foreign_attribute.expanded_name(),
        local_attribute.expanded_name()
    );
    assert!(doc.element_by_id("key").is_none());
    doc.declare_id_attribute(
        foreign_attribute.namespace_uri(),
        foreign_attribute.local_name(),
    )
    .unwrap();
    assert_eq!(doc.element_by_id("key").unwrap().handle(), item);
    let copy = Document::from_document(&doc).unwrap();
    assert_eq!(copy.element_by_id("key").unwrap().local_name(), "item");

    let before = doc.to_xml_string().unwrap();
    let names = declared_ids(&doc);
    for (namespace, local) in [
        (None, ""),
        (None, "p:code"),
        (None, "1code"),
        (None, "xmlns"),
        (Some(""), "code"),
        (Some("urn:\0invalid"), "code"),
        (Some("http://www.w3.org/2000/xmlns/"), "code"),
    ] {
        assert_eq!(
            doc.declare_id_attribute(namespace, local),
            Err(NodeAccessError::InvalidMetadata)
        );
        assert_eq!(declared_ids(&doc), names);
        assert_eq!(doc.to_xml_string().unwrap(), before);
        assert_eq!(doc.element_by_id("key").unwrap().handle(), item);
        assert_eq!(doc.resolve_element(item).unwrap().local_name(), "item");
    }
}

fn declared_ids(doc: &(impl Navigator + ?Sized)) -> Vec<(Option<String>, String)> {
    let mut names = Vec::new();
    doc.for_each_declared_id_attribute(&mut |name| {
        names.push((name.namespace.map(ToOwned::to_owned), name.local.to_owned()));
    });
    names.sort();
    names
}

#[test]
fn mutable_copy_preserves_declared_ids_and_reinterns_names() {
    let source = parse("<!DOCTYPE r [<!ATTLIST item code ID #IMPLIED>]><r><item code='key'/></r>");
    let copy = Document::from_document(&source as &dyn Navigator).unwrap();
    assert_eq!(copy.element_by_id("key").unwrap().local_name(), "item");
    assert_eq!(declared_ids(&copy), declared_ids(&source));
    assert_eq!(
        copy.resolve(source.root_handle()).unwrap_err(),
        NodeAccessError::InvalidHandle
    );
    #[cfg(feature = "readonly-dom")]
    {
        let packed = ReadOnlyDocument::from_document(&source).unwrap();
        let copy = Document::from_document(&packed as &dyn Navigator).unwrap();
        assert_eq!(packed.element_by_id("key").unwrap().local_name(), "item");
        assert_eq!(copy.element_by_id("key").unwrap().local_name(), "item");
        assert_eq!(declared_ids(&copy), declared_ids(&packed));
        assert_eq!(
            copy.resolve(packed.root_handle()).unwrap_err(),
            NodeAccessError::InvalidHandle
        );
    }
}

#[test]
fn accepts_independent_string_inputs() {
    struct Lookup(&'static str);
    impl AsRef<str> for Lookup {
        fn as_ref(&self) -> &str {
            self.0
        }
    }
    let doc = parse("<r xml:id='key'/>");
    let root = doc.root();
    let owned = String::from("key");
    let expected = doc.document_element().unwrap().handle();
    assert_eq!(
        root.as_node().element_by_id("key").unwrap().handle(),
        expected
    );
    assert_eq!(
        root.as_node().element_by_id(&owned).unwrap().handle(),
        expected
    );
    assert_eq!(
        root.as_node().element_by_id(owned).unwrap().handle(),
        expected
    );
    assert_eq!(
        root.as_node()
            .element_by_id(Cow::Borrowed("key"))
            .unwrap()
            .handle(),
        expected
    );
    assert_eq!(
        root.as_node()
            .element_by_id(Cow::<str>::Owned(String::from("key")))
            .unwrap()
            .handle(),
        expected
    );
    assert_eq!(
        root.as_node()
            .element_by_id(Lookup("key"))
            .unwrap()
            .handle(),
        expected
    );
    let node = root.as_node().element_by_id(String::from("key")).unwrap();
    assert_eq!(node.local_name(), "r");
}

#[test]
fn dtd_attlist_declared_ids_populate_the_id_index() {
    // An internal-subset `<!ATTLIST ... ID>` declaration must populate the DOM id
    // index during parsing, so `element_by_id` (and XPath `id()`) resolve DTD-declared IDs
    // without any manual `declare_id_attribute` call.
    let doc = Document::parse(StringEventReader::from_str(r#"<!DOCTYPE root [<!ATTLIST item code ID #IMPLIED>]><root><item code="a1"/><item code="b2"/></root>"#))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let first = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let second = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    assert_eq!(
        doc.element_by_id("a1")
            .map(|element| element.as_node().handle()),
        Some(first)
    );
    assert_eq!(
        doc.element_by_id("b2")
            .map(|element| element.as_node().handle()),
        Some(second)
    );
    assert_eq!(
        doc.element_by_id("absent")
            .map(|element| element.as_node().handle()),
        None
    );
}

fn assert_scoped_id<S: Navigator + ?Sized>(root: NodeRef<'_, S>) {
    assert_eq!(root.element_by_id("chosen").unwrap().local_name(), "note");
    assert!(root.element_by_id("reference-only").is_none());
    assert!(root.element_by_id("wrong-prefix").is_none());
    assert_eq!(root.element_by_id("universal").unwrap().local_name(), "ref");
}

#[test]
fn dtd_ids_keep_their_declaring_element_scope_across_stores_and_copies() {
    use exemel::dom::{DocumentFilter, DocumentLoadOptions, DocumentOptions};
    use exemel::stream::adapters::StringEventReader;

    for xml in [
        r#"<!DOCTYPE root [
            <!ATTLIST note key ID #IMPLIED>
            <!ATTLIST ref key IDREF #IMPLIED>
        ]><root><ref key="chosen"/><ref key="reference-only"/>
        <note key="chosen"/><ref xml:id="universal"/><!-- removed --></root>"#,
        r#"<!DOCTYPE root [
            <!ATTLIST p:note p:key ID #IMPLIED>
            <!ATTLIST p:ref p:key IDREF #IMPLIED>
        ]><root xmlns:p="urn:ids" xmlns:q="urn:ids">
        <p:ref p:key="chosen"/><p:ref p:key="reference-only"/>
        <q:note p:key="wrong-prefix"/><p:note q:key="wrong-prefix"/>
        <p:note p:key="chosen"/><p:ref xml:id="universal"/><!-- removed --></root>"#,
    ] {
        let mut doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        assert_scoped_id(doc.root().as_node());
        let copied = doc.clone_deep().unwrap();
        assert_scoped_id(copied.root().as_node());
        assert_scoped_id(Document::from_document(&doc).unwrap().root().as_node());
        let axis = doc.namespace_axis_view().unwrap();
        assert_scoped_id(Document::from_document(&axis).unwrap().root().as_node());

        let mut appended = Document::new().unwrap();
        let copied_root = appended.append_document(&doc).unwrap();
        assert_scoped_id(appended.resolve(copied_root).unwrap());

        let options =
            DocumentLoadOptions::from(DocumentOptions::default().with_filter(DocumentFilter::XSD));
        let filtered =
            Document::parse_with_options(StringEventReader::from_str(xml), &options, None).unwrap();
        assert_scoped_id(filtered.root().as_node());
        assert!(!filtered.to_xml_string().unwrap().contains("removed"));

        #[cfg(feature = "readonly-dom")]
        {
            use exemel::dom::ReadOnlyDocument;
            let readonly = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            assert_scoped_id(readonly.root().as_node());
            assert_scoped_id(
                ReadOnlyDocument::from_document(&doc)
                    .unwrap()
                    .root()
                    .as_node(),
            );
            assert_scoped_id(Document::from_document(&readonly).unwrap().root().as_node());
            assert_scoped_id(
                ReadOnlyDocument::from_document(&readonly)
                    .unwrap()
                    .root()
                    .as_node(),
            );
        };

        let root = doc.document_element_handle().unwrap();
        doc.edit_element(root)
            .unwrap()
            .set_attribute("edited", "yes")
            .unwrap();
        for _ in 0..128 {
            assert_scoped_id(doc.root().as_node());
        }

        doc.declare_id_attribute(None, "key").unwrap();
        if !xml.contains("xmlns:p") {
            assert_eq!(doc.element_by_id("chosen").unwrap().local_name(), "ref");
        }
    }
}

// ---- the parse-time ID index and its invalidation --------------------------------------

/// A document whose `code` attribute is ID-typed by DTD declaration, so the ID values live in no
/// namespace and can be rewritten with the plain [`Document::set_attribute`].
fn dtd_id_document(body: &str) -> Document {
    let xml = format!(
        r"<!DOCTYPE r [<!ATTLIST a code ID #IMPLIED><!ATTLIST b code ID #IMPLIED>]><r>{body}</r>"
    );
    Document::parse(StringEventReader::from_str(&xml)).unwrap()
}

#[test]
fn follows_an_attribute_value_changed_after_parse() {
    // The ID index is built at parse time, so every route that can change what it should contain
    // has to invalidate it. Rewriting an ID attribute's value is the most direct: a stale index
    // would keep resolving the old value and would miss the new one entirely.
    let mut doc = dtd_id_document(r#"<a code="before"/>"#);
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        doc.element_by_id("before")
            .map(|element| element.as_node().handle()),
        Some(a)
    );

    doc.edit(a)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("code", "after")
        .unwrap();

    assert_eq!(
        doc.element_by_id("after")
            .map(|element| element.as_node().handle()),
        Some(a)
    );
    assert_eq!(
        doc.element_by_id("before")
            .map(|element| element.as_node().handle()),
        None
    );
}

#[test]
fn typed_value_edits_invalidate_parsed_and_repaired_id_indexes() {
    for (xml, declared) in [
        ("<r><a xml:id='a1'/><b xml:id='b1'/></r>", false),
        (
            "<!DOCTYPE r [<!ATTLIST a code ID #IMPLIED><!ATTLIST b code ID #IMPLIED>]><r><a code='a1'/><b code='b1'/></r>",
            false,
        ),
        ("<r><a code='a1'/><b code='b1'/></r>", true),
    ] {
        for attribute_view in [false, true] {
            for warm_index in [false, true] {
                let mut doc = parse(xml);
                if declared {
                    doc.declare_id_attribute(None, "code").unwrap();
                }
                let first = doc.element_by_id("a1").unwrap().handle();
                let second = doc.element_by_id("b1").unwrap().handle();
                let attr = doc
                    .resolve_element(first)
                    .unwrap()
                    .attributes()
                    .next()
                    .unwrap()
                    .handle();
                if warm_index {
                    doc.edit_element(first)
                        .unwrap()
                        .set_attribute("edited", "yes")
                        .unwrap();
                    for _ in 0..32 {
                        assert_eq!(doc.element_by_id("a1").unwrap().handle(), first);
                        assert_eq!(doc.element_by_id("b1").unwrap().handle(), second);
                    }
                }
                let revision = doc.revision();
                if attribute_view {
                    doc.edit(attr)
                        .unwrap()
                        .into_attribute()
                        .unwrap()
                        .set_value("z9")
                        .unwrap();
                } else {
                    doc.edit(attr).unwrap().set_value("z9").unwrap();
                }
                assert_eq!(doc.revision(), revision, "value edits are not structural");
                assert!(doc.element_by_id("a1").is_none());
                assert_eq!(doc.element_by_id("b1").unwrap().handle(), second);
                assert_eq!(doc.element_by_id("z9").unwrap().handle(), first);
                assert_eq!(
                    doc.resolve_element(second)
                        .unwrap()
                        .as_node()
                        .element_by_id("z9")
                        .unwrap()
                        .handle(),
                    first
                );
            }
        }
    }
}

#[test]
fn sees_an_element_added_after_parse() {
    // Insertion is the other direction: an element carrying an ID that did not exist when the
    // index was built must still resolve.
    let mut doc = dtd_id_document(r#"<a code="original"/>"#);
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let original = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let added = doc.create_element("a").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(added).unwrap();
    doc.edit(added)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("code", "fresh")
        .unwrap();

    assert_eq!(
        doc.element_by_id("fresh")
            .map(|element| element.as_node().handle()),
        Some(added)
    );
    assert_eq!(
        doc.element_by_id("original")
            .map(|element| element.as_node().handle()),
        Some(original)
    );
}

#[test]
fn sees_a_name_declared_id_typed_after_parse() {
    // `declare_id_attribute` widens the ID-typed name set without touching the tree, so the
    // `mutated` flag does not catch it and it must drop the index itself. Before the declaration
    // the attribute is an ordinary one and must not resolve.
    let mut doc = Document::parse(StringEventReader::from_str(r#"<r><a code="k1"/></r>"#)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        doc.element_by_id("k1")
            .map(|element| element.as_node().handle()),
        None
    );

    doc.declare_id_attribute(None, "code").unwrap();

    assert_eq!(
        doc.element_by_id("k1")
            .map(|element| element.as_node().handle()),
        Some(a)
    );
}

#[test]
fn ignores_a_removed_element() {
    let mut doc =
        Document::parse(StringEventReader::from_str(r#"<r><a xml:id="gone"/></r>"#)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        doc.element_by_id("gone")
            .map(|element| element.as_node().handle()),
        Some(a)
    );

    doc.edit(a).unwrap().detach().unwrap();

    assert_eq!(
        doc.element_by_id("gone")
            .map(|element| element.as_node().handle()),
        None
    );
}

#[test]
fn duplicate_ids_resolve_to_the_first_in_document_order() {
    // Malformed, but the index stores every bearer of a value and must still pick the earliest,
    // matching the one-shot scan.
    let doc = dtd_id_document(r#"<a code="dup"/><b code="dup"/>"#);
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let first = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        doc.element_by_id("dup")
            .map(|element| element.as_node().handle()),
        Some(first)
    );
}

#[test]
fn mutated_id_lookup_preserves_duplicate_order_and_context_root() {
    let mut doc = dtd_id_document(r#"<a code="dup"/><b code="dup"/>"#);
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let first = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let secondary =
        Document::parse(StringEventReader::from_str(r#"<secondary xml:id="dup"/>"#)).unwrap();
    let secondary_root = doc
        .append_document(&secondary)
        .map(DocumentHandle::as_node)
        .unwrap();
    let secondary_element = doc
        .resolve(secondary_root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let marker = doc
        .create_element("mutation")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(marker).unwrap();

    // Exercise both the initial scan and the repaired index.
    for _ in 0..16 {
        assert_eq!(
            doc.resolve(root)
                .unwrap()
                .element_by_id("dup")
                .map(|element| element.as_node().handle()),
            Some(first)
        );
    }
    assert_eq!(
        doc.resolve(secondary_element)
            .unwrap()
            .element_by_id("dup")
            .map(|element| element.as_node().handle()),
        Some(secondary_element)
    );
}

#[cfg(feature = "std")]
#[test]
fn repaired_id_indexes_initialize_and_are_reused_by_concurrent_readers() {
    use std::sync::Barrier;

    let mut doc =
        dtd_id_document("<a code='old' xml:id='dup'/><b code='retired'/><c code='newly-typed'/>");
    let primary = doc.document_element().unwrap().handle();
    let children: Vec<_> = doc
        .resolve_element(primary)
        .unwrap()
        .as_node()
        .child_elements()
        .map(ElementRef::handle)
        .collect();
    let secondary = parse(
        "<secondary><a code='secondary-old' xml:id='dup'/><b code='secondary-only'/></secondary>",
    );
    let secondary_root = doc.append_document(&secondary).unwrap();
    let secondary_first = doc
        .resolve(secondary_root)
        .unwrap()
        .child_elements()
        .next()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    doc.edit_element(primary)
        .unwrap()
        .append_element("mutation")
        .unwrap();
    doc.edit_element(children[1])
        .unwrap()
        .rename(None, None, "not_id_typed")
        .unwrap();
    doc.edit_element(children[2])
        .unwrap()
        .rename(None, None, "b")
        .unwrap();
    for (element, value) in [
        (children[0], "current"),
        (secondary_first, "secondary-current"),
    ] {
        let attribute = doc
            .resolve_element(element)
            .unwrap()
            .first_attribute()
            .unwrap()
            .handle();
        doc.edit(attribute).unwrap().set_value(value).unwrap();
    }

    let contexts = [
        doc.resolve_element(children[0]).unwrap().as_node(),
        doc.resolve_element(secondary_first).unwrap().as_node(),
    ];
    let queries = [
        "dup",
        "current",
        "secondary-current",
        "retired",
        "newly-typed",
        "secondary-only",
        "old",
        "secondary-old",
        "missing",
    ];
    // This oracle walks attributes directly without initializing either ID cache.
    let scan = |root: NodeRef<'_, Document>, id: &str| {
        root.root_of()
            .descendants_and_self()
            .filter_map(NodeRef::as_element)
            .find(|element| {
                element
                    .attribute_ns(Some("http://www.w3.org/XML/1998/namespace"), "id")
                    .as_deref()
                    == Some(id)
                    || (matches!(element.local_name(), "a" | "b")
                        && element.attribute("code").as_deref() == Some(id))
            })
            .map(ElementRef::handle)
    };
    assert_eq!(scan(contexts[0], "dup"), Some(children[0]));
    assert_eq!(scan(contexts[1], "dup"), Some(secondary_first));
    assert_eq!(scan(contexts[0], "retired"), None);
    assert_eq!(scan(contexts[0], "newly-typed"), Some(children[2]));
    let expected: Vec<_> = iter::once(contexts[0])
        .chain(contexts)
        .flat_map(|context| queries.map(|id| scan(context, id)))
        .collect();
    let barrier = Barrier::new(2);
    let doc = &doc;
    let observations = thread::scope(|scope| {
        let workers: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    [(); 2].map(|()| {
                        barrier.wait();
                        (0..32)
                            .map(|_| {
                                queries
                                    .map(|id| doc.element_by_id(id).map(ElementRef::handle))
                                    .into_iter()
                                    .chain(contexts.into_iter().flat_map(|context| {
                                        queries.map(|id| {
                                            context.element_by_id(id).map(ElementRef::handle)
                                        })
                                    }))
                                    .collect::<Vec<_>>()
                            })
                            .collect::<Vec<_>>()
                    })
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    for worker in observations {
        for (phase, rounds) in ["cold initialization", "warm reuse"]
            .into_iter()
            .zip(worker)
        {
            for actual in rounds {
                assert_eq!(actual, expected, "{phase}");
            }
        }
    }
}

#[test]
fn follows_an_attribute_renamed_to_an_id_typed_name() {
    // Renaming an attribute changes whether it is ID-typed without adding, moving or removing any
    // node, so it too has to drop the index.
    let mut doc = dtd_id_document(r#"<a other="k9"/>"#);
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let attr = doc.cursor_attributes(a).next().unwrap();
    assert_eq!(
        doc.element_by_id("k9")
            .map(|element| element.as_node().handle()),
        None
    );

    doc.edit(attr)
        .unwrap()
        .into_attribute()
        .unwrap()
        .rename(None, None, "code")
        .unwrap();

    assert_eq!(
        doc.element_by_id("k9")
            .map(|element| element.as_node().handle()),
        Some(a)
    );
}

#[test]
fn element_renames_invalidate_parsed_and_rebuilt_scoped_id_indexes() {
    for (tag, uri, prefix, other_prefix) in [
        ("item", None, None, None),
        ("p:item", Some("urn:n"), Some("p"), Some("q")),
    ] {
        let mut doc = parse(&format!(
            "<!DOCTYPE r [<!ATTLIST {tag} key ID #IMPLIED>]><r xmlns:p='urn:n' xmlns:q='urn:n'><{tag} key='target' xml:id='stable'/></r>"
        ));
        let item = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .handle();
        for _ in 0..2 {
            for _ in 0..10 {
                assert_eq!(doc.element_by_id("target").unwrap().handle(), item);
            }
            let (renamed_prefix, renamed_local) = if prefix.is_some() {
                (other_prefix, "item")
            } else {
                (None, "other")
            };
            doc.edit(item.as_node())
                .unwrap()
                .into_element()
                .unwrap()
                .rename(uri, renamed_prefix, renamed_local)
                .unwrap();
            for _ in 0..10 {
                assert!(doc.element_by_id("target").is_none());
                assert_eq!(doc.element_by_id("stable").unwrap().handle(), item);
            }
            doc.edit(item.as_node())
                .unwrap()
                .into_element()
                .unwrap()
                .rename(uri, prefix, "item")
                .unwrap();
        }
        assert_eq!(doc.element_by_id("target").unwrap().handle(), item);
    }
}

#[test]
fn append_document_carries_namespaced_global_id_declarations() {
    let mut source = parse(r#"<item xmlns:k="urn:k" k:key="a"/>"#);
    source.declare_id_attribute(Some("urn:k"), "key").unwrap();
    let mut host = Document::new().unwrap();
    let copied = host
        .append_document(&source)
        .map(DocumentHandle::as_node)
        .unwrap();
    let found = host.resolve(copied).unwrap().element_by_id("a").unwrap();
    assert_eq!(found.local_name(), "item");
    assert_eq!(found.as_node().parent().map(NodeRef::handle), Some(copied));
}
