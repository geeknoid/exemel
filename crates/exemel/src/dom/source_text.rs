use super::NodeSource;
use crate::NodeKind;
use alloc::{borrow::Cow, string::String, vec::Vec};

pub(super) fn string_value<S: NodeSource + ?Sized>(source: &S, root: usize) -> Cow<'_, str> {
    let Some(first) = source.storage_first_child(root) else {
        return Cow::Borrowed("");
    };
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Native Document and ReadOnlyDocument are the only callers; the complete text walk yields the same single text value as the borrowing shortcut.")]
    source.storage_next_sibling(first).is_none()
        && matches!(source.storage_kind(first), NodeKind::Text | NodeKind::CData)
    {
        return source.storage_string_value(first);
    }
    let mut stack = Vec::new();
    let mut next = Some(first);
    let mut value = Cow::Borrowed("");
    while let Some(node) = next {
        if let Some(sibling) = source.storage_next_sibling(node) {
            stack.push(sibling);
        }
        if matches!(source.storage_kind(node), NodeKind::Text | NodeKind::CData) {
            let text = source.storage_string_value(node);
            if !text.is_empty() {
                if value.is_empty() {
                    value = text;
                } else {
                    match &mut value {
                        Cow::Borrowed(first) => {
                            let mut joined = String::with_capacity(first.len() + text.len());
                            joined.push_str(first);
                            joined.push_str(&text);
                            value = Cow::Owned(joined);
                        }
                        Cow::Owned(joined) => joined.push_str(&text),
                    }
                }
            }
        }
        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, text collection grows without bound.")]
        next = source.storage_first_child(node).or_else(|| stack.pop());
    }
    value
}

#[inline(always)]
#[expect(
    clippy::inline_always,
    reason = "keep traversal callbacks visible to optimization"
)]
#[cfg(feature = "readwrite-dom")]
pub(super) fn for_each_descendant<S: NodeSource + ?Sized>(
    source: &S,
    root: usize,
    visit: &mut (impl FnMut(usize) + ?Sized),
) {
    let Some(mut node) = source.storage_first_child(root) else {
        return;
    };
    loop {
        visit(node);
        if let Some(child) = source.storage_first_child(node) {
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Dec13 5b10e31d3834: The descendant walker must advance to the child or sibling before visiting again.")]
            node = child;
            continue;
        }

        loop {
            if let Some(sibling) = source.storage_next_sibling(node) {
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Dec13 5a9019c4d903: The descendant walker must advance to the child or sibling before visiting again.")]
                node = sibling;
                break;
            }
            match source.storage_parent(node) {
                Some(parent) if parent != root => node = parent,
                _ => return,
            }
        }
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::borrow::Cow;

    #[test]
    fn node_text_excludes_container_nodes() {
        let document =
            Document::parse(StringEventReader::from_str("<r>text</r>")).expect("valid XML");
        assert_eq!(
            document
                .document_element()
                .expect("root element")
                .as_node()
                .node_text(),
            None
        );
    }

    #[test]
    fn text_walks_preserve_borrowing_and_skip_non_text_nodes() {
        let document = Document::parse(StringEventReader::from_str(
            "<r><inner>ab<!--ignored--></inner><![CDATA[cde]]><?pi ignored?>fg</r>",
        ))
        .expect("valid XML");
        let root = document.document_element().expect("root element");
        let value = root.as_node().string_value();
        assert_eq!(value, "abcdefg");
        assert!(matches!(value, Cow::Owned(ref text) if text.capacity() == 10));
        let direct = root.direct_text();
        assert_eq!(direct, "cdefg");
        assert!(matches!(direct, Cow::Owned(ref text) if text.capacity() == 5));
        let inner = root
            .as_node()
            .child_elements()
            .next()
            .expect("inner element");
        assert!(matches!(
            inner.as_node().string_value(),
            Cow::Borrowed("ab")
        ));
        assert!(matches!(inner.direct_text(), Cow::Borrowed("ab")));
    }
}
