use alloc::collections::BTreeMap;
use alloc::string::String;
use smallvec::SmallVec;

use crate::dom::{Navigator, NodeHandle};
use crate::xpath::MaterializationBudget;
use crate::{NodeKind, Result};

#[derive(Default)]
pub(super) struct LocationCache {
    positions: BTreeMap<NodeHandle, usize>,
    paths: BTreeMap<NodeHandle, String>,
    /// Scratch space for the step under construction, reused across steps.
    step: String,
    #[cfg(test)]
    legacy: bool,
}

impl LocationCache {
    pub(super) fn new() -> Self {
        Self::default()
    }

    #[cfg(all(test, feature = "std", feature = "internal-bench"))]
    fn with_legacy(legacy: bool) -> Self {
        Self {
            legacy,
            ..Self::default()
        }
    }

    pub(super) fn render(
        &mut self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        budget: &MaterializationBudget,
    ) -> Result<String> {
        #[cfg(test)]
        if self.legacy {
            return super::location::legacy_location(node, budget);
        }
        budget.copy_string(self.get(node, budget)?)
    }

    pub(super) fn get(
        &mut self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        budget: &MaterializationBudget,
    ) -> Result<&str> {
        let mut missing: SmallVec<[_; 8]> = SmallVec::new();
        let mut current = node;
        while !self.paths.contains_key(&current.handle()) {
            budget.charge(size_of::<NodeHandle>())?;
            missing.push(current);
            let Some(parent) = current.parent() else {
                break;
            };
            current = parent;
        }
        for current in missing.into_iter().rev() {
            budget.charge(size_of::<(NodeHandle, String)>().saturating_mul(2))?;
            let Some(parent) = current.parent() else {
                budget.charge(1)?;
                self.paths.insert(current.handle(), String::from("/"));
                continue;
            };
            let position = match current.kind() {
                NodeKind::Element
                | NodeKind::Text
                | NodeKind::CData
                | NodeKind::Comment
                | NodeKind::ProcessingInstruction => Some(self.position(current, budget)?),
                _ => None,
            };
            let names = current
                .local_name()
                .unwrap_or_default()
                .len()
                .saturating_add(current.namespace_uri().unwrap_or_default().len())
                .saturating_add(current.namespace_node_name().unwrap_or_default().len());
            budget.charge(names.saturating_mul(6).saturating_add(128))?;
            let step = &mut self.step;
            step.clear();
            super::location::push_step(current, position, step);
            let prefix = self
                .paths
                .get(&parent.handle())
                .expect("ancestor paths are built first");
            let extra = if prefix == "/" { 0 } else { prefix.len() };
            budget.charge(extra.saturating_add(step.len()).saturating_add(1))?;
            let mut path = String::with_capacity(
                // #[gamma::skip(arith.add_to_mul, tag = "outofmem", reason = "Multiplying an ancestor-path length by a step length makes this capacity hint quadratic; the outer multiply-by-one variant is harmless unavoidable collateral at the same nested expression.")]
                // #[gamma::skip(literal.int_increment, literal.int_decrement, tag = "equivalent", reason = "Adding or omitting one byte of initial capacity changes no charged amount or emitted path because String grows on push.")]
                extra + step.len() + 1,
            );
            if extra != 0 {
                path.push_str(prefix);
            }
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Only document/doctype nodes have empty steps; the document root is cached first and doctypes have '/' as their parent path, so appending '/' equals the existing empty-path fallback.")]
            if !step.is_empty() {
                path.push('/');
                path.push_str(step);
            }
            if path.is_empty() {
                path.push('/');
            }
            self.paths.insert(current.handle(), path);
        }
        Ok(self
            .paths
            .get(&node.handle())
            .expect("requested path was built"))
    }

    fn position(
        &mut self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        budget: &MaterializationBudget,
    ) -> Result<usize> {
        if let Some(&position) = self.positions.get(&node.handle()) {
            return Ok(position);
        }
        let parent = node.parent().expect("positioned nodes have a parent");
        let mut first = None;
        let mut counts = BTreeMap::new();
        let mut next = parent.first_child();
        while let Some(child) = next {
            budget.charge(size_of::<(NodeHandle, usize)>().saturating_mul(4))?;
            let key = match child.kind() {
                NodeKind::Element => (
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Element keys have Some(local); other kind keys have None, so bucket 0 to 1 preserves all equalities.")]
                    0,
                    child.local_name(),
                    child.namespace_uri(),
                ),
                NodeKind::Text | NodeKind::CData => (
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Text keys have None names and element bucket 0 has Some(local), so renaming text bucket 1 to 0 creates no collision.")]
                    1, None, None,
                ),
                NodeKind::Comment => (
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Comment keys have None names and element bucket 0 has Some(local), so renaming bucket 2 to 0 creates no collision.")]
                    2, None, None,
                ),
                NodeKind::ProcessingInstruction => (
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "PI keys have None names and element bucket 0 has Some(local), so renaming bucket 3 to 0 creates no collision.")]
                    3, None, None,
                ),
                _ => (
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "this renames the residual sibling-kind bucket from 4 to 5; every other bucket is 0 through 3, so all key equalities and counts are unchanged")]
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Residual keys have None names and element bucket 0 has Some(local), so renaming bucket 4 to 0 creates no collision.")]
                    4, None, None,
                ),
            };
            let (first_key, first_count) = first.get_or_insert((key, 0usize));
            let count = if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "first is a single-entry fast-path avoiding a BTreeMap lookup; routing all keys through counts yields identical 1-based sibling counts and budget charges.")]
            *first_key == key {
                first_count
            } else {
                counts.entry(key).or_insert(0usize)
            };
            *count += 1;
            self.positions.insert(child.handle(), *count);
            next = child.next_sibling();
        }
        Ok(*self
            .positions
            .get(&node.handle())
            .expect("child belongs to its parent's sibling list"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::schematron::location::location_of;
    use crate::stream::adapters::StringEventReader;
    #[cfg(feature = "readwrite-dom")]
    use alloc::format;

    #[test]
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    fn dec12_new_location_cache_uses_the_compiled_strategy_when_rendering() {
        let document =
            Document::parse(StringEventReader::from_str("<r><n/></r>")).expect("document");
        let node = document
            .document_element()
            .expect("root")
            .as_node()
            .first_child()
            .expect("child");
        let mut cache = LocationCache::new();
        assert_eq!(
            cache
                .render(node, &MaterializationBudget::default())
                .expect("location"),
            location_of(node)
        );
        assert!(!cache.paths.is_empty());
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn explicit_legacy_strategy_bypasses_cache_but_keeps_locations() {
        for legacy in [false, true] {
            let document =
                Document::parse(StringEventReader::from_str("<r><x/><x/></r>")).expect("document");
            let node = document
                .document_element()
                .expect("root")
                .as_node()
                .child_elements()
                .last()
                .expect("second child")
                .as_node();
            let mut cache = LocationCache::with_legacy(legacy);
            assert_eq!(cache.legacy, legacy);
            assert_eq!(
                cache
                    .render(node, &MaterializationBudget::default())
                    .expect("location"),
                location_of(node)
            );
            assert_eq!(cache.paths.is_empty(), legacy);
        }
    }

    #[test]
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    fn reference_locations_charge_the_exact_budget() {
        let document = Document::parse(StringEventReader::from_str("<p:root xmlns:p='urn:p'/>"))
            .expect("document");
        let element = document.document_element().expect("root").as_node();
        let required = 1 + 8 * ("root".len() + "urn:p".len()) + 256;
        let budget = MaterializationBudget::new(required);
        assert_eq!(
            LocationCache::with_legacy(true)
                .render(element, &budget)
                .expect("reference location"),
            location_of(element)
        );
        assert_eq!(budget.remaining(), 0);
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn sibling_position_buckets_keep_unnamed_elements_text_and_miscellaneous_kinds_distinct() {
        use crate::dom::Document;
        let mut document = Document::parse(StringEventReader::from_str(
            "<r>text<!--one--><?one data?><n/><!--two--><?two data?></r>",
        ))
        .expect("document");
        let root = document
            .document_element()
            .expect("root")
            .as_node()
            .handle();
        let cdata = document.create_cdata_handle("tail").expect("CDATA");
        document.append_child(root, cdata);
        let mut cache = LocationCache::default();
        let budget = MaterializationBudget::default();
        for (node, expected) in document
            .resolve(root)
            .expect("root")
            .children()
            .zip([1, 1, 1, 1, 2, 2, 2])
        {
            assert_eq!(
                cache.position(node, &budget).expect("sibling position"),
                expected,
                "{:?}",
                node.kind()
            );
        }
        let mut document = Document::parse(StringEventReader::from_str("<!DOCTYPE r><r/>"))
            .expect("doctype document");
        let whitespace = document
            .create_text_handle(" ")
            .expect("outside whitespace");
        document.append_child(document.root_handle().as_node(), whitespace);
        let mut cache = LocationCache::default();
        assert_eq!(
            cache
                .position(document.resolve(whitespace).expect("whitespace"), &budget)
                .expect("text position"),
            1
        );
    }

    #[test]
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    fn render_selects_the_requested_location_algorithm_without_populating_the_other_cache() {
        let document =
            Document::parse(StringEventReader::from_str("<r><n/></r>")).expect("document");
        let node = document
            .document_element()
            .expect("root")
            .as_node()
            .first_child()
            .expect("child");
        for legacy in [false, true] {
            let mut cache = LocationCache {
                legacy,
                ..LocationCache::default()
            };
            assert_eq!(
                cache
                    .render(node, &MaterializationBudget::default())
                    .expect("location"),
                location_of(node)
            );
            assert_eq!(cache.paths.contains_key(&node.handle()), !legacy);
        }
    }

    #[test]
    fn document_location_storage_has_an_exact_admission_boundary() {
        let document = Document::parse(StringEventReader::from_str("<r/>")).expect("document");
        let root = document.root().as_node();
        let required = size_of::<NodeHandle>() + 2 * size_of::<(NodeHandle, String)>() + "/".len();
        for limit in [required - 1, required] {
            let budget = MaterializationBudget::new(limit);
            let mut cache = LocationCache::default();
            let result = cache.get(root, &budget);
            if limit == required {
                assert_eq!(result.expect("exact document admission"), "/");
                assert_eq!(budget.remaining(), 0);
            } else {
                result.expect_err("one byte below document admission");
            }
        }
    }

    #[test]
    fn positioned_element_paths_charge_names_sibling_storage_and_path_bytes_exactly() {
        let document = Document::parse(StringEventReader::from_str("<p:root xmlns:p='urn:p'/>"))
            .expect("document");
        let root = document.root().as_node();
        let element = document.document_element().expect("element").as_node();
        let expected = location_of(element);
        let required = size_of::<NodeHandle>()
            + 2 * size_of::<(NodeHandle, String)>()
            + 4 * size_of::<(NodeHandle, usize)>()
            + 6 * ("root".len() + "urn:p".len())
            + 128
            + expected.len();
        for limit in [required - 1, required] {
            let mut cache = LocationCache::default();
            cache
                .get(root, &MaterializationBudget::default())
                .expect("cached parent");
            let budget = MaterializationBudget::new(limit);
            let result = cache.get(element, &budget);
            if limit == required {
                assert_eq!(result.expect("exact element admission"), expected);
                assert_eq!(budget.remaining(), 0);
                assert!(cache.positions.contains_key(&element.handle()));
            } else {
                result.expect_err("one byte below element admission");
            }
        }
    }

    #[test]
    fn cached_locations_preserve_positions_across_doctype_and_miscellaneous_siblings() {
        let document = Document::parse(StringEventReader::from_str(
            "<!--before--><!DOCTYPE r><?before data?><r>\
             text<!--inside--><?pi data?><a/><a/></r><!--after-->",
        ))
        .expect("valid mixed document");
        let budget = MaterializationBudget::default();
        let mut cache = LocationCache::new();
        for node in document.root().as_node().descendants_and_self() {
            let expected = location_of(node);
            assert_eq!(cache.get(node, &budget).expect("cached location"), expected);
            assert_eq!(
                cache.render(node, &budget).expect("reused location"),
                expected
            );
        }
        let doctype = document
            .root()
            .as_node()
            .children()
            .find(|node| node.kind() == NodeKind::DocumentType)
            .expect("retained doctype");
        assert_eq!(
            cache.get(doctype, &budget).expect("unaddressable node"),
            "/"
        );
    }
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn benchmark_reference_preserves_locations_and_preflights_its_budget() {
        use crate::dom::LegacyNavigator;
        let doc = Document::parse(StringEventReader::from_str("<r><x/><x/></r>")).expect("fixture");
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        let first = doc.cursor_first_child(root).expect("first child");
        let second = doc.cursor_next_sibling(first).expect("second child");
        let mut legacy = LocationCache {
            legacy: true,
            ..LocationCache::default()
        };
        let expected = "/*[local-name()='r'][namespace-uri()=''][1]/*[local-name()='x'][namespace-uri()=''][2]";
        assert_eq!(
            legacy
                .render(
                    crate::dom::NodeRef::new(&doc, second),
                    &MaterializationBudget::default()
                )
                .expect("legacy location"),
            expected,
        );
        assert_eq!(
            LocationCache::default()
                .render(
                    crate::dom::NodeRef::new(&doc, second),
                    &MaterializationBudget::default()
                )
                .expect("cached location"),
            expected,
        );
        legacy
            .render(
                crate::dom::NodeRef::new(&doc, second),
                &MaterializationBudget::new(0),
            )
            .expect_err("legacy location construction must preflight a zero budget");
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn cached_paths_preserve_names_ordinals_and_reuse_completed_locations() {
        use crate::dom::Document;
        use alloc::vec::Vec;
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p'><x/><y/><p:x/><x/><!--a--><?one x?><?two y?></r>",
        ))
        .expect("fixture");
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        let text = doc.create_text_handle("text").expect("text capacity");
        doc.append_child(root, text);
        let cdata = doc.create_cdata_handle("cdata").expect("text capacity");
        doc.append_child(root, cdata);
        doc.materialize_namespace_nodes()
            .expect("namespace capacity");
        let children: Vec<_> = doc.cursor_children(root).collect();
        let mut cache = LocationCache::default();
        let budget = MaterializationBudget::default();
        let prefix = "/*[local-name()='r'][namespace-uri()=''][1]";
        for (node, suffix) in [
            (children[3], "/*[local-name()='x'][namespace-uri()=''][2]"),
            (
                children[2],
                "/*[local-name()='x'][namespace-uri()='urn:p'][1]",
            ),
            (children[4], "/comment()[1]"),
            (children[6], "/processing-instruction()[2]"),
            (text, "/text()[1]"),
            (cdata, "/text()[2]"),
        ] {
            let expected = format!("{prefix}{suffix}");
            assert_eq!(
                cache
                    .get(crate::dom::NodeRef::new(&doc, node), &budget)
                    .expect("location"),
                expected
            );
            assert_eq!(
                cache
                    .get(
                        crate::dom::NodeRef::new(&doc, node),
                        &MaterializationBudget::new(0)
                    )
                    .expect("cache hit"),
                expected
            );
        }
        let namespace = doc
            .cursor_namespaces_in_scope(root)
            .into_iter()
            .find(|&n| doc.namespace_node_name(n) == Some("p"))
            .expect("namespace");
        assert_eq!(
            cache
                .get(crate::dom::NodeRef::new(&doc, namespace), &budget)
                .expect("location"),
            format!("{prefix}/namespace::*[local-name()='p']")
        );
    }

    #[test]
    fn cache_growth_is_rejected_before_exhausted_allocations() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("fixture");
        let mut cache = LocationCache::default();
        cache
            .get(
                crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                &MaterializationBudget::new(0),
            )
            .expect_err("cache allocation requires budget");
        assert!(cache.paths.is_empty());
        assert!(cache.positions.is_empty());
    }
}
