use crate::ExpandedName;
use crate::NodeKind;
use crate::dom::{ElementRef, Navigator, NodeHandle, NodeRef};
use smallvec::SmallVec;

/// The fields of one identity constraint that each name one attribute or one child element, and
/// the nodes that they select from the current target, found in one pass over its attributes and
/// one pass over its children.
#[expect(
    clippy::option_option,
    reason = "`None` means that the field needs an evaluation and `Some(None)` that no node can match; an enum measured slower on the key-field benchmarks"
)]
pub(super) struct NameStepFields {
    /// For each field, the attribute name that it selects (`Some(None)` when no attribute can
    /// match), or `None` when the field does not name an attribute. Empty when no field names
    /// an attribute.
    attribute_names: SmallVec<[Option<Option<ExpandedName>>; 4]>,
    /// For each field, the child element name that it selects, like `attribute_names`.
    child_names: SmallVec<[Option<Option<ExpandedName>>; 4]>,
    hits: SmallVec<[Option<NodeHandle>; 4]>,
    /// The number of attributes that the last [`Self::scan`] visited, or `None` when a field
    /// matched more than one attribute.
    attribute_visits: Option<usize>,
    /// The number of children that the last [`Self::scan`] visited, or `None` when a field
    /// matched more than one child.
    child_visits: Option<usize>,
}

#[expect(
    clippy::option_option,
    reason = "`None` means that the field needs an evaluation and `Some(None)` that no node can match; an enum measured slower on the key-field benchmarks"
)]
impl NameStepFields {
    pub(super) fn new(
        mut attribute_names: SmallVec<[Option<Option<ExpandedName>>; 4]>,
        mut child_names: SmallVec<[Option<Option<ExpandedName>>; 4]>,
    ) -> Self {
        for names in
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The two independent name vectors are each sorted and deduplicated; processing order cannot change either result.")]
            [&mut attribute_names, &mut child_names]
        {
            if
            // #[gamma::skip(cond.always_false, tag="equivalent", reason="Keeping all-None field names only performs unused scans; selected returns None for every such entry and the caller uses its unchanged XPath fallback.")]
            names.iter().all(Option::is_none) {
                // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Keeping all-None field names only performs unused scans; selected returns None for every such entry and the caller uses its unchanged XPath fallback.")]
                names.clear();
            }
        }
        let hits = SmallVec::from_elem(None, attribute_names.len().max(child_names.len()));
        Self {
            attribute_names,
            child_names,
            hits,
            attribute_visits:
                // #[gamma::skip(option.none_to_some, tag="equivalent", reason="Every production selection follows scan, which overwrites this field whenever attribute names exist; without names selected never reads it.")]
                None,
            child_visits:
                // #[gamma::skip(option.none_to_some, tag="equivalent", reason="Every production selection follows scan, which overwrites this field whenever child names exist; without names selected never reads it.")]
                None,
        }
    }

    /// Find the node that each named field selects from `target`.
    pub(super) fn scan<N: Navigator + ?Sized>(&mut self, target: NodeRef<'_, N>) {
        if
        // #[gamma::skip(cond.always_false, tag="equivalent", reason="The empty-hit case has no matchable field names; the remaining empty fill and scans cannot change any selected result or charge caller work.")]
        self.hits.is_empty() {
            return;
        }
        self.hits.fill(None);
        if
        // #[gamma::skip(cond.always_true, tag="equivalent", reason="Scanning an empty name vector cannot select a node; selected never consumes attribute_visits when no attribute field exists.")]
        !self.attribute_names.is_empty() {
            self.attribute_visits =
                Self::scan_attributes(&self.attribute_names, &mut self.hits, target);
        }
        if
        // #[gamma::skip(cond.always_true, tag="equivalent", reason="Scanning an empty name vector cannot select a node; selected never consumes child_visits when no child field exists.")]
        !self.child_names.is_empty() {
            self.child_visits = Self::scan_children(&self.child_names, &mut self.hits, target);
        }
    }

    /// Record each attribute of `target` as the hit of the field that names it. Returns the
    /// number of attributes visited, which one field evaluation charges, or `None` when a field
    /// matches more than one attribute.
    fn scan_attributes<N: Navigator + ?Sized>(
        names: &[Option<Option<ExpandedName>>],
        hits: &mut [Option<NodeHandle>],
        target: NodeRef<'_, N>,
    ) -> Option<usize> {
        let mut visited = 0;
        for attribute in target
            .as_element()
            .into_iter()
            .flat_map(ElementRef::attributes)
        {
            visited += 1;
            let node = attribute.as_node();
            let name = attribute.raw_expanded_name();
            for (field, hit) in names.iter().zip(&mut *hits) {
                if *field == Some(Some(name)) && hit.replace(node.handle()).is_some() {
                    return None;
                }
            }
        }
        Some(visited)
    }

    /// [`Self::scan_attributes`] for the child elements of `target`.
    fn scan_children<N: Navigator + ?Sized>(
        names: &[Option<Option<ExpandedName>>],
        hits: &mut [Option<NodeHandle>],
        target: NodeRef<'_, N>,
    ) -> Option<usize> {
        let mut visited = 0;
        for node in target.children() {
            visited += 1;
            let Some(name) = node.raw_expanded_name_of_kind(NodeKind::Element) else {
                continue;
            };
            for (field, hit) in names.iter().zip(&mut *hits) {
                if *field == Some(Some(name)) && hit.replace(node.handle()).is_some() {
                    return None;
                }
            }
        }
        Some(visited)
    }

    /// The number of nodes that the last [`Self::scan`] visited for field `index`, and the node
    /// that the field selected, or `None` when the field needs an `XPath` evaluation.
    pub(super) fn selected(&self, index: usize) -> Option<(usize, Option<NodeHandle>)> {
        let visited = if matches!(self.attribute_names.get(index), Some(Some(_))) {
            self.attribute_visits
        } else if matches!(self.child_names.get(index), Some(Some(_))) {
            self.child_visits
        } else {
            None
        }?;
        Some((visited, self.hits[index]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ReadOnlyDocument;
    use crate::stream::adapters::StringEventReader;
    use alloc::vec::Vec;

    #[test]
    fn dec10_single_kind_identity_fields_keep_their_selected_nodes_and_visit_costs() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str("<r a='v'><c/></r>"))
            .expect("document");
        let root = document
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let attribute = root
            .as_element()
            .expect("element")
            .attributes()
            .next()
            .expect("attribute");
        let child = root.child_elements().next().expect("child").as_node();
        let mut attributes = NameStepFields::new(
            smallvec::smallvec![Some(Some(attribute.raw_expanded_name()))],
            smallvec::smallvec![None],
        );
        attributes.scan(root);
        assert_eq!(
            attributes.selected(0),
            Some((1, Some(attribute.as_node().handle())))
        );
        let mut children = NameStepFields::new(
            smallvec::smallvec![None],
            smallvec::smallvec![Some(Some(child.raw_expanded_name().expect("name")))],
        );
        children.scan(root);
        assert_eq!(children.selected(0), Some((1, Some(child.handle()))));
    }

    #[test]
    fn campaign_single_name_fields_record_visits_and_clear_hits_between_targets() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r><row a='one'>text<c/><!--note--></row><row a='two'><c/><c/></row><row b='missing'/></r>",
        ))
        .expect("document");
        let root = NodeRef::new(
            &document,
            document.document_element_handle().expect("root").as_node(),
        );
        let rows: Vec<_> = root.child_elements().map(ElementRef::as_node).collect();
        let attribute = rows[0]
            .as_element()
            .expect("row")
            .attributes()
            .next()
            .expect("attribute");
        let child = rows[0].child_elements().next().expect("child").as_node();
        let mut fields = NameStepFields::new(
            smallvec::smallvec![Some(Some(attribute.raw_expanded_name())), None, None],
            smallvec::smallvec![
                None,
                Some(Some(child.raw_expanded_name().expect("name"))),
                None
            ],
        );
        fields.scan(rows[0]);
        assert_eq!(
            fields.selected(0),
            Some((1, Some(attribute.as_node().handle())))
        );
        assert_eq!(fields.selected(1), Some((3, Some(child.handle()))));
        assert_eq!(fields.selected(2), None);
        fields.scan(rows[1]);
        assert_eq!(fields.selected(0).expect("attribute fast path").0, 1);
        assert_eq!(fields.selected(1), None, "duplicate children need XPath");
        fields.scan(rows[2]);
        assert_eq!(fields.selected(0), Some((1, None)));
        assert_eq!(fields.selected(1), Some((0, None)));
    }
}
