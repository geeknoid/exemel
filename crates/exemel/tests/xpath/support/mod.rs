#![expect(clippy::unwrap_used, reason = "test code")]
#![cfg_attr(
    feature = "readonly-dom",
    expect(
        clippy::panic,
        reason = "read-only test fixture requires a root element"
    )
)]
//! Helpers shared by the `xpath` integration tests.

#[cfg(feature = "readonly-dom")]
use crate::legacy_dom::LegacyNavigator;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, NodeHandle};
#[cfg(feature = "readonly-dom")]
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Value, XPath};

pub(crate) fn doc(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}

pub(crate) fn root(d: &Document) -> NodeHandle {
    d.root_handle().as_node()
}

pub(crate) fn elem(d: &Document) -> NodeHandle {
    d.document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap()
}

pub(crate) fn value(d: &Document, expr: &str) -> Value {
    XPath::compile(expr)
        .unwrap()
        .evaluate(NavigatorExt::node(d, root(d)).expect("retained source node"))
        .unwrap()
}

pub(crate) fn nodes(d: &Document, expr: &str) -> Vec<NodeHandle> {
    XPath::compile(expr)
        .unwrap()
        .select_nodes(NavigatorExt::node(d, root(d)).expect("retained source node"))
        .unwrap()
}

pub(crate) fn count(d: &Document, expr: &str) -> usize {
    nodes(d, expr).len()
}

pub(crate) fn string(d: &Document, expr: &str) -> String {
    XPath::compile(expr)
        .unwrap()
        .evaluate_string(NavigatorExt::node(d, root(d)).expect("retained source node"))
        .unwrap()
}

pub(crate) fn number(d: &Document, expr: &str) -> f64 {
    value(d, expr).to_number(d)
}

pub(crate) fn boolean(d: &Document, expr: &str) -> bool {
    value(d, expr).to_boolean()
}

/// The document element of a read-only store, found via the `Navigator` cursor API.
#[cfg(feature = "readonly-dom")]
pub(crate) fn ro_document_element(ro: &ReadOnlyDocument) -> NodeHandle {
    let mut c = ro.cursor_first_child(ro.root_handle().as_node());
    while let Some(n) = c {
        if ro.kind(n) == NodeKind::Element {
            return n;
        }
        c = ro.cursor_next_sibling(n);
    }
    panic!("no document element")
}
