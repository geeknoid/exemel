use alloc::vec::Vec;

use super::context::{Frame, XmlBaseCache};
use crate::Atom;

#[derive(Debug, Default)]
pub(super) struct ContextScratch {
    pub(super) namespaces: Vec<Option<Atom>>,
    pub(super) attributes: Vec<(Option<Atom>, Atom)>,
    pub(super) frame: Option<Frame>,
}

impl ContextScratch {
    pub(super) fn recycle(&mut self, mut frame: Frame) {
        frame.attributes.clear();
        frame.xml_base_cache = XmlBaseCache::Uncomputed;
        frame.size = 0;
        self.frame = Some(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, ExpandedName, QName};

    #[test]
    fn recycling_clears_live_attributes_and_retains_both_frame_allocations() {
        let mut scratch = ContextScratch::default();
        let mut frame = Frame {
            bindings: Vec::with_capacity(16),
            attributes: Vec::with_capacity(16),
            xml_base_cache: XmlBaseCache::Empty,
            size: 37,
        };
        frame.bindings.push((Some(Atom::XML), None));
        frame.attributes.push(Attribute {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::new(None, Atom::XML),
            value: "previous".into(),
        });
        let bindings_allocation = frame.bindings.as_ptr();
        let attributes_allocation = frame.attributes.as_ptr();
        scratch.recycle(frame);
        let recycled = scratch.frame.take().expect("reusable frame");
        assert_eq!(recycled.size, 0);
        assert!(matches!(recycled.xml_base_cache, XmlBaseCache::Uncomputed));
        assert_eq!(recycled.attributes, []);
        assert_eq!(recycled.attributes.as_ptr(), attributes_allocation);
        assert_eq!(recycled.bindings.as_ptr(), bindings_allocation);
        assert_eq!(recycled.bindings, [(Some(Atom::XML), None)]);
    }
}
