use super::super::expanded_key::is_expanded_key;
use super::super::schema::expanded_key_compact;
use super::ContentChild;
use crate::dom::{Navigator, NodeRef};
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::mem;
use core::ops::Deref;

/// The child buffer is kept for reuse only while its keys total at most 16 KiB, so one huge
/// element does not pin its key storage for the rest of validation.
const MAX_RETAINED_KEY_BYTES: usize = 16 * 1024;

pub(super) struct ContentChildren<'a> {
    pool: Rc<RefCell<Vec<Vec<ContentChild<'a>>>>>,
    buffer: Vec<ContentChild<'a>>,
}

impl<'a> ContentChildren<'a> {
    pub(super) fn new<N: Navigator + ?Sized>(
        pool: Rc<RefCell<Vec<Vec<ContentChild<'a>>>>>,
        node: NodeRef<'a, N>,
        capacity: usize,
    ) -> Self {
        let mut buffer = pool.borrow_mut().pop().unwrap_or_default();
        buffer.reserve(capacity.saturating_sub(buffer.len()));
        let mut length = 0;
        for child in node.child_elements() {
            let local = child.local_name();
            let namespace = child.namespace_uri();
            let handle = child.as_node().handle();
            if let Some(previous) = buffer.get_mut(length) {
                // #[gamma::skip(cond.always_true, tag="equivalent", reason="Rebuilding an already equal expanded key produces the same key and cannot change child identity or ordering.")]
                if !is_expanded_key(&previous.2, namespace, local) {
                    previous.2 = expanded_key_compact(namespace, local);
                }
                previous.0 = handle;
                previous.1 = local;
            } else {
                buffer.push((handle, local, expanded_key_compact(namespace, local)));
            }
            length += 1;
        }
        buffer.truncate(length);
        Self { pool, buffer }
    }
}

impl<'a> Deref for ContentChildren<'a> {
    type Target = [ContentChild<'a>];

    fn deref(&self) -> &Self::Target {
        &self.buffer
    }
}

impl Drop for ContentChildren<'_> {
    fn drop(&mut self) {
        if self
            .buffer
            .iter()
            .try_fold(MAX_RETAINED_KEY_BYTES, |remaining, child| {
                remaining.checked_sub(child.2.len())
            })
            .is_none()
        {
            self.buffer.clear();
        }
        let mut pool = self.pool.borrow_mut();
        // #[gamma::skip(cond.negate, cond.always_false, cond.always_true, relational.eq_to_ne, literal.int_increment, tag="equivalent", reason="This guard controls only a bounded initial reservation; push grows the pool independently and no row contents depend on its capacity.")]
        if pool.capacity() == 0 {
            // #[gamma::skip(stmt.delete_call, literal.int_increment, literal.int_decrement, literal.int_to_zero, literal.int_to_one, tag="equivalent", reason="Reserving zero through five slots is only a bounded initial hint; the following push retains the identical child buffer.")]
            pool.reserve(4);
        }
        pool.push(mem::take(&mut self.buffer));
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn dec10_late_reused_child_rows_replace_diagnostic_local_names() {
        let document = Document::parse(StringEventReader::from_str(
            "<r><g><old/></g><g><new/></g></r>",
        ))
        .expect("instance");
        let groups: Vec<_> = document
            .document_element()
            .expect("root")
            .as_node()
            .child_elements()
            .collect();
        let pool = Rc::new(RefCell::new(Vec::new()));
        drop(ContentChildren::new(
            Rc::clone(&pool),
            groups[0].as_node(),
            1,
        ));
        let current = ContentChildren::new(pool, groups[1].as_node(), 1);
        assert_eq!(current[0].1, "new");
        assert_eq!(
            NodeRef::new(&document, current[0].0).local_name(),
            Some(current[0].1)
        );
        assert!(is_expanded_key(&current[0].2, None, current[0].1));
    }

    #[test]
    fn dec10_retained_child_keys_obey_the_byte_limit_exactly() {
        for bytes in [
            MAX_RETAINED_KEY_BYTES - 1,
            MAX_RETAINED_KEY_BYTES,
            MAX_RETAINED_KEY_BYTES + 1,
        ] {
            let common = "a".repeat(127);
            let local = "b".repeat(bytes - 127 * (common.len() + 1) - 1);
            let expected_key = format!("\u{1f}{local}");
            let source = format!("<r>{}<{local}/></r>", format!("<{common}/>").repeat(127));
            let document = Document::parse(StringEventReader::from_str(&source)).unwrap();
            let root = document.document_element().unwrap().as_node();
            let pool = Rc::new(RefCell::new(Vec::new()));
            let row = ContentChildren::new(Rc::clone(&pool), root, 128);
            assert_eq!(row[127].2.as_str(), expected_key);
            drop(row);
            let retained = pool.borrow();
            let expected = if bytes <= MAX_RETAINED_KEY_BYTES {
                128
            } else {
                0
            };
            assert_eq!(retained[0].len(), expected, "retained key bytes: {bytes}");
            if expected != 0 {
                assert_eq!(retained[0][127].2.as_str(), expected_key);
            }
        }
    }

    #[test]
    fn campaign_child_buffers_reserve_the_known_width_and_return_storage_to_the_pool() {
        let source = format!("<r>{}</r>", "<e/>".repeat(33));
        let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let node = doc.document_element().unwrap().as_node();
        let pool = Rc::new(RefCell::new(Vec::new()));
        let children = ContentChildren::new(Rc::clone(&pool), node, 33);
        assert_eq!(children.len(), 33);
        assert!(
            children.buffer.capacity() <= 49,
            "known-width rows must avoid geometric growth"
        );
        let allocation = children.buffer.as_ptr();
        drop(children);
        assert_eq!(pool.borrow().len(), 1);
        let reused = ContentChildren::new(Rc::clone(&pool), node, 33);
        assert_eq!(reused.len(), 33);
        assert_eq!(reused.buffer.as_ptr(), allocation);
    }

    #[test]
    fn nested_and_reused_rows_replace_namespace_keys_and_remove_stale_children() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:test'><g><a/><p:a/></g><g><p:a/><b/></g><g><a/></g><g/></r>",
        ))
        .unwrap();
        let groups: Vec<_> = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .collect();
        let pool = Rc::new(RefCell::new(Vec::new()));
        {
            let outer = ContentChildren::new(Rc::clone(&pool), groups[0].as_node(), 8);
            {
                let inner = ContentChildren::new(Rc::clone(&pool), groups[1].as_node(), 8);
                assert!(is_expanded_key(&inner[0].2, Some("urn:test"), "a"));
                assert!(is_expanded_key(&inner[1].2, None, "b"));
            };
            assert!(is_expanded_key(&outer[0].2, None, "a"));
            assert!(is_expanded_key(&outer[1].2, Some("urn:test"), "a"));
        };
        {
            let reused = ContentChildren::new(Rc::clone(&pool), groups[1].as_node(), 8);
            assert!(is_expanded_key(&reused[0].2, Some("urn:test"), "a"));
            assert!(is_expanded_key(&reused[1].2, None, "b"));
        };
        {
            let shorter = ContentChildren::new(Rc::clone(&pool), groups[2].as_node(), 8);
            assert_eq!(shorter.len(), 1);
            assert!(is_expanded_key(&shorter[0].2, None, "a"));
        };
        assert!(ContentChildren::new(Rc::clone(&pool), groups[3].as_node(), 8).is_empty());
        let restored = ContentChildren::new(pool, groups[0].as_node(), 8);
        assert_eq!(restored.len(), 2);
        assert!(is_expanded_key(&restored[1].2, Some("urn:test"), "a"));
    }

    #[test]
    fn oversized_keys_are_not_retained_after_their_group_finishes() {
        let namespace = format!("urn:{}", "n".repeat(20_000));
        let xml = format!("<r xmlns='{namespace}'><a/></r>");
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let pool = Rc::new(RefCell::new(Vec::new()));
        {
            let children = ContentChildren::new(
                Rc::clone(&pool),
                doc.document_element().unwrap().as_node(),
                8,
            );
            assert!(is_expanded_key(&children[0].2, Some(&namespace), "a"));
        };
        assert!(pool.borrow().iter().all(Vec::is_empty));
    }
}
