use super::Transform;
use crate::NodeKind;
use crate::xslt::helpers::{source_text_stripped_rules, xml_space_scope};
use smallvec::SmallVec;

impl Transform<'_, '_> {
    pub(super) fn should_strip_source_text(
        &self,
        node: crate::dom::NodeRef<'_, impl crate::dom::Navigator + ?Sized>,
    ) -> bool {
        #[cfg(all(test, feature = "std"))]
        crate::xslt::helpers::campaign_probe::record("strip-rule-probe", node.position());
        // Only whitespace text under an `xsl:strip-space` name can be stripped.
        if self.sheet.strip_space.is_empty()
            || !matches!(node.kind(), NodeKind::Text | NodeKind::CData)
        {
            return false;
        }
        let space_preserved = self.xml_space_preserved(node);
        source_text_stripped_rules(
            node,
            &self.sheet.strip_space,
            &self.sheet.preserve_space,
            space_preserved,
        )
    }

    fn xml_space_preserved(
        &self,
        node: crate::dom::NodeRef<'_, impl crate::dom::Navigator + ?Sized>,
    ) -> bool {
        let mut pending: SmallVec<[_; 8]> = SmallVec::new();
        let mut current = Some(node);
        let inherited = loop {
            let Some(n) = current else {
                break
                    // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
                    false;
            };
            let ordinal = n.position();
            if let Some(Some(value)) = self.xml_space_cache.borrow().get(ordinal) {
                break *value;
            }
            pending.push(n);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Whitespace inheritance must advance to its parent.")]
            current = n.parent();
        };

        let mut effective = inherited;
        let mut cache = self.xml_space_cache.borrow_mut();
        while let Some(n) = pending.pop() {
            effective = xml_space_scope(n, effective);
            let ordinal = n.position();
            if ordinal >= cache.len() {
                cache.resize(ordinal + 1, None);
            }
            cache[ordinal] = Some(effective);
        }
        effective
    }

    pub(super) fn stylesheet_space_preserve(
        &self,
        node: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> bool {
        self.sheet
            .xml_space_scopes
            .get(node.position())
            .copied()
            .unwrap_or(
                // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="collect_xml_space_scopes sizes this immutable array to the full stylesheet arena. Every genuine SheetRef position is in range, so this fallback is unreachable.")]
                false,
            )
    }
}
