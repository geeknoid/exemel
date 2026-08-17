#![expect(
    clippy::unwrap_used,
    clippy::doc_markdown,
    clippy::assertions_on_result_states,
    reason = "test code"
)]
//! XPointer resolution through the XPath engine: `resolve_xpointer`, `try_resolve_xpointer`, and
//! full `xpointer(XPath)` narrowing for XInclude through caller-driven selection requests.

use crate::legacy_dom::LegacyNavigatorExt;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::Navigator;
use exemel::dom::NavigatorExt;
#[cfg(feature = "readonly-dom")]
use exemel::dom::NodeHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::NodeRef;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath;
use exemel::xpath::{Context, XPath, resolve_xpointer, string_range, try_resolve_xpointer};

#[test]
fn resolve_xpointer_filters_to_the_holder_subtree() {
    use exemel::xpath::{XPath, resolve_xpointer};
    let doc = Document::parse(StringEventReader::from_str(
        "<root><holder><x/></holder><outside/></root>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let holder = XPath::compile("//holder")
        .unwrap()
        .select_nodes(NavigatorExt::node(&doc, root).expect("retained source node"))
        .unwrap()
        .remove(0);

    // The holder element itself lies inside its own subtree and is kept.
    assert_eq!(
        resolve_xpointer(
            NavigatorExt::node(&doc, holder).expect("retained source position"),
            "self::node()"
        )
        .unwrap(),
        vec![holder]
    );
    // A descendant selected relative to the holder is kept.
    assert_eq!(
        resolve_xpointer(
            NavigatorExt::node(&doc, holder).expect("retained source position"),
            "child::x"
        )
        .unwrap()
        .len(),
        1
    );
    // An absolute expression reaching a sibling outside the holder is filtered out entirely.
    assert!(
        resolve_xpointer(
            NavigatorExt::node(&doc, holder).expect("retained source position"),
            "//outside"
        )
        .is_none()
    );
}

#[test]
fn fallible_xpointer_preserves_errors_and_filters_to_the_holder() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root><holder xmlns:p='urn:items'><p:item/></holder><outside/></root>",
    ))
    .unwrap();
    let holder = doc
        .child_elements(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        try_resolve_xpointer(
            NavigatorExt::node(&doc, holder).expect("retained source position"),
            "self::node()"
        )
        .unwrap(),
        Some(vec![holder])
    );
    assert!(
        try_resolve_xpointer(
            NavigatorExt::node(&doc, holder).expect("retained source position"),
            "//outside"
        )
        .unwrap()
        .is_none()
    );
    assert!(
        try_resolve_xpointer(
            NavigatorExt::node(&doc, holder).expect("retained source position"),
            "missing"
        )
        .unwrap()
        .is_none()
    );
    for expression in ["[", "$missing", "42"] {
        assert!(
            try_resolve_xpointer(
                NavigatorExt::node(&doc, holder).expect("retained source position"),
                expression
            )
            .is_err()
        );
        assert!(
            xpath::resolve_xpointer(
                NavigatorExt::node(&doc, holder).expect("retained source position"),
                expression
            )
            .is_none()
        );
    }
    let context = Context::new().with_namespace("i", "urn:items");
    let query = XPath::compile("i:item").unwrap();
    assert_eq!(
        query
            .try_resolve_xpointer_with(
                NavigatorExt::node(&doc, holder).expect("retained source node"),
                &context
            )
            .unwrap()
            .unwrap()
            .len(),
        1
    );
    assert!(
        XPath::compile("$missing")
            .unwrap()
            .try_resolve_xpointer(NavigatorExt::node(&doc, holder).expect("retained source node"))
            .is_err()
    );
}

#[test]
fn compiled_xpointer_is_reused_across_holders() {
    use exemel::xpath::XPath;

    let doc = Document::parse(StringEventReader::from_str(
        "<root><a><item/><item/></a><b><item/></b></root>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut holders = doc.cursor_children(root);
    let a = holders.next().unwrap();
    let b = holders.next().unwrap();
    let items = XPath::compile("//item").unwrap();

    assert_eq!(
        items
            .resolve_xpointer(NavigatorExt::node(&doc, a).expect("retained source node"))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        items
            .resolve_xpointer(NavigatorExt::node(&doc, b).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        items.resolve_xpointer(NavigatorExt::node(&doc, a).expect("retained source node")),
        resolve_xpointer(
            NavigatorExt::node(&doc, a).expect("retained source position"),
            "//item"
        )
    );
    assert_eq!(
        XPath::compile("self::node()")
            .unwrap()
            .resolve_xpointer(NavigatorExt::node(&doc, a).expect("retained source node")),
        Some(vec![a])
    );
    assert!(
        XPath::compile("//item")
            .unwrap()
            .resolve_xpointer(NavigatorExt::node(&doc, root).expect("retained source node"))
            .is_some()
    );
    assert!(
        XPath::compile("//missing")
            .unwrap()
            .resolve_xpointer(NavigatorExt::node(&doc, a).expect("retained source node"))
            .is_none()
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn resolve_xpointer_accepts_read_only_navigator() {
    type XPointerSelector =
        dyn for<'a> Fn(NodeRef<'a, dyn Navigator + 'static>, &str) -> Option<Vec<NodeHandle>>;

    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<root><holder><x/></holder><outside/></root>",
    ))
    .unwrap();
    let holder = doc
        .cursor_children(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .next()
        .unwrap();
    let child = doc.cursor_children(holder).next().unwrap();
    let select: &XPointerSelector = &|holder, expression| resolve_xpointer(holder, expression);
    let navigator: &(dyn Navigator + 'static) = &doc;
    let holder_view = NavigatorExt::node(navigator, holder).unwrap();

    assert_eq!(select(holder_view, "child::x"), Some(vec![child]));
    assert_eq!(select(holder_view, "self::node()"), Some(vec![holder]));
    assert_eq!(select(holder_view, "//outside"), None);
    assert_eq!(
        XPath::compile("child::x")
            .unwrap()
            .resolve_xpointer(NavigatorExt::node(&doc, holder).expect("retained source node")),
        Some(vec![child])
    );
}

#[test]
fn public_string_inputs_accept_owned_and_borrowed_strings() {
    let doc = Document::parse(StringEventReader::from_str("<p>hello world</p>")).unwrap();
    let holder = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let needle = String::from("hello");
    assert_eq!(
        string_range(
            NavigatorExt::node(&doc, holder).expect("retained source position"),
            &needle,
            None,
            None
        )
        .len(),
        1
    );
    assert_eq!(
        string_range(
            NavigatorExt::node(&doc, holder).expect("retained source position"),
            needle,
            None,
            None
        )
        .len(),
        1
    );
}

#[test]
fn xpointer_accepts_string_wrappers_and_typed_callback_adapters() {
    use exemel::stream::adapters::StringEventReader;

    use exemel::dom::{Navigator, NodeHandle, NodeRef};
    use exemel::xpath::resolve_xpointer;
    struct Expression(String);
    impl AsRef<str> for Expression {
        fn as_ref(&self) -> &str {
            &self.0
        }
    }
    let doc = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
    let holder = doc.document_element().unwrap().as_node();
    assert_eq!(
        resolve_xpointer(holder, Expression("item".into()))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        resolve_xpointer(holder, String::from("item"))
            .unwrap()
            .len(),
        1
    );
    let callback: fn(NodeRef<'_, dyn Navigator>, &str) -> Option<Vec<NodeHandle>> =
        |holder, expression| resolve_xpointer(holder, expression);
    let source: &dyn Navigator = &doc;
    let holder = NavigatorExt::node(source, holder.handle()).unwrap();
    assert_eq!(callback(holder, "item").unwrap().len(), 1);
}

#[test]
fn try_resolve_xpointer_isolates_predicates_from_host_ancestors_and_ids() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<host xmlns:h="urn:host"><secret xml:id="sec">top-secret</secret><holder><item>ok</item></holder></host>"#,
    ))
    .unwrap();
    let root = doc.document_element().unwrap();
    let holder = root
        .as_node()
        .child_elements()
        .find(|el| el.local_name() == "holder")
        .unwrap()
        .as_node();

    for exfil in [
        "//item[starts-with(/host/secret, 'top')]",
        "//item[ancestor::host]",
        "//item[id('sec') = 'top-secret']",
        "//item[namespace::h]",
    ] {
        assert_eq!(
            try_resolve_xpointer(holder, exfil).unwrap(),
            None,
            "predicate must not observe host document: {exfil}"
        );
    }

    assert_eq!(
        try_resolve_xpointer(holder, "/item")
            .unwrap()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        try_resolve_xpointer(holder, "//item")
            .unwrap()
            .unwrap()
            .len(),
        1
    );
    // The implicit `xml` namespace node has no parent element inside `holder`, so the subtree
    // membership filter discards it.
    assert_eq!(
        try_resolve_xpointer(holder, "namespace::xml").unwrap(),
        None
    );
}
