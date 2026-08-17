use super::pending::{Attributes, Pending};
use super::wide_tag::{WIDE_ATTRIBUTES, WideTag};
use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::mem;

pub(super) enum PendingSlot {
    Empty(Attributes),
    Tag(Pending),
    /// A tag with at least [`WIDE_ATTRIBUTES`] attributes. The box keeps the slot, and so the
    /// writer, as small as it is without the index.
    Wide(Box<WideTag>),
}

impl PendingSlot {
    pub(super) fn new() -> Self {
        Self::Empty(Vec::new())
    }

    pub(super) fn is_none(&self) -> bool {
        matches!(self, Self::Empty(_))
    }

    pub(super) fn as_ref(&self) -> Option<&Pending> {
        match self {
            Self::Tag(tag) => Some(tag),
            Self::Wide(wide) => Some(&wide.tag),
            Self::Empty(_) => None,
        }
    }

    /// Set the value of the pending tag's first attribute named `name`, or append the attribute.
    ///
    /// A `key` replaces the expanded-name key of an existing attribute. Without one, an existing
    /// attribute keeps its key.
    #[expect(
        clippy::inline_always,
        reason = "keeps the scan of a narrow tag as cheap as a scan without the index"
    )]
    #[inline(always)]
    pub(super) fn set_attribute(&mut self, name: &str, value: &str, key: Option<&str>) {
        if let Self::Tag(tag) = self {
            if let Some(existing) = tag.attrs.iter_mut().find(|(n, _, _)| n == name) {
                existing.1 = value.into();
                if let Some(key) = key {
                    existing.2 = Some(key.into());
                }
            } else if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Forcing the spare-capacity shortcut false only calls push_growing instead of appending inline. Reachable narrow-tag storage has capacity at most 16 (initial growth or cleared/shrunk recycling), so every original spare-capacity case also has len<16 and takes push_growing's identical append/None branch. Full-capacity cases are unchanged; only one fixed helper call is added, without allocation or charging.")]

            // #[gamma::skip(relational.lt_to_gt, tag = "equivalent", reason = "Vec length never exceeds capacity, so the changed > guard always calls push_growing. Every production narrow tag has capacity at most WIDE_ATTRIBUTES: initial growth reaches 16, widening happens on its next full push, and finish_start_element clears recycled storage before recycle shrinks it to 16. Thus every bypassed spare-capacity push also satisfies len<16 in push_growing and performs the identical append without widening, allocation or charging. Added work is one fixed helper call per such push.")]
            tag.attrs.len() < tag.attrs.capacity() {
                tag.attrs
                    .push((name.into(), value.into(), key.map(Into::into)));
            } else if let Some(wide) = push_growing(tag, name, value, key) {
                // Only a push that grows the storage can make the tag wide, so the check costs
                // nothing on the other pushes.
                *self = Self::Wide(wide);
            }
        } else if let Self::Wide(wide) = self {
            wide.set(name, value, key);
        }
    }

    pub(super) fn element_uses_prefix(&self, prefix: &str) -> bool {
        match self {
            Self::Empty(_) => false,
            Self::Tag(p) => {
                let uses = |n: &str| n.split_once(':').map(|(pfx, _)| pfx) == Some(prefix);
                uses(&p.name) || p.attrs.iter().any(|(n, _, _)| uses(n))
            }
            Self::Wide(wide) => wide.element_uses_prefix(prefix),
        }
    }

    #[cfg(test)]
    pub(super) fn pending_namespace_uri(&self, prefix: Option<&str>) -> Option<&str> {
        match self {
            Self::Empty(_) => None,
            Self::Tag(p) => p.attrs.iter().find_map(|(name, value, _)| {
                let matches = match prefix {
                    Some(prefix) => name.strip_prefix("xmlns:") == Some(prefix),
                    None => name == "xmlns",
                };
                matches.then_some(value.as_str())
            }),
            Self::Wide(wide) => wide.pending_namespace_uri(prefix),
        }
    }

    pub(super) fn set_attribute_ns(
        &mut self,
        name: &str,
        value: &str,
        key: &str,
    ) -> (Option<CompactString>, usize) {
        match self {
            Self::Empty(_) => (None, 0),
            Self::Wide(wide) => wide.set_ns(name, value, key),
            Self::Tag(p) => {
                if let Some(idx) = p
                    .attrs
                    .iter()
                    .position(|(_, _, k)| k.as_deref() == Some(key))
                {
                    let old_name = mem::replace(&mut p.attrs[idx].0, name.into());
                    p.attrs[idx].1 = value.into();
                    let old_prefix = (old_name != name)
                        .then(|| {
                            old_name
                                .split_once(':')
                                .map(|(prefix, _)| CompactString::from(prefix))
                        })
                        .flatten();
                    let old_prefix_is_unused = old_prefix.as_deref().is_some_and(|old_prefix| {
                        p.name.split_once(':').map(|(prefix, _)| prefix) != Some(old_prefix)
                            && !p.attrs.iter().any(|(n, _, _)| {
                                n.split_once(':').map(|(prefix, _)| prefix) == Some(old_prefix)
                            })
                    });
                    if old_prefix_is_unused {
                        let dropped = old_prefix.unwrap_or_default();
                        let decl = format!("xmlns:{dropped}");
                        p.attrs.retain(|(n, _, _)| *n != decl);
                        return (Some(dropped), 0);
                    }
                    (None, 0)
                } else {
                    self.set_attribute(name, value, Some(key));
                    (None, 0)
                }
            }
        }
    }

    pub(super) fn take(&mut self) -> Option<Pending> {
        match mem::replace(self, Self::new()) {
            Self::Tag(tag) => Some(tag),
            Self::Wide(wide) => Some(wide.tag),
            empty @ Self::Empty(_) => {
                *self = empty;
                None
            }
        }
    }

    pub(super) fn start(&mut self, name: &str) {
        let Self::Empty(attrs) = self else {
            unreachable!("a new start tag requires committing the previous tag");
        };
        let tag = Pending {
            name: name.into(),
            attrs: mem::take(attrs),
        };
        // The slot now holds the empty vector `mem::take` left, which owns no memory, so forgetting
        // it skips the slot's drop glue.
        mem::forget(mem::replace(self, Self::Tag(tag)));
    }

    pub(super) fn recycle(&mut self, mut attrs: Attributes) {
        if let Self::Empty(storage) = self {
            // A narrow tag widens only when its storage grows, so storage from a wide tag would
            // keep the next tags narrow.
            if
            // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag="equivalent", reason="Vec::shrink_to(WIDE_ATTRIBUTES) is a no-op when current capacity is at or below that bound, so the extra admitted calls change neither storage nor attributes.")]
            attrs.capacity() > WIDE_ATTRIBUTES {
                attrs.shrink_to(WIDE_ATTRIBUTES);
            }
            *storage = attrs;
        }
    }
}

/// Append an attribute to a narrow tag whose storage is full.
/// A tag that already has [`WIDE_ATTRIBUTES`] attributes moves into the returned wide tag instead.
#[cold]
#[inline(never)]
fn push_growing(
    tag: &mut Pending,
    name: &str,
    value: &str,
    key: Option<&str>,
) -> Option<Box<WideTag>> {
    if tag.attrs.len() < WIDE_ATTRIBUTES {
        tag.attrs
            .push((name.into(), value.into(), key.map(Into::into)));
        return None;
    }
    let mut wide = Box::new(WideTag::new(mem::take(tag)));
    wide.set(name, value, key);
    Some(wide)
}

#[cfg(test)]
mod tests {
    use super::{PendingSlot, WIDE_ATTRIBUTES};
    use alloc::format;
    use alloc::vec;

    #[test]
    fn interrupted_campaign_pending_storage_reuses_narrow_buffers_and_widens_before_unbounded_scans()
     {
        let mut slot = PendingSlot::new();
        slot.start("first");
        slot.set_attribute("a", "1", Some("{urn:a}a"));
        let mut attrs = slot.take().expect("pending tag").attrs;
        assert_eq!(attrs[0].2.as_deref(), Some("{urn:a}a"));
        attrs.clear();
        let allocation = attrs.as_ptr();
        slot.recycle(attrs);
        slot.start("second");
        assert_eq!(
            slot.as_ref().expect("recycled tag").attrs.as_ptr(),
            allocation
        );
        for index in 0..=WIDE_ATTRIBUTES {
            slot.set_attribute(&format!("a{index}"), "v", Some("{urn:a}key"));
        }
        assert!(matches!(slot, PendingSlot::Wide(_)));
        assert_eq!(
            slot.as_ref()
                .expect("wide tag")
                .attrs
                .last()
                .expect("last attribute")
                .2
                .as_deref(),
            Some("{urn:a}key")
        );
    }

    #[test]
    #[should_panic(expected = "a new start tag requires committing the previous tag")]
    fn starting_a_tag_over_a_pending_tag_panics() {
        let mut slot = PendingSlot::new();
        slot.start("a");
        slot.start("b");
    }

    #[test]
    fn recycling_into_a_pending_tag_keeps_the_tag() {
        let mut slot = PendingSlot::new();
        slot.start("a");
        slot.set_attribute("x", "1", None);
        slot.recycle(vec![("y".into(), "2".into(), None)]);
        let tag = slot.take().expect("the pending tag");
        assert_eq!(tag.name, "a");
        assert_eq!(tag.attrs.len(), 1);
        assert_eq!(tag.attrs[0].0, "x");
        assert!(slot.take().is_none());
    }

    #[test]
    fn narrow_set_attribute_ns_reports_zero_probe_work_across_all_paths() {
        let mut slot = PendingSlot::new();
        slot.start("p:elem");
        assert_eq!(slot.set_attribute_ns("a:x", "1", "{urn:a}x"), (None, 0));
        slot.set_attribute("xmlns:a", "urn:a", None);
        assert_eq!(
            slot.set_attribute_ns("b:x", "2", "{urn:a}x"),
            (Some("a".into()), 0)
        );
        assert_eq!(slot.set_attribute_ns("b:x", "3", "{urn:a}x"), (None, 0));
    }
}
