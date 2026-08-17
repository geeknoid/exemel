//! The attributes an identity field reads, copied out of a start-element event.

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

struct Captured {
    ns: Option<Range<usize>>,
    local: Range<usize>,
    value: Range<usize>,
}

/// Names and values held in one text buffer that a frame reuses across elements.
pub(super) struct CapturedAttributes {
    text: String,
    attributes: Vec<Captured>,
}

impl CapturedAttributes {
    pub(super) const fn new() -> Self {
        Self {
            text: String::new(),
            attributes: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, ns: Option<&str>, local: &str, value: &str) {
        let ns = ns.map(|ns| self.append(ns));
        let local = self.append(local);
        let value = self.append(value);
        self.attributes.push(Captured { ns, local, value });
    }

    fn append(&mut self, text: &str) -> Range<usize> {
        let start = self.text.len();
        self.text.push_str(text);
        start..self.text.len()
    }

    /// Each captured `(namespace, local name, value)`, in event order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Option<&str>, &str, &str)> {
        self.attributes.iter().map(|attribute| {
            (
                attribute.ns.clone().map(|ns| &self.text[ns]),
                &self.text[attribute.local.clone()],
                &self.text[attribute.value.clone()],
            )
        })
    }

    /// Forget the captured attributes, freeing the text buffer when it grew above `retained`.
    pub(super) fn clear(&mut self, retained: usize) {
        if self.text.capacity() > retained {
            self.text = String::new();
        } else {
            self.text.clear();
        }
        self.attributes.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn captured_attributes_keep_event_order_and_release_large_buffers() {
        let mut captured = CapturedAttributes::new();
        captured.push(None, "code", "c1");
        captured.push(Some("urn:x"), "kind", "");
        assert_eq!(
            captured.iter().collect::<Vec<_>>(),
            vec![(None, "code", "c1"), (Some("urn:x"), "kind", "")]
        );
        let retained = captured.text.capacity();
        captured.clear(retained);
        assert_eq!(captured.iter().count(), 0);
        assert!(
            captured.text.is_empty(),
            "reused text does not retain prior values"
        );
        assert!(captured.text.capacity() > 0, "a small buffer is kept");
        captured.push(None, "long", &"v".repeat(100));
        captured.clear(64);
        assert_eq!(captured.text.capacity(), 0, "a large buffer is freed");
    }
}
