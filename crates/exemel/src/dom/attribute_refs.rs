use core::iter::FusedIterator;

use super::node_index::NodeIndex;
use super::{AttributeRef, Navigator, NodeRef, NodeSource};

#[derive(Debug)]
pub(super) struct AttributeRefs<'a, S: Navigator + ?Sized> {
    source: &'a S,
    next: Option<NodeIndex>,
    pending_owner: Option<NodeIndex>,
    /// The attributes left to yield, known when the store checked every name it holds, so that
    /// each linked attribute is yielded.
    remaining: Option<usize>,
}

impl<'a, S: Navigator + ?Sized> AttributeRefs<'a, S> {
    pub(super) fn new(node: NodeRef<'a, S>) -> Self {
        let source = node.document();
        let checked = source.storage_has_checked_names();
        let remaining = checked.then(|| source.storage_attribute_count(node.position()));
        Self {
            source,
            next: None,
            pending_owner: (remaining != Some(0)).then_some(node.local_index()),
            remaining,
        }
    }
}

/// Convert a stored attribute link, trusting the links of a store that checked its names.
#[inline]
// #[gamma::skip(cond.always_true, cond.always_false, cond.negate, parameter.default_shadow, tag="equivalent", reason="Both constructors return the same NodeIndex for admitted attribute positions; the trusted constructor merely elides redundant bounds checks. source_position contains a reference without Default, so checked is the only default-shadow parameter in this helper.")]
fn link<S: Navigator + ?Sized>(source_position: (&S, usize), checked: bool) -> NodeIndex {
    let (source, position) = source_position;
    if checked {
        NodeRef::from_trusted_position(source, position)
    } else {
        NodeRef::from_position(source, position)
    }
    .local_index()
}

impl<'a, S: Navigator + ?Sized> Iterator for AttributeRefs<'a, S> {
    type Item = AttributeRef<'a, S>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let checked =
        // #[gamma::skip(option.is_some_to_is_none, tag = "equivalent", reason = "This Boolean only selects NodeRef::from_trusted_position versus from_position")]
        self.remaining.is_some();
        if let Some(owner) = self.pending_owner.take() {
            self.next = self
                .source
                .storage_first_attribute(owner.get() as usize)
                .map(|position| {
                    link(
                        (self.source, position),
                        // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "This Boolean only selects NodeRef::from_trusted_position versus from_position; both validate storage positions to the identical index.")]
                        checked,
                    )
                });
        }
        while let Some(index) = self.next {
            self.next = self
                .source
                .storage_next_attribute(index.get() as usize)
                .map(|position| {
                    link(
                        (self.source, position),
                        // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "This Boolean only selects NodeRef::from_trusted_position versus from_position")]
                        checked,
                    )
                });
            if let Some(attribute) = NodeRef::from_index(self.source, index).as_attribute() {
                if let Some(remaining) = &mut self.remaining {
                    *remaining -= 1;
                }
                return Some(attribute);
            }
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self.remaining {
            Some(remaining) => (remaining, Some(remaining)),
            None => (
                0,
                (self.pending_owner.is_none() && self.next.is_none()).then_some(0),
            ),
        }
    }

    fn count(self) -> usize {
        match self.remaining {
            Some(remaining) => remaining,
            None => self.fold(0, |count, _| count + 1),
        }
    }
}

impl<S: Navigator + ?Sized> FusedIterator for AttributeRefs<'_, S> {}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::Document;

    #[test]
    fn unknown_attribute_counts_have_conservative_hints_and_become_exact_at_exhaustion() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r first='1' second='2'/>",
        ))
        .expect("document");
        let root = document.document_element().expect("root").as_node();
        let mut attributes = AttributeRefs::new(root);
        attributes.remaining = None;
        assert_eq!(attributes.size_hint(), (0, None));
        assert_eq!(attributes.next().expect("first").value(), "1");
        assert_eq!(attributes.size_hint(), (0, None));
        assert_eq!(attributes.next().expect("second").value(), "2");
        assert_eq!(attributes.size_hint(), (0, Some(0)));
        assert!(attributes.next().is_none());
        assert_eq!(attributes.count(), 0);
        assert_eq!(AttributeRefs::new(root).count(), 2);
    }

    #[test]
    fn counting_an_unindexed_attribute_tail_matches_the_yielded_values() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r first='1' second='2' third='3'/>",
        ))
        .expect("document");
        let root = document.document_element().expect("root").as_node();
        let mut attributes = AttributeRefs::new(root);
        attributes.remaining = None;
        assert_eq!(attributes.next().expect("first").value(), "1");
        assert_eq!(attributes.count(), 2);
    }
}
