#![expect(
    clippy::panic,
    clippy::expect_used,
    reason = "integration test support"
)]

use crate::support::doc;
use exemel::dom::Document;
use std::thread;

const SMALL_STACK: usize = 1 << 20;

/// Run `f` on a thread with a 1 MiB stack, panicking if it aborts or panics.
pub(crate) fn on_small_stack<T: Send + 'static>(
    name: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    thread::Builder::new()
        .stack_size(SMALL_STACK)
        .name(name.into())
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|_| panic!("{name} did not survive a {SMALL_STACK}-byte stack"))
}

pub(crate) fn build_chain(head: &str, tail: &str, n: usize) -> String {
    let mut s = String::with_capacity(head.len() + tail.len() * n);
    s.push_str(head);
    for _ in 0..n {
        s.push_str(tail);
    }
    s
}

/// `width` sibling `<a>` elements under one root, each with a single child.
pub(crate) fn sibling_document(width: usize) -> Document {
    let mut xml = String::from("<r>");
    for _ in 0..width {
        xml.push_str("<a><b/></a>");
    }
    xml.push_str("</r>");
    doc(&xml)
}

/// A single chain of `depth` nested elements. Every node has a non-empty descendant axis, which is
/// what makes a nested predicate actually recurse rather than short-circuit on an empty inner set.
pub(crate) fn chain_document(depth: usize) -> Document {
    let mut xml = String::with_capacity(depth * 8);
    for _ in 0..depth {
        xml.push_str("<a>");
    }
    for _ in 0..depth {
        xml.push_str("</a>");
    }
    doc(&xml)
}
