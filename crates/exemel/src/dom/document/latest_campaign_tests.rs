#![expect(clippy::unwrap_used, reason = "regression assertions")]

use super::*;
use crate::XML_NS_URI;
use crate::dom::NodeMut;
use alloc::format;
use alloc::string::ToString;
#[cfg(feature = "std")]
use core::cell::Cell;
use core::fmt::Write as _;
use core::iter;
use core::str;

#[test]
fn serialization_sampling_only_runs_when_it_reduces_the_number_of_visited_nodes() {
    for blocks in 0..5 {
        for block in 0..17 {
            for count in 0..129 {
                if let Some(stride) = markup_sample_stride(count, blocks, block) {
                    let visited: Vec<_> = (0..blocks)
                        .flat_map(|group| group * stride..group * stride + block)
                        .collect();
                    assert!(visited.len() < count);
                    assert!(visited.windows(2).all(|pair| pair[0] < pair[1]));
                    assert!(visited.iter().all(|&position| position < count));
                } else {
                    assert!(blocks == 0 || block == 0 || count <= blocks * block);
                }
            }
        }
    }
    assert_eq!(markup_sample_stride(usize::MAX, usize::MAX, 2), None);
}

#[cfg(all(feature = "std", feature = "xpath"))]
#[test]
fn linked_only_name_queries_accept_the_last_valid_leaf_without_reading_past_it() {
    let document = parse("<r><last/></r>");
    let source = crate::dom::campaign_source::OwnedValues(&document);
    let root = crate::dom::NavigatorExt::document_element(&source)
        .unwrap()
        .as_node();
    let leaf = root.children().last().unwrap();
    let name = document.interner.get("last").unwrap();
    assert!(
        source
            .storage_descendant_elements_named(leaf.position(), name, true)
            .is_none()
    );
}

#[cfg(feature = "std")]
#[test]
fn fallback_reader_reservations_follow_exact_input_density_before_loading() {
    let xml = format!("<?pi?><r>{}</r>", "x".repeat(82));
    assert_eq!(xml.len(), 95);
    let (document, work) = campaign_work::observe(|| Document::parse_str_internal(&xml).unwrap());
    assert_eq!(
        document
            .document_element()
            .unwrap()
            .as_node()
            .string_value(),
        "x".repeat(82)
    );
    assert_eq!(work.get(&Work::DocumentReaderReservation), Some(&2));
}

#[cfg(feature = "std")]
#[test]
fn stale_repaired_id_revisions_do_not_take_the_index_read_lock() {
    let mut document = parse("<r xml:id='present'/>");
    let root = document.root_handle().as_node().storage_index();
    document.mark_mutated();
    let (result, work) =
        campaign_work::observe(|| document.lookup_repaired_id_local(root, "absent"));
    assert!(matches!(result, RepairedIdLookup::NotReady));
    assert_eq!(work.get(&Work::RepairedIdReadLock), None);
}

#[test]
fn from_document_reserves_copy_capacity_clones_interner_and_clears_name_limits() {
    use crate::dom::node_storage::NodeStorage;
    use alloc::borrow::Cow;
    use core::cmp::Ordering;

    struct HintDoc<'a>(&'a Document);
    impl NodeStorage for HintDoc<'_> {
        fn local_len(&self) -> usize {
            self.0.local_len()
        }
        fn local_copy_capacity(&self) -> Option<(usize, usize)> {
            Some((256, 0))
        }
        fn local_resolve(
            &self,
            handle: NodeHandle,
        ) -> core::result::Result<usize, NodeAccessError> {
            self.0.local_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.0.local_handle(position)
        }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.0.local_same_node(a, b)
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.0.local_namespace_node_name(c)
        }
        fn local_root(&self) -> usize {
            self.0.local_root()
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.0.local_kind(c)
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.0.local_parent(c)
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.0.local_first_child(c)
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.0.local_next_sibling(c)
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.0.local_prev_sibling(c)
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.0.local_first_attribute(c)
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.0.local_next_attribute(c)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.0.local_first_namespace(c)
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.0.local_next_namespace(c)
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.0.local_document_order(a, b)
        }
        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            self.0.local_expanded_name(c)
        }
        fn local_qname(&self, c: usize) -> Option<QName> {
            self.0.local_qname(c)
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            self.0.local_string_value(c)
        }
        fn local_interner(&self) -> &Interner {
            self.0.local_interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.0.local_pi_target(c)
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            self.0.local_namespace_binding(c)
        }
    }

    let mut src = parse("<a/>");
    src.interner.intern("extra-preserved-atom");
    src.interner.set_name_limits(0, 0);
    let mut copied = Document::from_document(&HintDoc(&src)).expect("copy");
    assert!(copied.nodes.capacity() >= 256);
    assert!(copied.interner.get("extra-preserved-atom").is_some());
    copied
        .interner
        .try_intern("after-copy-new-atom")
        .expect("name limits cleared on copy");
}

#[cfg(feature = "xinclude")]
#[test]
fn xi_isolate_subtree_preserves_base_uri_holder_map_and_propagates_limits() {
    let mut doc = parse("<holder xmlns:p='urn:p' attr='val'><child>abcdef</child></holder>");
    let holder = doc.document_element_handle().unwrap().as_node();

    let isolated = doc
        .xi_isolate_subtree(holder, Some(String::from("https://example.test/sub.xml")))
        .expect("isolate");
    assert_eq!(
        isolated.document.base_uri(),
        Some("https://example.test/sub.xml")
    );
    assert_eq!(isolated.handles.get(&isolated.holder), Some(&holder));

    // Propagates clone_node_data text limit failure (L3302).
    doc.limits.text_bytes = 2;
    assert!(doc.xi_isolate_subtree(holder, None).is_err());
    doc.limits = DocumentLimits::MAX;

    // Propagates alloc failure on holder itself (L3305 + L3330).
    doc.limits.nodes = 1;
    assert!(doc.xi_isolate_subtree(holder, None).is_err());

    // Propagates alloc_owned failure on holder's attribute (L3325): root=1, xml_ns=2, holder=3, ns=4, attr=5 fails at nodes=4.
    doc.limits.nodes = 4;
    assert!(doc.xi_isolate_subtree(holder, None).is_err());
}

#[cfg(all(feature = "std", feature = "xinclude"))]
#[test]
fn changed_namespace_run_extents_are_rejected_without_scanning_old_bindings() {
    let mut document = parse("<r xmlns:p='urn:p'/>");
    document.materialize_namespace_nodes().unwrap();
    let root = document.document_element_handle().unwrap().as_node();
    let prefix = document.interner.intern("q");
    let uri = document.interner.intern("urn:q");
    document
        .declare_namespace_local(root.storage_index(), Some(prefix), uri)
        .unwrap();
    let ((), work) = campaign_work::observe(|| document.materialize_namespace_nodes().unwrap());
    assert_eq!(work.get(&Work::NamespaceReuseComparison), None);
    assert!(
        document
            .to_xml_string()
            .unwrap()
            .contains("xmlns:q=\"urn:q\"")
    );
}

#[test]
fn marking_a_structural_edit_retires_namespace_handles_before_the_next_query() {
    let mut document = parse("<r xmlns:p='urn:p'/>");
    document.materialize_namespace_nodes().unwrap();
    let root = document.document_element_handle().unwrap().as_node();
    let namespaces = document.cursor_namespaces_in_scope(root);
    assert_ne!(namespaces, [] as [NodeHandle; 0]);
    document.mark_mutated();
    assert!(document.scope_ns.is_empty());
    for namespace in namespaces {
        assert_eq!(document.cursor_parent(namespace), None);
    }
}

#[cfg(feature = "xinclude")]
#[test]
fn declaring_a_namespace_records_the_edit_and_orders_it_before_existing_children() {
    let mut document = parse("<r><child/></r>");
    let root = document.document_element_handle().unwrap().as_node();
    let child = document.cursor_first_child(root).unwrap();
    let revision = document.revision();
    let prefix = document.interner.intern("p");
    let uri = document.interner.intern("urn:p");
    document
        .declare_namespace_local(root.storage_index(), Some(prefix), uri)
        .unwrap();
    assert_ne!(document.revision(), revision);
    let namespace = document.cursor_namespaces(root).next().unwrap();
    assert_eq!(document.document_order(namespace, child), Ordering::Less);
}

#[test]
fn appending_a_fresh_child_to_an_earlier_parent_invalidates_arena_order() {
    let mut document = parse("<r><a/><b/></r>");
    let root = document.document_element_handle().unwrap().as_node();
    let first = document.cursor_first_child(root).unwrap();
    let second = document.cursor_next_sibling(first).unwrap();
    let child = document.create_element_handle("late").unwrap();
    document.append_child_fresh_anywhere(first, child);
    assert_eq!(document.document_order(child, second), Ordering::Less);
}

#[test]
fn rebuilding_the_id_index_skips_a_detached_id_attribute_without_losing_later_ids() {
    let mut document = parse("<r><first xml:id='detached'/><second xml:id='retained'/></r>");
    let root = document.document_element_handle().unwrap().as_node();
    let first = document.cursor_first_child(root).unwrap();
    let second = document.cursor_next_sibling(first).unwrap();
    let attribute = document
        .resolve(first)
        .unwrap()
        .as_element()
        .unwrap()
        .attributes()
        .next()
        .unwrap()
        .as_node()
        .handle();
    document.detach(attribute);
    let id = document.interner.get("id").unwrap();
    document.build_id_index_for_names(&[ExpandedName::new(Some(Atom::XML_NS_URI), id)]);
    let index = document.id_index.as_ref().unwrap();
    assert_eq!(document.indexed_id_elements(index, "detached").count(), 0);
    assert_eq!(
        document
            .indexed_id_elements(index, "retained")
            .collect::<Vec<_>>(),
        [second.storage_index()]
    );
}

#[test]
fn namespace_member_checks_do_not_read_the_preceding_nonmember_element() {
    let mut document = Document::new().unwrap();
    let text = document.create_text_handle("retained").unwrap();
    let root = document
        .append_element("r")
        .unwrap()
        .into_handle()
        .as_node();
    document.append_child(root, text);
    document.materialize_namespace_nodes().unwrap();
    assert!(document.members_are_leaves_local(root.storage_index()));
    assert_eq!(document.to_xml_string().unwrap(), "<r>retained</r>");
}

#[test]
fn attribute_members_do_not_read_their_preceding_owner_or_skip_later_members() {
    let document = parse("<r first='a' second='b'><child/></r>");
    let root = document.document_element_handle().unwrap().as_node();
    assert!(document.members_are_leaves_local(root.storage_index()));
    assert_eq!(
        document.to_xml_string().unwrap(),
        "<r first=\"a\" second=\"b\"><child></child></r>"
    );
}

#[test]
fn default_namespace_references_have_empty_names_not_fabricated_prefixes() {
    let document = parse("<r xmlns='urn:default' xmlns:p='urn:prefixed'/>");
    let root = document.document_element().unwrap();
    let bindings: Vec<_> = root
        .namespaces()
        .map(|namespace| (namespace.name(), namespace.as_node().string_value()))
        .collect();
    assert!(
        bindings
            .iter()
            .any(|(prefix, uri)| prefix.is_empty() && uri == "urn:default")
    );
    assert!(
        bindings
            .iter()
            .any(|(prefix, uri)| *prefix == "p" && uri == "urn:prefixed")
    );
}

#[test]
fn configured_node_quota_uses_normal_allocation_admission_and_preserves_failed_edits() {
    let mut document = Document::new().unwrap();
    document.limit_campaign_nodes(3);
    let mut root = document.append_element("r").unwrap();
    assert!(matches!(
        root.append_text("not allocated"),
        Err(NodeAccessError::CapacityExceeded {
            resource: "node arena"
        })
    ));
    assert!(matches!(
        root.set_attribute("key", "not allocated"),
        Err(NodeAccessError::CapacityExceeded {
            resource: "node arena"
        })
    ));
    assert_eq!(document.to_xml_string().unwrap(), "<r></r>");
    let document = Document::new().unwrap();
    document.check_node_capacity(u32::MAX as usize - 2).unwrap();
    assert!(document.check_node_capacity(u32::MAX as usize - 1).is_err());
}

#[test]
fn cloned_text_storage_reserves_live_bytes_not_deleted_history() {
    let mut document = parse("<r>old text that will be discarded</r>");
    let text = document
        .document_element()
        .unwrap()
        .as_node()
        .first_child()
        .unwrap()
        .handle();
    document.edit(text).unwrap().set_value("x").unwrap();
    let root = document.document_element_handle().unwrap();
    document
        .edit_element(root)
        .unwrap()
        .append_element("added")
        .unwrap();
    assert!(document.text_garbage > 0);
    let live_bytes = document.text_arena.len() - document.text_garbage;
    let clone = document.clone_deep().unwrap();
    assert_eq!(clone.to_xml_string().unwrap(), "<r>x<added></added></r>");
    assert_eq!(clone.text_arena.len(), live_bytes);
    assert_eq!(clone.text_arena.capacity(), live_bytes);
    assert!(
        clone.mutated,
        "copying an edit must retain checked-name and ordering policies"
    );
    let pristine = parse("<r/>").clone_deep().unwrap();
    assert!(!pristine.mutated);
}

#[test]
fn native_rank_reconstruction_orders_the_first_detached_tree_too() {
    let mut document = Document::new().unwrap();
    let first = document
        .append_element("detached")
        .unwrap()
        .into_handle()
        .as_node();
    document.edit(first).unwrap().detach().unwrap();
    let second = document
        .append_element("retained")
        .unwrap()
        .into_handle()
        .as_node();
    let ranks = document.local_order_ranks();
    assert!(ranks.rank(first.index()).is_some());
    assert!(ranks.rank(second.index()).unwrap() < ranks.rank(first.index()).unwrap());
    assert_eq!(document.document_order(second, first), Ordering::Less);
}

#[cfg(all(feature = "internal-bench", feature = "std"))]
#[test]
fn structural_benchmark_strategy_rejects_foreign_right_operands() {
    let local = parse("<r/>");
    let foreign = parse("<r/>");
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        local.bench_structural_document_order(
            local.root_handle().as_node(),
            foreign.root_handle().as_node(),
        )
    }))
    .unwrap_err();
    let node = local.document_element_handle().unwrap().as_node();
    let (result, work) =
        campaign_work::observe(|| local.bench_structural_document_order(node, node));
    assert_eq!(result, Ordering::Equal);
    assert_eq!(
        work.get(&Work::AncestorParentWalk),
        None,
        "self comparison must not ascend a tree"
    );
}

#[test]
fn typed_element_debug_output_identifies_the_actual_reference_kind() {
    let document = parse("<r/>");
    let debug = format!("{:?}", document.document_element().unwrap());
    assert!(debug.contains("ElementRef("), "{debug}");
}

#[test]
fn dense_descendant_iteration_does_not_skip_an_immediately_following_child() {
    let document = parse("<r><a/><b/></r>");
    let root = document.document_element().unwrap().as_node();
    let mut names = Vec::new();
    document.storage_for_each_descendant(root.position(), &mut |position| {
        names.push(
            document
                .local_name(document.node_handle(u32::try_from(position).unwrap()))
                .unwrap(),
        );
    });
    assert_eq!(names, ["a", "b"]);
    let last = root.children().last().unwrap();
    let mut descendants = Vec::new();
    document
        .storage_for_each_descendant(last.position(), &mut |position| descendants.push(position));
    assert!(
        descendants.is_empty(),
        "the final native leaf is a valid empty descendant context"
    );
}

#[cfg(feature = "std")]
#[test]
fn small_raw_parse_avoids_a_pointless_shrink_and_fresh_copy_avoids_rank_reconstruction() {
    let (document, work) =
        campaign_work::observe(|| Document::parse_str_internal("<r><a/><b/></r>").unwrap());
    assert_eq!(work.get(&Work::DocumentShrink), None);
    let copy = Document::copy_into(Document::new().unwrap(), &document).unwrap();
    let root = copy.document_element().unwrap().as_node();
    let children: Vec<_> = root.children().collect();
    let (order, work) =
        campaign_work::observe(|| copy.document_order(children[0].handle(), children[1].handle()));
    assert_eq!(order, Ordering::Less);
    assert_eq!(work.get(&Work::NativeRankBuild), None);
}

#[test]
fn raw_event_namespace_chains_preserve_every_declared_prefix() {
    let document = parse("<r xmlns:p='urn:p' xmlns:q='urn:q'/>");
    let xml = document.to_xml_string().unwrap();
    assert!(xml.contains("xmlns:p=\"urn:p\""), "{xml}");
    assert!(xml.contains("xmlns:q=\"urn:q\""), "{xml}");
}

#[test]
fn parser_reservation_policies_bound_density_and_honor_the_largest_admitted_batch() {
    for (bytes, nodes) in [(0, 0), (31, 0), (32, 1), (1024, 32), (3_000_000, 65536)] {
        assert_eq!(node_count_hint(bytes), nodes);
    }
    assert_eq!(namespaced_capacity_hints(896), (64, 14, 224));
    assert_eq!(namespaced_capacity_hints(0), (0, 0, 0));
    for (requested, held, floor) in [(100, 2, 0), (1, 200, 0), (1, 2, 400)] {
        let growth = streamed_reservation(requested, held, floor);
        assert!(growth >= requested && growth >= held && growth >= floor);
        assert_eq!(growth, requested.max(held).max(floor));
    }
    let mut document = Document::new().unwrap();
    document.nodes.shrink_to_fit();
    let held = document.nodes.len();
    document.grow_streamed(100, 0);
    assert!(document.nodes.capacity() >= held + 100);
}

#[test]
fn every_string_driver_finalizes_dense_navigation_and_checked_serialization() {
    for xml in [
        "<r><x/></r>",
        "<p:r xmlns:p='urn:p'><p:x/></p:r>",
        "<!DOCTYPE r><r>&amp;</r>",
    ] {
        let doc = Document::parse_str_internal(xml).unwrap();
        assert!(doc.parsed_validated);
        assert!(doc.child_order.is_some());
        assert!(doc.child_attribute_counts.is_some());
        assert!(doc.doc_order_intact);
        assert!(doc.storage_has_checked_names());
        doc.to_xml_string().unwrap();
    }
    #[cfg(feature = "std")]
    {
        let (_, work) = campaign_work::observe(|| {
            Document::parse_str_internal("<p:r xmlns:p='urn:p'/>").unwrap()
        });
        assert!(!work.contains_key(&Work::DocumentReaderReservation));
    }
}

#[cfg(all(feature = "std", feature = "xpath"))]
#[test]
fn renaming_attributes_keeps_the_element_index_but_renaming_elements_rebuilds_it() {
    let mut document = parse("<r key='v'><old/></r>");
    let old = document.interner.get("old").unwrap();
    let root = document.document_element().unwrap().as_node().handle();
    assert!(
        document
            .storage_descendant_elements_named(root.index(), old, false)
            .is_some()
    );
    assert!(document.elem_name_index.get().is_some());
    let attribute = document
        .resolve(root)
        .unwrap()
        .as_element()
        .unwrap()
        .attributes()
        .next()
        .unwrap()
        .as_node()
        .handle();
    document
        .rename_qualified_local(attribute.storage_index(), None, None, "renamed")
        .unwrap();
    assert!(document.elem_name_index.get().is_some());
    let child = document.cursor_first_child(root).unwrap();
    document
        .rename_qualified_local(child.storage_index(), None, None, "new")
        .unwrap();
    assert!(document.elem_name_index.get().is_none());
    assert!(
        document
            .storage_descendant_elements_named(root.index(), old, false)
            .is_none()
    );
    assert_eq!(document.resolve(child).unwrap().local_name(), Some("new"));
}

#[cfg(feature = "std")]
#[test]
fn new_and_cloned_documents_wait_for_the_whole_id_query_threshold_before_caching() {
    let source = parse("<r><item xml:id='present'/></r>");
    for mut document in [source.clone_deep().unwrap(), Document::new().unwrap()] {
        let root = document.root_handle().as_node().storage_index();
        for _ in 0..MUTATED_ID_INDEX_THRESHOLD - 1 {
            assert!(matches!(
                document.lookup_repaired_id_local(root, "absent"),
                RepairedIdLookup::NotReady
            ));
        }
        assert!(matches!(
            document.lookup_repaired_id_local(root, "absent"),
            RepairedIdLookup::Ready(None)
        ));
        document.mark_mutated();
        assert!(matches!(
            document.lookup_repaired_id_local(root, "absent"),
            RepairedIdLookup::NotReady
        ));
    }
}

#[cfg(feature = "std")]
#[test]
fn foreign_arena_handles_are_rejected_before_editing_or_serializing_a_matching_slot() {
    let mut foreign = parse("<foreign><a/><b/></foreign>");
    let foreign_root = foreign.document_element().unwrap().as_node().handle();
    let foreign_fresh = foreign.create_element_handle("unused").unwrap();
    for operation in 0..12 {
        let mut document = parse("<r><a/><b/></r>");
        let root = document.document_element().unwrap().as_node().handle();
        let fresh = document.create_element_handle("fresh").unwrap();
        let first = document.cursor_first_child(root).unwrap();
        let original = document.to_xml_string().unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match operation {
            0 => document.append_child(foreign_root, fresh),
            1 => document.append_child(root, foreign_fresh),
            2 => document.append_child_fresh(foreign_root, fresh),
            3 => document.append_child_fresh(root, foreign_fresh),
            4 => document.detach(foreign_root),
            5 => document.insert_before(foreign_root, fresh),
            6 => document.insert_before(first, foreign_fresh),
            7 => {
                document
                    .set_attribute_qualified(foreign_root, None, None, "a", "value")
                    .unwrap();
            }
            8 => {
                let _ = document.append_sink(foreign_root);
            }
            9 => {
                document
                    .write_to(foreign_root, &mut OriginProbe::default())
                    .unwrap();
            }
            10 => document.append_child_fresh_anywhere(foreign_root, fresh),
            11 => {
                let _ = NodeMut::new(&mut document, foreign_root);
            }
            _ => unreachable!(),
        }));
        assert!(
            result.is_err(),
            "operation {operation} accepted a foreign handle"
        );
        assert_eq!(document.to_xml_string().unwrap(), original);
    }
}

#[test]
fn scoped_id_owner_ranges_do_not_accept_the_previous_elements_declared_attribute() {
    let mut document = parse("<r><a/><b/></r>");
    let children: Vec<_> = document
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .map(ElementRef::handle)
        .collect();
    document
        .edit_element(children[0])
        .unwrap()
        .set_attribute("first", "A")
        .unwrap();
    document
        .edit_element(children[1])
        .unwrap()
        .set_attribute("first", "not-an-id")
        .unwrap();
    document
        .edit_element(children[1])
        .unwrap()
        .set_attribute("second", "B")
        .unwrap();
    document
        .absorb_declared_id_names(&[
            crate::model::DeclaredIdAttribute::new("a", "first"),
            crate::model::DeclaredIdAttribute::new("b", "second"),
        ])
        .unwrap();
    assert_eq!(
        document.element_by_id("A").map(ElementRef::local_name),
        Some("a")
    );
    assert_eq!(
        document.element_by_id("B").map(ElementRef::local_name),
        Some("b")
    );
    assert!(document.element_by_id("not-an-id").is_none());
}

#[test]
fn relative_element_insertion_preserves_the_original_tree_when_node_capacity_is_exhausted() {
    for operation in 0..3 {
        let mut document = parse("<r><old/></r>");
        let old = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        document.limits.nodes = document.nodes.len();
        let mut editor = document.edit(old).unwrap();
        let result = match operation {
            0 => editor.insert_element_before("new"),
            1 => editor.insert_element_after("new"),
            _ => editor.replace_with_element("new"),
        };
        assert!(matches!(
            result,
            Err(NodeAccessError::CapacityExceeded { .. })
        ));
        assert_eq!(document.to_xml_string().unwrap(), "<r><old></old></r>");
    }
}

#[test]
fn rejected_leaf_creation_does_not_retain_payloads_and_exact_node_capacity_is_usable() {
    for kind in [
        NodeKind::Text,
        NodeKind::CData,
        NodeKind::Comment,
        NodeKind::ProcessingInstruction,
        NodeKind::DocumentType,
    ] {
        let mut document = Document::new().unwrap();
        let initial = document.nodes.len();
        let make = |document: &mut Document| match kind {
            NodeKind::Text => document.create_text_handle("x"),
            NodeKind::CData => document.create_cdata_handle("x"),
            NodeKind::Comment => document.create_comment_handle("x"),
            NodeKind::ProcessingInstruction => document.create_pi_handle("target", "x"),
            NodeKind::DocumentType => document.alloc_doctype(DoctypeData {
                name: "r".into(),
                public_id: None,
                system_id: None,
            }),
            _ => unreachable!(),
        };
        document.limits.nodes = initial;
        assert!(
            matches!(
                make(&mut document),
                Err(NodeAccessError::CapacityExceeded { .. })
            ),
            "{kind:?}"
        );
        assert_eq!(document.nodes.len(), initial, "{kind:?}");
        assert_eq!(document.text_arena, "", "{kind:?}");
        assert!(document.pis.is_empty(), "{kind:?}");
        assert!(document.doctypes.is_empty(), "{kind:?}");
        document.limits.nodes = initial + 1;
        let node = make(&mut document).unwrap();
        assert_eq!(document.kind(node), kind);
        assert_eq!(document.nodes.len(), initial + 1);
    }
}

#[test]
fn text_and_name_failures_during_creation_and_copy_remain_errors() {
    let source = parse("<r a='attribute'>text<![CDATA[cdata]]><!--comment--></r>");
    for node in source.nodes.iter().filter(|node| {
        matches!(
            node.data,
            NodeData::Attribute { .. }
                | NodeData::Text(_)
                | NodeData::CData(_)
                | NodeData::Comment(_)
        )
    }) {
        let mut target = Document::new().unwrap();
        target.limits.text_length = 0;
        assert!(matches!(
            target.clone_node_data(&node.data, &source, &mut |_, atom| atom),
            Err(NodeAccessError::CapacityExceeded { .. })
        ));
        assert_eq!(target.text_arena, "");
    }
    let mut document = Document::new().unwrap();
    document.limits.text_length = 0;
    assert!(matches!(
        document.create_cdata("payload"),
        Err(NodeAccessError::CapacityExceeded { .. })
    ));
    document.limits.nodes = document.nodes.len();
    assert!(matches!(
        document.create_pi("target", "payload"),
        Err(NodeAccessError::CapacityExceeded { .. })
    ));
    assert_eq!(
        source.to_xml_string().unwrap(),
        "<r a=\"attribute\">textcdata<!--comment--></r>"
    );
}

#[test]
fn dec10_late_copying_a_real_cdata_node_returns_text_admission_failure() {
    let mut source = Document::new().unwrap();
    let handle = source.create_cdata_handle("cdata payload").unwrap();
    let data = &source.node(handle).data;
    assert!(matches!(data, NodeData::CData(_)));
    let mut target = Document::new().unwrap();
    target.limits.text_length = 4;
    assert!(matches!(
        target.clone_node_data(data, &source, &mut |_, atom| atom),
        Err(NodeAccessError::CapacityExceeded { .. })
    ));
    assert_eq!(target.text_arena, "");
    target.limits.text_length = "cdata payload".len();
    let NodeData::CData(copied) = target
        .clone_node_data(data, &source, &mut |_, atom| atom)
        .unwrap()
    else {
        unreachable!("CDATA copy retains its node kind")
    };
    assert_eq!(target.text_value(copied), "cdata payload");
}

#[cfg(feature = "std")]
#[test]
fn dec10_late_reader_fallback_returns_document_identity_exhaustion() {
    crate::dom::DocTag::with_identity_exhausted(|| {
        let error = Document::parse_in_memory_reader(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
            4,
            DocumentLimits::MAX,
        )
        .unwrap_err();
        assert!(error.to_string().contains("document identity"), "{error}");
    });
    assert_eq!(
        Document::parse_in_memory_reader(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
            4,
            DocumentLimits::MAX,
        )
        .unwrap()
        .to_xml_string()
        .unwrap(),
        "<r></r>"
    );
}

#[test]
fn append_element_ns_preserves_the_requested_prefix_in_names_and_serialized_xml() {
    let mut document = Document::new().unwrap();
    document
        .append_element_ns(Some("urn:orders"), Some("order"), "entry")
        .unwrap()
        .set_attribute("id", "42")
        .unwrap();
    let xml = document.to_xml_string().unwrap();
    assert!(xml.contains("<order:entry"), "{xml}");
    let reparsed = parse(&xml);
    let root = reparsed.document_element().unwrap();
    assert_eq!(root.namespace_uri(), Some("urn:orders"));
    assert_eq!(root.qname().prefix, Some("order"));
    assert_eq!(root.attribute("id").as_deref(), Some("42"));
}

#[test]
fn borrowed_raw_events_do_not_grant_unvalidated_text_the_parser_writer_fast_path() {
    let mut names = Interner::new();
    let root = names.intern("r");
    let raw = [
        crate::XmlEvent::StartDocument { declaration: None },
        crate::XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::new(None, root),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        },
        crate::XmlEvent::Text(crate::XmlText::from("\0")),
        crate::XmlEvent::EndElement {
            name: QName::local(root),
            expanded: ExpandedName::new(None, root),
        },
        crate::XmlEvent::EndDocument,
    ];
    let mut parser = crate::dom::EventParser::new().unwrap();
    for event in &raw {
        parser
            .push(&crate::model::XmlEvent::borrow_raw(event, &names))
            .unwrap();
    }
    let mut finish = parser.finish().unwrap();
    let crate::dom::ParserItem::Complete(document) = finish.next_item().unwrap().unwrap() else {
        unreachable!()
    };
    document
        .to_xml_string()
        .expect_err("raw borrowed text must be checked before writing XML");
    document
        .clone_deep()
        .unwrap()
        .to_xml_string()
        .expect_err("copying raw events must not grant parser trust");
}

#[test]
fn copied_edited_text_is_validated_and_empty_copies_can_release_their_spare_capacity() {
    let mut document = parse("<r/>");
    let root = document.document_element_handle().unwrap().as_node();
    NodeMut::new(&mut document, root).append_text("\0").unwrap();
    document
        .clone_deep()
        .unwrap()
        .to_xml_string()
        .expect_err("copying an edit must retain checked serialization");
    let mut empty = parse("<r/>").clone_deep().unwrap();
    empty.shrink_to_fit();
    assert_eq!(empty.to_xml_string().unwrap(), "<r></r>");
}

#[test]
fn parsed_leaf_events_preserve_their_content_and_propagate_real_text_and_node_limits() {
    let events = [
        (
            crate::XmlEvent::Text(crate::XmlText::from("payload")),
            "payload",
        ),
        (
            crate::XmlEvent::CData(crate::XmlText::from("payload")),
            "<![CDATA[payload]]>",
        ),
        (
            crate::XmlEvent::Comment(crate::XmlText::from("payload")),
            "<!--payload-->",
        ),
        (
            crate::XmlEvent::ProcessingInstruction {
                target: crate::XmlText::from("target"),
                data: crate::XmlText::from("payload"),
            },
            "<?target payload?>",
        ),
        (
            crate::XmlEvent::EntityReference(crate::XmlText::from("e")),
            "&amp;e;",
        ),
    ];
    for (event, expected) in events {
        let mut sink = DocumentSink::new().unwrap();
        sink.start_element(None, "r", &[], &[]).unwrap();
        sink.parsed_event(&event).unwrap();
        sink.end_element(None, "r").unwrap();
        assert_eq!(
            sink.into_document().to_xml_string().unwrap(),
            format!("<r>{expected}</r>")
        );
        let mut sink = DocumentSink::new().unwrap();
        sink.start_element(None, "r", &[], &[]).unwrap();
        if matches!(event, crate::XmlEvent::ProcessingInstruction { .. }) {
            sink.doc.limits.nodes = sink.doc.nodes.len();
        } else {
            sink.doc.limits.text_length = 0;
        }
        assert!(
            matches!(
                sink.parsed_event(&event),
                Err(NodeAccessError::CapacityExceeded { .. })
            ),
            "{event:?}"
        );
    }
}

#[test]
fn splitting_names_propagates_independent_prefix_and_local_name_capacity_errors() {
    for prefix in [None, Some("prefix")] {
        let mut interner = Interner::new();
        interner.set_capacity_limits(interner.len(), interner.stored_bytes());
        assert!(matches!(
            DocumentSink::split(prefix, "missing", &mut interner),
            Err(NodeAccessError::CapacityExceeded { .. })
        ));
        assert!(interner.get("missing").is_none());
    }
}

#[test]
fn serialization_at_the_sampling_boundary_preserves_large_processing_instructions() {
    let instruction = format!("<?x {}?>", "p".repeat(5_000));
    let xml = format!("<r>{}{}</r>", "t".repeat(65_536), instruction.repeat(1_021));
    let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
        .expect("bounded large fixture");
    assert_eq!(document.to_xml_string().unwrap(), xml);
}

#[cfg(feature = "std")]
#[test]
fn identity_exhaustion_propagates_through_document_adapters_and_parser_constructors() {
    let source = parse("<r/>");
    let options = [
        crate::dom::DocumentOptions::default(),
        #[cfg(feature = "xinclude")]
        crate::dom::DocumentOptions::default().with_xinclude(crate::dom::XIncludeOptions::new()),
    ];
    crate::dom::DocTag::with_identity_exhausted(|| {
        assert!(
            Document::from_document(&source)
                .expect_err("identity exhaustion")
                .to_string()
                .contains("document identity")
        );
        assert!(
            crate::dom::DocumentIdentity::new()
                .expect_err("identity exhaustion")
                .to_string()
                .contains("document identity")
        );
        for options in &options {
            for error in [
                crate::dom::ByteParser::with_options(options).unwrap_err(),
                crate::dom::ByteParser::with_resource_requests(options).unwrap_err(),
                crate::dom::EventParser::with_options(options).unwrap_err(),
            ] {
                assert!(error.to_string().contains("document identity"), "{error}");
            }
            #[cfg(feature = "readonly-dom")]
            for error in [
                crate::dom::ReadOnlyByteParser::with_options(options).unwrap_err(),
                crate::dom::ReadOnlyByteParser::with_resource_requests(options).unwrap_err(),
                crate::dom::ReadOnlyEventParser::with_options(options).unwrap_err(),
            ] {
                assert!(error.to_string().contains("document identity"), "{error}");
            }
        }
    });
    assert_eq!(source.to_xml_string().unwrap(), "<r></r>");
}

#[test]
#[cfg(feature = "std")]
fn compaction_at_the_exact_offset_boundary_preserves_tail_extension_without_a_copy() {
    let mut document = Document::new().unwrap();
    let first = document.store_text(&"a".repeat(64)).unwrap();
    let last = document.store_text(&"b".repeat(32)).unwrap();
    document.limits.text_offset = 64;
    document.rebuild_text_arena(None).unwrap();
    TEXT_SCRATCH_CAPACITY.with(|capacity| capacity.set(0));
    document.append_text(last, "c").unwrap();
    assert_eq!(document.text_value(first), "a".repeat(64));
    assert_eq!(document.text_value(last), format!("{}c", "b".repeat(32)));
    assert_eq!(TEXT_SCRATCH_CAPACITY.with(Cell::get), 0);
}

#[test]
#[cfg(feature = "std")]
fn finalization_releases_requested_and_material_slack_but_preserves_small_optional_reserves() {
    for (shrink, spare, released) in [(false, 13, false), (true, 13, true), (false, 1000, true)] {
        let mut document = parse("<r/>");
        document.nodes.reserve(spare);
        let before = document.nodes.capacity();
        let ((), work) = campaign_work::observe(|| document.finalize_parse_inner(shrink, true));
        assert_eq!(
            document.nodes.capacity(),
            if released {
                document.nodes.len()
            } else {
                before
            }
        );
        for (capacity, length) in [
            {
                let order = document.child_order.as_ref().unwrap();
                (order.capacity(), order.len())
            },
            {
                let counts = document.child_attribute_counts.as_ref().unwrap();
                (counts.capacity(), counts.len())
            },
        ] {
            assert_eq!(capacity, length);
        }
        assert_eq!(
            work.get(&Work::DocumentShrink).copied().unwrap_or_default(),
            usize::from(released)
        );
        assert_eq!(document.to_xml_string().unwrap(), "<r></r>");
    }
}

#[test]
#[cfg(feature = "std")]
fn parser_capacity_hints_cover_sparse_reader_inputs_and_simple_xml_keeps_its_fast_path() {
    let input = format!("<r><!--{}-->{}</r>", "x".repeat(65536), "<a/>".repeat(100));
    let (document, work) = campaign_work::observe(|| {
        Document::parse_in_memory_reader(
            StringEventReader::from_str(&input),
            input.len(),
            DocumentLimits::MAX,
        )
        .unwrap()
    });
    assert!(
        work[&Work::DocumentReaderReservation] >= document.nodes.len(),
        "a sparse large input must not start from a one-row reservation"
    );
    assert_eq!(
        document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .count(),
        100
    );
    let (document, work) =
        campaign_work::observe(|| Document::parse_str_internal("<r><a/>text</r>").unwrap());
    assert_eq!(document.root().as_node().string_value(), "text");
    assert_eq!(work.get(&Work::DocumentSimpleFastPath), Some(&1));
    assert_eq!(work.get(&Work::DocumentReaderReservation), None);
}

#[test]
#[cfg(feature = "std")]
fn name_grouping_keeps_linear_storage_and_shrinks_both_lookup_columns() {
    use core::fmt::Write as _;
    let mut xml = String::from("<e0>");
    for name in 1..32 {
        write!(&mut xml, "<e{name}/>").unwrap();
    }
    xml.push_str("</e0>");
    let mut document = parse(&xml);
    document.mark_mutated();
    let (lookup, work) = campaign_work::observe(|| document.build_element_name_rows());
    assert_eq!(lookup.names.len(), 32);
    assert_eq!(lookup.nodes.len(), 32);
    assert!(work[&Work::ElementNameGroupPeak] <= lookup.names.len());
    assert!(
        work.get(&Work::ElementNameGroupGrowth)
            .copied()
            .unwrap_or_default()
            <= 1
    );
    for (name, positions) in &lookup.names {
        assert_eq!(positions.len(), 1);
        let position = lookup.nodes[positions.start];
        assert_eq!(
            document
                .storage_expanded_name(position.get() as usize)
                .unwrap()
                .local,
            *name
        );
    }
    let document = parse("<r><a/><b/><a/><a/></r>");
    let lookup = document.build_element_name_rows();
    assert_eq!(lookup.names.capacity(), lookup.names.len());
    assert_eq!(lookup.nodes.capacity(), lookup.nodes.len());
}

#[test]
#[cfg(feature = "std")]
fn declared_id_deduplication_bounds_linear_work_and_avoids_premature_set_allocations() {
    let mut document = Document::new().unwrap();
    let names: Vec<_> = (0..128)
        .map(|index| {
            IdAttribute::Global(ExpandedName::no_namespace(
                document.interner.intern(format!("key{index}")),
            ))
        })
        .collect();
    let ((), work) = campaign_work::observe(|| document.declare_ids(names.iter().copied()));
    assert_eq!(document.id_attributes, names);
    assert!(work[&Work::DeclaredIdLinearScan] < names.len() * 2);
    assert!(work.contains_key(&Work::DeclaredIdSetInsert));
    let before = document.id_attributes.clone();
    document.declare_ids(names.iter().copied().rev().cycle().take(256));
    assert_eq!(
        document.id_attributes, before,
        "the set must be seeded with declarations from earlier calls"
    );
    let extra = IdAttribute::Global(ExpandedName::no_namespace(
        document.interner.intern("extra"),
    ));
    let ((), work) = campaign_work::observe(|| document.declare_ids([extra]));
    assert_eq!(document.id_attributes.last(), Some(&extra));
    assert_eq!(work.get(&Work::DeclaredIdSetSeed), None);
    assert_eq!(work.get(&Work::DeclaredIdSetInsert), None);
    let mut small = Document::new().unwrap();
    let names: Vec<_> = (0..6)
        .map(|index| {
            IdAttribute::Global(ExpandedName::no_namespace(
                small.interner.intern(format!("key{index}")),
            ))
        })
        .collect();
    small.declare_ids(names.iter().copied());
    let ((), work) =
        campaign_work::observe(|| small.declare_ids(names.iter().copied().cycle().take(64)));
    assert_eq!(small.id_attributes, names);
    assert_eq!(work.get(&Work::DeclaredIdSetInsert), None);
}

#[test]
#[cfg(feature = "std")]
fn prepared_name_domains_and_empty_id_queries_do_not_rescan_the_arena() {
    let source = parse("<r xmlns:p='urn:p' p:a='value'><a/><b/></r>");
    let mut target = Document::new().unwrap();
    target.interner.clone_from(&source.interner);
    let ((), work) = campaign_work::observe(|| target.check_copy_capacity(&source).unwrap());
    assert_eq!(work.get(&Work::NameAdmission), None);
    let mut source = parse("<r a='value'><a b='value'/></r>");
    let ((), work) = campaign_work::observe(|| source.build_id_index_for_names(&[]));
    assert_eq!(work.get(&Work::NativeIdAttributeScan), None);
    assert_eq!(source.id_index.as_deref(), Some([].as_slice()));
}

#[test]
fn global_id_metadata_survives_the_no_xml_id_name_path_and_non_id_gaps() {
    let mut document = parse("<r><a key='first'/><gap ordinary='value'/><b key='last'/></r>");
    assert!(document.interner.get("id").is_none());
    document.declare_id_attribute(None, "key").unwrap();
    document.build_id_index();
    for (value, element) in [("first", "a"), ("last", "b")] {
        assert_eq!(
            document
                .element_by_id(value)
                .unwrap()
                .as_node()
                .local_name(),
            Some(element)
        );
    }
    assert!(document.element_by_id("value").is_none());
}

#[test]
fn malformed_copied_declaration_domains_return_metadata_errors_instead_of_resolving_foreign_atoms()
{
    for namespace_bad in [false, true] {
        let mut source = parse("<r key='value'/>");
        let local = source.interner.get("key").unwrap();
        let mut foreign = source.interner.clone();
        let outside = foreign.intern("outside-the-source-domain");
        assert_eq!(outside.index() as usize, source.interner.len());
        source.id_attributes = vec![IdAttribute::Global(if namespace_bad {
            ExpandedName::new(Some(outside), local)
        } else {
            ExpandedName::no_namespace(outside)
        })];
        assert_eq!(
            Document::from_document(&source).unwrap_err(),
            NodeAccessError::InvalidMetadata
        );
    }
}

#[test]
fn plain_attribute_lookup_skips_same_local_names_in_a_namespace() {
    let document = parse("<r xmlns:p='urn:p' p:a='wrong' a='right'/>");
    let root = document.document_element_handle().unwrap().as_node();
    assert_eq!(document.attribute(root, "a"), Some("right"));
    assert_eq!(
        document
            .document_element()
            .unwrap()
            .attribute("a")
            .as_deref(),
        Some("right")
    );
}

#[test]
#[cfg(feature = "std")]
fn trusted_serialization_keeps_the_prevalidated_writer_without_revalidating_a_large_text_run() {
    let xml = format!("<r>{}</r>", "x".repeat(32768));
    let document = parse(&xml);
    let (actual, work) = campaign_work::observe(|| document.to_xml_string().unwrap());
    assert_eq!(actual, xml);
    assert_eq!(work.get(&Work::DocumentUncheckedWrite), Some(&1));
}

#[test]
fn namespaced_element_admission_checks_a_new_local_name_before_interning() {
    let mut document = parse("<r/>");
    document
        .interner
        .set_capacity_limits(document.interner.len(), usize::MAX);
    let before = document.nodes.len();
    assert_eq!(
        document
            .create_element_ns_handle(None::<&str>, None::<&str>, "new-local")
            .unwrap_err(),
        NodeAccessError::CapacityExceeded {
            resource: "name interner"
        }
    );
    assert_eq!(document.nodes.len(), before);
    assert!(document.interner.get("new-local").is_none());
}

#[test]
#[cfg(feature = "std")]
fn finishing_a_builder_refreshes_a_previously_materialized_name_lookup() {
    let mut document = parse("<r/>");
    let _ = document.element_name_rows();
    let parent = document.document_element_handle().unwrap().as_node();
    let child = document.create_element_handle("added").unwrap();
    document.append_child_fresh(parent, child);
    document.finalize_parse_inner(false, true);
    let name = document.interner.get("added").unwrap();
    assert_eq!(
        document.element_name_rows().named(name),
        [child.storage_index()]
    );
}

#[test]
#[cfg(all(feature = "std", feature = "xinclude"))]
fn name_lookup_eligibility_handles_cached_and_reordered_workspaces() {
    let mut fresh = Document::new().unwrap();
    let root = fresh.create_element_handle("r").unwrap();
    fresh.append_child_fresh(fresh.root_handle().as_node(), root);
    let target = fresh.create_element_handle("target").unwrap();
    fresh.append_child_fresh(root, target);
    let _ = fresh.element_name_rows();
    let name = fresh.interner.get("target").unwrap();
    assert_eq!(
        fresh.descendant_element_handles_named(root, name, false),
        Some(vec![target])
    );
    let mut document = parse("<r><a><hit/></a><b><hit/></b></r>");
    let root = document.document_element_handle().unwrap().as_node();
    let a = document.cursor_first_child(root).unwrap();
    let b = document.cursor_next_sibling(a).unwrap();
    let moved = document.cursor_first_child(b).unwrap();
    document.append_child(a, moved);
    document.mark_mutated();
    document.build_element_name_index();
    let name = document.interner.get("hit").unwrap();
    assert_eq!(
        document.descendant_element_handles_named(a, name, false),
        None
    );
    assert_eq!(document.cursor_children(a).count(), 2);
}

#[test]
#[cfg(feature = "std")]
fn namespace_materialization_skips_completed_plans_and_never_undo_logs_base_bindings() {
    use core::fmt::Write as _;
    let mut declarations = String::new();
    for index in 0..64 {
        write!(&mut declarations, " xmlns:p{index}='urn:{index}'").unwrap();
    }
    let mut document = parse(&format!("<r{declarations}/>"));
    let ((), work) = campaign_work::observe(|| document.materialize_namespace_nodes().unwrap());
    assert_eq!(work.get(&Work::NamespaceUndoPeak), Some(&0));
    let before = document.nodes.len();
    let revision = document.revision();
    let ((), work) = campaign_work::observe(|| document.materialize_namespace_nodes().unwrap());
    assert_eq!(work.get(&Work::NamespaceMaterializationWalk), None);
    assert_eq!(document.nodes.len(), before);
    assert_eq!(document.revision(), revision);
    let detached = document.create_text_handle("detached").unwrap();
    let _element = document.create_element_handle("detached-element").unwrap();
    let ((), work) = campaign_work::observe(|| document.materialize_namespace_nodes().unwrap());
    assert_eq!(work.get(&Work::NamespaceMaterializationWalk), Some(&2));
    assert!(document.cursor_parent(detached).is_none());
}

#[test]
fn partial_namespace_materialization_reuses_current_owners_and_keeps_source_preorder() {
    let mut document = parse("<r xmlns:p='urn:p'><a/><b><c/></b></r>");
    document.materialize_namespace_nodes().unwrap();
    let root = document.document_element_handle().unwrap().as_node();
    let original = document.cursor_namespaces_in_scope(root);
    let _detached = document.create_element_handle("detached").unwrap();
    document.materialize_namespace_nodes().unwrap();
    assert_eq!(document.cursor_namespaces_in_scope(root), original);
    let owners: Vec<_> = iter::once(root)
        .chain(document.cursor_descendants(root))
        .filter(|&node| document.kind(node) == NodeKind::Element)
        .collect();
    let starts: Vec<_> = owners
        .into_iter()
        .map(|owner| {
            document.scope_ns[&owner.storage_index()]
                .positions()
                .next()
                .unwrap()
        })
        .collect();
    assert!(starts.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
#[cfg(feature = "std")]
fn repaired_id_queries_restart_their_budget_and_release_stale_tables_after_each_edit() {
    for warm_queries in [1, MUTATED_ID_INDEX_THRESHOLD] {
        let mut document = parse("<r><item xml:id='old'/></r>");
        let root = document.document_element_handle().unwrap().as_node();
        let item = document.cursor_first_child(root).unwrap();
        document.mark_mutated();
        for _ in 0..warm_queries {
            assert!(document.element_by_id("old").is_some());
        }
        document
            .set_attribute_qualified(item, Some(XML_NS_URI), Some("xml"), "id", "new")
            .unwrap();
        assert!(
            document
                .repaired_id_indexes
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
        );
        for _ in 0..MUTATED_ID_INDEX_THRESHOLD - 1 {
            assert!(document.element_by_id("new").is_some());
            assert_eq!(
                document.repaired_id_revision.load(AtomicOrdering::Relaxed),
                NO_REPAIRED_ID_REVISION
            );
        }
        assert!(document.element_by_id("new").is_some());
        assert_eq!(
            document.repaired_id_revision.load(AtomicOrdering::Relaxed),
            document.revision()
        );
        document.mark_mutated();
        assert!(
            document
                .repaired_id_indexes
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
        );
        assert_eq!(document.mutated_id_queries.load(AtomicOrdering::Relaxed), 0);
    }
}

#[test]
#[cfg(feature = "std")]
fn importing_materialized_trees_enables_repaired_lookup_caching_for_the_new_forest() {
    let mut document = parse("<r><item xml:id='main'/></r>");
    let mut imported = parse(&format!(
        "<s><item xml:id='external'>{}</item></s>",
        "x".repeat(65536)
    ));
    imported.materialize_namespace_nodes().unwrap();
    let external = document.append_document(&imported).unwrap();
    for _ in 0..MUTATED_ID_INDEX_THRESHOLD {
        assert!(document.element_by_id("main").is_some());
        assert!(document.element_by_id("external").is_none());
    }
    assert_eq!(
        document.repaired_id_revision.load(AtomicOrdering::Relaxed),
        document.revision()
    );
    assert_eq!(
        document
            .resolve_document(external)
            .unwrap()
            .as_node()
            .string_value()
            .len(),
        65536
    );
    let (xml, work) = campaign_work::observe(|| document.to_xml_string().unwrap());
    assert_eq!(xml, "<r><item xml:id=\"main\"></item></r>");
    assert!(work[&Work::DocumentCheckedReservation] <= xml.len());
}

#[test]
#[cfg(feature = "dsig")]
fn even_empty_namespace_materialization_expires_preexisting_edit_observers() {
    let mut document = Document::new().unwrap();
    let observer = document.edit_observer();
    assert!(observer.unchanged());
    document.materialize_namespace_nodes().unwrap();
    assert!(!observer.unchanged());
    assert_eq!(document.nodes.len(), 2);
}

#[test]
fn reparenting_invalidates_materialized_namespace_answers_from_the_former_ancestors() {
    let mut document =
        parse("<r><left xmlns:p='urn:left'><moving/></left><right xmlns:p='urn:right'/></r>");
    let root = document.document_element_handle().unwrap().as_node();
    let left = document.cursor_first_child(root).unwrap();
    let right = document.cursor_next_sibling(left).unwrap();
    let moving = document.cursor_first_child(left).unwrap();
    document.materialize_namespace_nodes().unwrap();
    document.append_child(right, moving);
    document.mark_mutated();
    let namespaces = document.cursor_namespaces_in_scope(moving);
    assert!(namespaces.into_iter().any(|node| {
        document
            .namespace_binding(node)
            .is_some_and(|(prefix, uri)| {
                prefix.is_some_and(|prefix| document.interner.resolve(prefix) == "p")
                    && document.interner.resolve(uri) == "urn:right"
            })
    }));
}

#[cfg(feature = "std")]
std::thread_local! {
    static TEXT_SCRATCH_CAPACITY: Cell<usize> = const { Cell::new(0) };
}

#[cfg(feature = "std")]
pub(super) fn record_text_scratch_capacity(capacity: usize) {
    TEXT_SCRATCH_CAPACITY.with(|record| record.set(capacity));
}

fn parse(xml: &str) -> Document {
    Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap()
}

#[test]
fn debug_retains_text_pi_and_doctype_fields() {
    let doc = parse("<!DOCTYPE r><?target data?><r>abc</r>");
    let debug = format!("{doc:?}");
    for label in [
        "text_values: 1",
        "processing_instructions: [",
        "doctypes: [",
    ] {
        assert!(debug.contains(label), "{debug}");
    }
    assert!(debug.contains("target"));
    assert!(debug.contains("data"));
}

#[test]
fn copied_unused_namespace_declarations_still_need_name_capacity() {
    let source = parse("<r xmlns:missing='urn:only-a-declaration'/>");
    let mut target = parse("<r/>");
    target
        .interner
        .set_capacity_limits(target.interner.len(), usize::MAX);
    target
        .check_copy_capacity(&source)
        .expect_err("unused declarations are copied too");
    let mut target = parse("<r xmlns:missing='urn:already-present'/>");
    target
        .interner
        .set_capacity_limits(target.interner.len(), usize::MAX);
    target
        .check_copy_capacity(&source)
        .expect_err("an existing prefix does not admit a new declaration-only URI");
}

#[test]
fn clone_deep_propagates_copy_capacity_failure_after_reordered_text_replacement() {
    let mut doc = parse("<r><a>aa</a><b>bb</b></r>");
    doc.limits = DocumentLimits {
        text_offset: 2,
        text_length: 4,
        text_bytes: 6,
        ..DocumentLimits::MAX
    };
    let root = doc.document_element_handle().unwrap();
    let first_child = doc.cursor_first_child(root.as_node()).unwrap();
    let first_text = doc.cursor_first_child(first_child).unwrap();
    let text_id = match doc.node(first_text).data {
        NodeData::Text(text_id) => text_id,
        other => {
            assert!(matches!(other, NodeData::Text(_)), "expected text node");
            return;
        }
    };
    doc.replace_text(text_id, "aaaa").unwrap();
    let err = doc
        .clone_deep()
        .expect_err("node-order copy exceeds text_offset limit after arena rebuild");
    assert_eq!(err, capacity_error("text arena"));
}

#[test]
fn admitted_text_reuses_offsets_until_either_physical_arena_limit_requires_compaction() {
    for (offset, bytes, compacted) in [(2, 3, false), (3, 4, false), (1, 4, true)] {
        let mut doc = Document::new().unwrap();
        let previous = doc.store_text("a").unwrap();
        doc.replace_text(previous, "b").unwrap();
        assert_eq!(doc.text_garbage, 1);
        doc.limits.text_offset = offset;
        doc.limits.text_bytes = bytes;
        let added = doc.store_text("c").unwrap();
        assert_eq!(doc.text_value(previous), "b");
        assert_eq!(doc.text_value(added), "c");
        assert_eq!(
            doc.text_values[added.index()].start,
            if compacted { 1 } else { 2 }
        );
        assert_eq!(doc.text_garbage, usize::from(!compacted));
        assert_eq!(doc.text_arena.len(), if compacted { 2 } else { 3 });
    }
}

#[test]
fn copy_preflight_counts_names_used_only_by_each_part_of_an_id_declaration() {
    for missing in ["global", "element", "attribute"] {
        let mut source = Document::new().unwrap();
        let absent = source.interner.intern("not-yet-imported");
        let shared = source.interner.intern("already-imported");
        source.id_attributes.push(match missing {
            "global" => IdAttribute::Global(ExpandedName::no_namespace(absent)),
            "element" => IdAttribute::Scoped {
                element: absent,
                attribute: shared,
            },
            "attribute" => IdAttribute::Scoped {
                element: shared,
                attribute: absent,
            },
            _ => unreachable!(),
        });
        let mut target = Document::new().unwrap();
        target.interner.intern("divergent-first-name");
        target.interner.intern("already-imported");
        target
            .interner
            .set_capacity_limits(target.interner.len(), usize::MAX);
        target
            .check_copy_capacity(&source)
            .expect_err("declaration-only name exceeds target capacity");
    }
}

#[test]
#[cfg(any(feature = "xsd", feature = "schematron"))]
fn diagnostic_sibling_positions_count_only_matching_expanded_element_names() {
    let doc = parse("<r><a/><b/><p:a xmlns:p='urn:p'/><!--gap--><a/></r>");
    let last = doc
        .document_element()
        .unwrap()
        .as_node()
        .children()
        .last()
        .unwrap();
    assert_eq!(last.diagnostic_path_steps(), ["r[1]", "a[2]"]);
}

#[test]
fn serialization_estimation_counts_default_namespaces_and_absent_doctype_identifiers() {
    let xml = format!(
        "<!DOCTYPE r><r xmlns='urn:default'>{}{}</r>",
        "x".repeat(65536),
        "<a/>".repeat(96),
    );
    let doc = parse(&xml);
    let serialized = doc.to_xml_string().unwrap();
    let implicit_xml = XML_NS_URI.len() + " xmlns:xml=\"\"".len();
    let doctype_allowance = ("r".len() + 32) - serialized.find("<r ").unwrap();
    let bytes = serialized.len() + implicit_xml + doctype_allowance;
    assert_eq!(doc.serialization_size_hint(), bytes + bytes / 32 + 64);
}

#[test]
fn serialization_estimation_samples_separate_blocks_in_a_large_uniform_tree() {
    let doc = parse(&format!("<r>{}</r>", "<a/>".repeat(4093)));
    assert_eq!(doc.nodes.len(), 4096);
    let element_markup = "<a></a>".len();
    let xml_namespace = XML_NS_URI.len() + " xmlns:xml=\"\"".len();
    let first_block = 62 * element_markup + xml_namespace;
    let remaining_blocks = 15 * 64 * element_markup;
    let markup = 4 * (first_block + remaining_blocks);
    assert_eq!(doc.serialization_size_hint(), markup + markup / 32 + 64);
}

#[cfg(target_pointer_width = "32")]
#[test]
fn exact_sampling_cutoff_does_not_overflow_the_full_scan_on_32_bit_targets() {
    let local = "a".repeat(3000);
    let doc = parse(&format!(
        "<r>{}{}</r>",
        "x".repeat(65536),
        format!("<{local}/>").repeat(1020),
    ));
    assert_eq!(doc.nodes.len(), 1024);
    let markup =
        1020 * (2 * local.len() + 5) + "<r></r>".len() + XML_NS_URI.len() + " xmlns:xml=\"\"".len();
    let bytes = 65536 + markup;
    assert_eq!(doc.serialization_size_hint(), bytes + bytes / 32 + 64);
}

#[test]
fn replacement_rejects_a_per_value_limit_before_changing_existing_text() {
    let mut doc = Document::new().unwrap();
    let value = doc.store_text("ok").unwrap();
    doc.limits.text_length = 2;
    assert_eq!(
        doc.replace_text(value, "too long"),
        Err(capacity_error("text arena"))
    );
    assert_eq!(doc.text_value(value), "ok");
    assert_eq!(doc.text_arena, "ok");
}

#[test]
fn text_compaction_obeys_both_garbage_thresholds_and_forced_zero_work() {
    for (garbage, live, force, compact) in [
        (0, 3, true, false),
        (65535, 1, false, false),
        (65536, 1, false, true),
        (65536, 65536, false, true),
        (65536, 65537, false, false),
        (1, 3, true, true),
    ] {
        let mut doc = Document::new().unwrap();
        let dead = doc.store_text(&"g".repeat(garbage)).unwrap();
        let kept = doc.store_text(&"x".repeat(live)).unwrap();
        doc.text_values[dead.index()] = TextValue::new(0, 0);
        doc.text_garbage = garbage;
        let original = doc.text_arena.as_ptr();
        doc.compact_text_arena(force);
        assert_eq!(
            doc.text_arena.len(),
            live + if compact { 0 } else { garbage },
            "garbage={garbage}, live={live}, force={force}"
        );
        assert_eq!(doc.text_value(kept), "x".repeat(live));
        if !compact {
            assert_eq!(doc.text_arena.as_ptr(), original);
        }
    }
}

#[test]
fn parse_arena_slack_is_material_at_the_exact_byte_boundary() {
    for spare in [32767, 32768, 32769] {
        let mut doc = parse("<r/>");
        doc.shrink_to_fit();
        doc.text_arena = String::with_capacity(spare);
        assert_eq!(doc.has_material_parse_arena_slack(), spare >= 32768);
    }
    for arena in ["values", "names", "order", "counts"] {
        let mut doc = parse("<r/>");
        doc.shrink_to_fit();
        match arena {
            "values" => {
                doc.text_values = Vec::with_capacity(32768 / size_of::<TextValue>());
            }
            "names" => {
                let mut names = doc.build_element_name_rows();
                names.nodes.reserve_exact(32768 / size_of::<NodeIndex>());
                #[cfg(feature = "std")]
                assert!(doc.elem_name_index.set(names).is_ok());
                #[cfg(not(feature = "std"))]
                {
                    doc.elem_name_index.replace(names);
                }
            }
            "order" => {
                doc.child_order = Some(Vec::with_capacity(32768 / size_of::<NodeIndex>()));
            }
            "counts" => {
                doc.child_attribute_counts = Some(Vec::with_capacity(32768 / size_of::<u32>()));
            }
            _ => unreachable!(),
        }
        assert!(doc.has_material_parse_arena_slack(), "{arena}");
    }
}

#[test]
fn explicit_shrinking_compacts_small_garbage_and_releases_node_and_index_reservations() {
    let mut doc = parse("<r id='x'>old</r>");
    let value = doc.store_text("retired").unwrap();
    doc.replace_text(value, "new").unwrap();
    assert!(doc.text_garbage > 0);
    doc.nodes.reserve(100);
    doc.declare_id_attribute(None, "id").unwrap();
    doc.build_id_index();
    doc.id_index.as_mut().unwrap().reserve(100);
    let expected = doc.to_xml_string().unwrap();
    doc.shrink_to_fit();
    assert_eq!(doc.text_garbage, 0);
    assert_eq!(doc.nodes.capacity(), doc.nodes.len());
    let index = doc.id_index.as_ref().unwrap();
    assert_eq!(index.capacity(), index.len());
    assert_eq!(doc.to_xml_string().unwrap(), expected);
}

#[test]
fn streamed_and_parse_reservations_cover_the_admitted_batches() {
    let mut doc = Document::new().unwrap();
    doc.nodes.shrink_to_fit();
    let nodes = doc.nodes.len();
    doc.reserve_streamed(3, 100);
    assert!(doc.nodes.capacity() - nodes >= 100);
    let previous_nodes = doc.nodes.capacity();
    doc.reserve_streamed(3, 100);
    assert_eq!(doc.nodes.capacity(), previous_nodes);
    let text_values = doc.text_values.len();
    let text_bytes = doc.text_arena.len();
    doc.reserve_parse_capacity(doc.nodes.len() + 200, 200, 200);
    assert!(doc.nodes.capacity() >= doc.nodes.len() + 200);
    assert!(doc.text_values.capacity() >= text_values + 200);
    assert!(doc.text_arena.capacity() >= text_bytes + 200);
}

#[test]
fn owned_attribute_admission_checks_exactly_one_additional_node() {
    for spare_nodes in [0, 1] {
        let mut doc = parse("<r/>");
        let owner = doc.document_element_handle().unwrap().as_node();
        let local = doc.interner.intern("attr");
        let value = doc.store_text("value").unwrap();
        let before = doc.nodes.len();
        doc.limits.nodes = before + spare_nodes;
        let result = doc.alloc_owned(
            owner,
            None,
            NodeData::Attribute {
                name: QName::local(local),
                expanded: ExpandedName::no_namespace(local),
                value,
            },
        );
        if spare_nodes == 0 {
            assert_eq!(result, Err(capacity_error("node arena")));
            assert_eq!(doc.nodes.len(), before);
            assert_eq!(doc.attribute(owner, "attr"), None);
        } else {
            let attribute = result.unwrap();
            assert_eq!(
                doc.resolve(attribute).unwrap().parent().unwrap().handle(),
                owner
            );
            assert_eq!(doc.attribute(owner, "attr"), Some("value"));
            assert_eq!(doc.nodes.len(), before + 1);
        }
    }
}

#[test]
fn appending_a_tree_checks_aggregate_node_capacity_before_mutating() {
    let mut doc = parse("<r>original</r>");
    let source = parse("<source><child>copied</child></source>");
    let before = doc.to_xml_string().unwrap();
    let nodes_before = doc.nodes.len();
    doc.limits.nodes = nodes_before + source.nodes.len() - 1;
    assert_eq!(
        doc.append_document(&source),
        Err(capacity_error("node arena")),
    );
    assert_eq!(doc.nodes.len(), nodes_before);
    assert_eq!(doc.to_xml_string().unwrap(), before);
    doc.limits.nodes += 1;
    let copied = doc.append_document(&source).unwrap();
    assert_eq!(
        doc.resolve_document(copied)
            .unwrap()
            .as_node()
            .string_value(),
        "copied",
    );
    assert_eq!(doc.to_xml_string().unwrap(), before);
}

#[test]
fn appending_a_tree_invalidates_both_materialized_and_lazy_element_indexes() {
    let mut doc = parse("<r><child/></r>");
    doc.name_index_status = NameIndexStatus::Eligible;
    let _ = doc.element_name_rows();
    assert!(doc.has_element_name_index());
    let source = parse("<other>copied</other>");
    let copied = doc.append_document(&source).unwrap();
    assert!(!doc.has_element_name_index());
    assert_eq!(
        doc.resolve_document(copied)
            .unwrap()
            .as_node()
            .string_value(),
        "copied"
    );
}

#[test]
fn materialized_namespace_nodes_keep_their_owning_elements_as_parents() {
    let mut doc = parse("<r xmlns:p='urn:p'><child/></r>");
    doc.materialize_namespace_nodes().unwrap();
    let owners: Vec<_> = doc
        .root()
        .as_node()
        .descendants()
        .filter(|node| node.kind() == NodeKind::Element)
        .map(NodeRef::handle)
        .collect();
    for owner in owners {
        let bindings = doc.cursor_namespaces_in_scope(owner);
        assert!(bindings.len() >= 2);
        for binding in bindings {
            let namespace = doc.resolve(binding).unwrap();
            assert_eq!(namespace.parent().unwrap().handle(), owner);
            assert_eq!(namespace.ancestors().next().unwrap().handle(), owner,);
        }
    }
}

#[test]
fn text_batch_and_total_arena_admission_reject_independent_limit_violations() {
    let mut doc = Document::new().unwrap();
    doc.limits.text_length = 3;
    doc.limits.text_bytes = 16;
    assert_eq!(
        doc.check_text_batch(["ab", "long"]),
        Err(capacity_error("text arena"))
    );
    let value = doc.store_text("abc").unwrap();
    doc.limits.text_bytes = 4;
    assert_eq!(doc.check_text_capacity(1), Ok(()));
    assert_eq!(
        doc.check_text_capacity(2),
        Err(capacity_error("text arena"))
    );
    doc.limits.text_bytes = 2;
    assert_eq!(
        doc.rebuild_text_arena(None),
        Err(capacity_error("text arena"))
    );
    assert_eq!(doc.text_value(value), "abc");
}

#[test]
fn compaction_accepts_an_empty_last_value_without_dividing_by_its_length() {
    let mut doc = Document::new().unwrap();
    let first = doc.store_text("live").unwrap();
    let empty = doc.store_text("").unwrap();
    doc.rebuild_text_arena(None).unwrap();
    assert_eq!(doc.text_value(first), "live");
    assert_eq!(doc.text_value(empty), "");
}

#[test]
fn removing_an_absent_annotation_type_preserves_other_annotations() {
    let mut doc = parse("<r/>");
    let root = doc.root.storage_index();
    doc.add_annotation_local(root, String::from("retained"));
    assert_eq!(doc.remove_annotation_local::<usize>(root), None);
    assert_eq!(
        doc.annotation_local::<String>(root).map(String::as_str),
        Some("retained")
    );
    assert_eq!(
        doc.remove_annotation_local::<String>(root).as_deref(),
        Some("retained")
    );
}

#[cfg(feature = "std")]
#[test]
fn identity_exhaustion_is_an_error_for_both_new_and_deep_cloned_documents() {
    let doc = parse("<r/>");
    crate::dom::doc_tag::DocTag::with_identity_exhausted(|| {
        assert_eq!(
            Document::new().unwrap_err(),
            capacity_error("document identity")
        );
        assert_eq!(
            doc.clone_deep().unwrap_err(),
            capacity_error("document identity")
        );
    });
}

#[cfg(feature = "std")]
#[test]
fn unknown_attribute_names_do_not_bypass_foreign_handle_checks() {
    let doc = parse("<r/>");
    let foreign = parse("<other/>");
    let root = foreign.document_element_handle().unwrap().as_node();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        doc.attribute(root, "never-interned")
    }))
    .expect_err("foreign handle");
    let past_end = doc.node_handle(u32::try_from(doc.nodes.len()).unwrap());
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        doc.check_provenance(past_end);
    }))
    .expect_err("past-end handle");
}

#[test]
fn replacing_and_appending_text_respects_inclusive_limits() {
    let mut doc = Document::new().unwrap();
    doc.limits.text_length = 4;
    doc.limits.text_bytes = 8;
    doc.limits.text_offset = 4;
    let a = doc.store_text("abcd").unwrap();
    let b = doc.store_text("wxyz").unwrap();
    doc.replace_text(a, "1234").unwrap();
    assert_eq!(doc.text_value(a), "1234");
    assert_eq!(doc.text_value(b), "wxyz");
    assert_eq!(
        doc.replace_text(a, "12345"),
        Err(capacity_error("text arena"))
    );
    assert_eq!(doc.text_value(a), "1234");

    let mut doc = Document::new().unwrap();
    doc.limits.text_length = 4;
    doc.limits.text_bytes = 6;
    let a = doc.store_text("ab").unwrap();
    let b = doc.store_text("xy").unwrap();
    doc.append_text(b, "zw").unwrap();
    assert_eq!(doc.text_value(a), "ab");
    assert_eq!(doc.text_value(b), "xyzw");
    assert_eq!(doc.append_text(b, "!"), Err(capacity_error("text arena")));
    assert_eq!(doc.text_value(b), "xyzw");
    doc.append_text(b, "").unwrap();
    assert_eq!(doc.text_garbage, 0);
    assert_eq!(doc.text_arena.len(), 6);

    for (offset, bytes) in [(4, 8), (usize::MAX, 6)] {
        let mut doc = Document::new().unwrap();
        let a = doc.store_text("ab").unwrap();
        let b = doc.store_text("xy").unwrap();
        doc.limits.text_offset = offset;
        doc.limits.text_bytes = bytes;
        doc.replace_text(a, "cd").unwrap();
        assert_eq!(doc.text_arena.len(), 6);
        assert_eq!(doc.text_garbage, 2);
        assert_eq!(doc.text_value(a), "cd");
        assert_eq!(doc.text_value(b), "xy");
    }

    for bytes in [4, 5] {
        let mut doc = Document::new().unwrap();
        let a = doc.store_text("a").unwrap();
        let b = doc.store_text("b").unwrap();
        doc.replace_text(a, "x").unwrap();
        doc.limits.text_bytes = bytes;
        doc.append_text(a, "yz").unwrap();
        assert_eq!(doc.text_value(a), "xyz");
        assert_eq!(doc.text_value(b), "b");
        assert_eq!(doc.text_arena.len(), bytes);
        assert_eq!(doc.text_garbage, bytes - 4);
    }
}

#[test]
fn compaction_replaces_only_its_target_and_preserves_utf8_values() {
    let mut doc = Document::new().unwrap();
    let a = doc.store_text("first").unwrap();
    let b = doc.store_text("é").unwrap();
    let c = doc.store_text("last").unwrap();
    doc.replace_text(a, "replacement").unwrap();
    doc.rebuild_text_arena(Some((b, "λ!"))).unwrap();
    assert_eq!(doc.text_value(a), "replacement");
    assert_eq!(doc.text_value(b), "λ!");
    assert_eq!(doc.text_value(c), "last");
    assert_eq!(doc.text_arena.len(), "replacementλ!last".len());
    assert_eq!(doc.text_garbage, 0);
    doc.append_text(c, "!").unwrap();
    assert_eq!(doc.text_value(c), "last!");
    assert_eq!(
        doc.text_garbage, 0,
        "the last value must remain the appendable tail"
    );

    let mut doc = Document::new().unwrap();
    doc.limits.text_offset = 2;
    doc.limits.text_length = 8;
    doc.limits.text_bytes = 10;
    let short = doc.store_text("ab").unwrap();
    let long = doc.store_text("12345678").unwrap();
    doc.rebuild_text_arena(Some((short, "cd"))).unwrap();
    assert_eq!(doc.text_value(short), "cd");
    assert_eq!(doc.text_value(long), "12345678");
}

#[test]
fn qualified_xmlns_id_declarations_are_not_namespace_declarations() {
    let mut doc = parse("<r xmlns:p='urn:ids' p:xmlns='key'/>");
    doc.declare_id_attribute(Some("urn:ids"), "xmlns").unwrap();
    assert_eq!(doc.element_by_id("key").unwrap().local_name(), "r");
    assert_eq!(
        doc.declare_id_attribute(None, "xmlns"),
        Err(NodeAccessError::InvalidMetadata)
    );
}

#[test]
fn serialization_estimate_stays_lazy_below_the_text_threshold_and_counts_markup() {
    for length in [2048, 63 * 1024, 64 * 1023, 65535] {
        let doc = parse(&format!("<r>{}</r>", "x".repeat(length)));
        assert_eq!(doc.serialization_size_hint(), 0, "text length {length}");
    }
    let doc = parse(&format!(
        "<p:root xmlns:p='urn:p' p:attribute='v'>{}</p:root>",
        "x".repeat(65536),
    ));
    let serialized = doc.to_xml_string().unwrap();
    let hint = doc.serialization_size_hint();
    // The arena retains the implicit xml declaration, which serialization omits.
    let estimated_bytes = serialized.len() + XML_NS_URI.len() + " xmlns:xml=\"\"".len();
    assert_eq!(hint, estimated_bytes + estimated_bytes / 32 + 64);
}

#[test]
fn material_slack_is_detected_in_each_independent_parse_arena() {
    for arena in ["ids", "values", "text"] {
        let mut doc = parse("<r>v</r>");
        doc.shrink_to_fit();
        assert!(!doc.has_material_parse_arena_slack());
        match arena {
            "ids" => doc.id_attributes.reserve_exact(32768),
            "values" => doc
                .text_values
                .reserve_exact(32768 / size_of::<TextValue>()),
            "text" => doc.text_arena.reserve_exact(32768),
            _ => unreachable!(),
        }
        assert!(doc.has_material_parse_arena_slack(), "{arena}");
        let before = doc.to_xml_string().unwrap();
        doc.shrink_to_fit();
        assert!(!doc.has_material_parse_arena_slack(), "{arena}");
        assert_eq!(doc.to_xml_string().unwrap(), before);
    }
}
#[test]
fn raw_simple_parse_keeps_a_tight_node_reservation() {
    let xml = format!("<r>{}</r>", "<a/>".repeat(64));
    let doc = Document::parse_str_internal(&xml).unwrap();
    assert_eq!(
        doc.document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .count(),
        64
    );
    assert!(doc.nodes.capacity() <= doc.nodes.len() + doc.nodes.len() / 4);
    assert_eq!(doc.to_xml_string().unwrap().matches("<a>").count(), 64);
}

#[cfg(feature = "std")]
#[test]
fn material_slack_in_indexes_is_detected_without_other_arena_slack() {
    for index in ["names", "order", "counts"] {
        let mut doc = parse("<r><a key='v'/></r>");
        doc.shrink_to_fit();
        match index {
            "names" => {
                let mut names = doc.build_element_name_rows();
                names.nodes.reserve_exact(32768);
                assert!(doc.elem_name_index.set(names).is_ok());
            }
            "order" => doc.child_order = Some(Vec::with_capacity(32768)),
            "counts" => doc.child_attribute_counts = Some(Vec::with_capacity(32768)),
            _ => unreachable!(),
        }
        assert!(doc.has_material_parse_arena_slack(), "{index}");
    }
}

#[test]
fn namespace_repair_does_not_rebind_a_prefix_already_used_by_an_attribute() {
    let mut doc = parse("<r xmlns:p='urn:one'><child p:a='first'/></r>");
    let child = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    doc.edit(child)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute_ns(Some("urn:two"), Some("p"), "b", "second")
        .unwrap();
    let xml = doc.to_xml_string().unwrap();
    let reparsed = parse(&xml);
    let child = reparsed
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    assert_eq!(
        child.attribute_ns(Some("urn:one"), "a").as_deref(),
        Some("first")
    );
    assert_eq!(
        child.attribute_ns(Some("urn:two"), "b").as_deref(),
        Some("second")
    );
}

#[test]
fn accepted_unbound_lexical_prefixes_remain_writer_errors() {
    let mut doc = parse("<r/>");
    let root = doc.document_element_handle().unwrap();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute_ns(None, Some("unbound"), "a", "v")
        .unwrap();
    let _error = doc.to_xml_string().unwrap_err();
    let mut doc = parse("<r/>");
    let root = doc.document_element_handle().unwrap();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .rename(None, Some("unbound"), "r")
        .unwrap();
    let _error = doc.to_xml_string().unwrap_err();
}

#[test]
#[cfg(feature = "std")]
fn io_document_serialization_propagates_a_sink_error_during_event_push() {
    use core::num::NonZeroUsize;
    use std::io::{self, Write};

    struct Reject;

    impl Write for Reject {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "document destination refused the chunk",
            ))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let xml = "<r>0123456789</r>";
    let document = parse(xml);
    let options = crate::stream::WriterOptions::new()
        .with_write_declaration(false)
        .with_output_chunk_size(NonZeroUsize::new(8).expect("nonzero chunk"));
    let mut accepted = Vec::new();
    document
        .to_io_writer_with_options(&mut accepted, &options)
        .expect("complete XML");
    assert_eq!(accepted, xml.as_bytes());
    let error = document
        .to_io_writer_with_options(Reject, &options)
        .expect_err("the full chunk is written before event pushing completes");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(
        error
            .to_string()
            .contains("document destination refused the chunk")
    );
}

#[test]
fn materializing_namespaces_invalidates_the_parsed_validation_stamp() {
    let mut doc = parse("<r xmlns:p='urn:p'/>");
    assert!(doc.parsed_validated);
    doc.materialize_namespace_nodes().unwrap();
    assert!(!doc.parsed_validated);
}

#[cfg(feature = "std")]
#[test]
fn pristine_storage_order_avoids_allocating_an_order_cache() {
    let doc = parse("<r><a/><b/></r>");
    let root = doc.document_element_handle().unwrap().as_node();
    let children: Vec<_> = doc.cursor_children(root).collect();
    assert_eq!(
        crate::dom::NodeStorage::local_document_order(
            &doc,
            children[0].index(),
            children[1].index()
        ),
        Ordering::Less
    );
    assert!(
        doc.order_ranks
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
}

#[cfg(feature = "std")]
#[test]
fn append_updates_cached_ranks_and_renaming_a_prefix_retires_namespace_handles() {
    let mut doc = parse("<r xmlns:p='urn:p' p:a='v'><a/><b/></r>");
    let root = doc.document_element_handle().unwrap().as_node();
    let child = doc.create_element_handle("last").unwrap();
    let ranks = doc.local_order_ranks();
    *doc.order_ranks
        .get_mut()
        .unwrap_or_else(PoisonError::into_inner) = Some(ranks);
    doc.append_child(root, child);
    let read = doc
        .order_ranks
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    assert!(read.as_ref().unwrap().rank(child.index()).is_some());
    drop(read);
    doc.materialize_namespace_nodes().unwrap();
    let namespaces = doc.cursor_namespaces_in_scope(root);
    assert_ne!(namespaces.as_slice(), []);
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute_ns(Some("urn:p"), Some("q"), "a", "v")
        .unwrap();
    for namespace in namespaces {
        assert_eq!(doc.cursor_parent(namespace), None);
    }
    assert!(doc.scope_ns.is_empty());
}

#[test]
fn a_new_attribute_value_limit_error_preserves_the_tree() {
    let mut doc = parse("<r/>");
    let root = doc.document_element_handle().unwrap().as_node();
    doc.limits.text_bytes = 0;
    assert_eq!(
        doc.set_attribute(root, "a", "v"),
        Err(capacity_error("text arena"))
    );
    assert_eq!(doc.to_xml_string().unwrap(), "<r></r>");
}
#[cfg(feature = "std")]
#[test]
fn non_tail_text_append_uses_a_linear_scratch_reservation() {
    let mut doc = Document::new().unwrap();
    let a = doc.store_text("abcdefgh").unwrap();
    let b = doc.store_text("z").unwrap();
    TEXT_SCRATCH_CAPACITY.with(|record| record.set(0));
    doc.append_text(a, "1234").unwrap();
    let capacity = TEXT_SCRATCH_CAPACITY.with(Cell::get);
    assert_eq!(capacity, "abcdefgh1234".len());
    assert_eq!(doc.text_value(a), "abcdefgh1234");
    assert_eq!(doc.text_value(b), "z");
}

#[cfg(feature = "std")]
#[test]
fn namespace_segments_follow_structural_order_after_reuse_and_retirement() {
    let mut doc = parse("<r xmlns:p='urn:p' xmlns:q='urn:q'><a xmlns:p='urn:a'/><b/></r>");
    let root = doc.document_element_handle().unwrap().as_node();
    let children: Vec<_> = doc.cursor_children(root).collect();
    doc.materialize_namespace_nodes().unwrap();
    let mut document_namespaces = Vec::new();
    doc.push_namespace_segment(0, &mut document_namespaces);
    assert_eq!(document_namespaces.len(), 0);
    let before = doc.cursor_namespaces_in_scope(children[0]);
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(doc.cursor_namespaces_in_scope(children[0]), before);
    for element in [root, children[0], children[1]] {
        let mut segment = Vec::new();
        doc.push_namespace_segment(element.index(), &mut segment);
        let mut expected: Vec<_> = doc
            .cursor_namespaces(element)
            .chain(doc.cursor_namespaces_in_scope(element))
            .filter(|&node| doc.cursor_parent(node) == Some(element))
            .map(NodeHandle::index)
            .collect();
        expected.sort_unstable();
        expected.dedup();
        let mut actual = segment.clone();
        actual.sort_unstable();
        assert_eq!(actual, expected);
        for pair in segment.windows(2) {
            assert_eq!(
                doc.compare_document_order_structural(
                    doc.node_handle(u32::try_from(pair[0]).unwrap()),
                    doc.node_handle(u32::try_from(pair[1]).unwrap()),
                ),
                Ordering::Less
            );
        }
    }
    doc.set_attribute(children[0], "new", "value").unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let mut handles: Vec<_> = (0..doc.nodes.len())
        .filter(|&i| i != IMPLICIT_XML_NS as usize)
        .map(|i| doc.node_handle(u32::try_from(i).unwrap()))
        .collect();
    handles.sort_by(|&a, &b| doc.compare_document_order_structural(a, b));
    for pair in handles.windows(2) {
        assert_eq!(doc.document_order(pair[0], pair[1]), Ordering::Less);
    }
    let xml = doc.node_handle(IMPLICIT_XML_NS);
    for handle in handles {
        assert_eq!(doc.document_order(handle, xml), Ordering::Less);
        assert_eq!(doc.document_order(xml, handle), Ordering::Greater);
    }
}

#[test]
fn exhausting_generated_prefixes_preserves_the_element_repair_error() {
    let mut xml = String::from("<r xmlns:p='urn:old'");
    for prefix in super::super::namespace_repair::GENERATED_NS_PREFIXES {
        write!(xml, " xmlns:{prefix}='urn:bound:{prefix}'").unwrap();
    }
    xml.push_str("/>");
    let mut doc = parse(&xml);
    let root = doc.document_element_handle().unwrap();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .rename(Some("urn:new"), Some("p"), "r")
        .unwrap();
    let error = doc.to_xml_string().unwrap_err();
    assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    assert!(error.to_string().contains("ns0 to ns63"));
}

#[derive(Default)]
struct OriginProbe {
    current: String,
    origins: Vec<(String, String)>,
    reject: Option<&'static str>,
    calls: Vec<&'static str>,
}

impl OriginProbe {
    fn call(&mut self, operation: &'static str) -> Result<()> {
        self.calls.push(operation);
        if self.reject == Some(operation) {
            return Err(crate::Error::invalid_state(crate::Position::START).with_context(operation));
        }
        Ok(())
    }
}

impl Sink for OriginProbe {
    type Error = crate::Error;
    fn start_document(&mut self, _: Option<&crate::model::Declaration>) -> Result<()> {
        self.call("start_document")
    }
    fn doctype(&mut self, _: &str, _: Option<&str>, _: Option<&str>) -> Result<()> {
        self.call("doctype")
    }
    fn start_element(
        &mut self,
        _: Option<&str>,
        local: &str,
        _: &[SinkAttr<'_>],
        _: &[SinkNs<'_>],
    ) -> Result<()> {
        self.current = String::from(local);
        self.call("start_element")
    }
    fn end_element(&mut self, _: Option<&str>, _: &str) -> Result<()> {
        self.call("end_element")
    }
    fn text(&mut self, _: &str) -> Result<()> {
        self.call("text")
    }
    fn cdata(&mut self, _: &str) -> Result<()> {
        self.call("cdata")
    }
    fn comment(&mut self, _: &str) -> Result<()> {
        self.call("comment")
    }
    fn processing_instruction(&mut self, target: &str, _: &str) -> Result<()> {
        self.current = String::from(target);
        self.call("processing_instruction")
    }
    fn end_document(&mut self) -> Result<()> {
        self.call("end_document")
    }
    fn event_origin(&mut self, origin: crate::model::EventOrigin<'_>, _: crate::NodeKind) {
        self.origins
            .push((self.current.clone(), String::from(origin.base_uri())));
    }
}

#[test]
fn native_output_stops_at_each_rejected_sink_operation_including_finalizers() {
    let document = parse("<!DOCTYPE r><r>text<!--comment--><![CDATA[data]]><?target value?></r>");
    for operation in [
        "start_document",
        "doctype",
        "start_element",
        "text",
        "comment",
        "cdata",
        "processing_instruction",
        "end_element",
        "end_document",
    ] {
        let mut probe = OriginProbe {
            reject: Some(operation),
            ..OriginProbe::default()
        };
        let error = document
            .write_to(document.root_handle().as_node(), &mut probe)
            .expect_err("sink rejection");
        assert_eq!(error.context(), Some(operation));
        assert_eq!(probe.calls.last(), Some(&operation));
    }
}

#[test]
fn navigator_replay_propagates_capacity_failures_for_each_emitted_node_kind() {
    let source = parse("<!DOCTYPE r><r>text<!--comment--><![CDATA[data]]><?target value?></r>");
    for kind in [
        NodeKind::Element,
        NodeKind::Text,
        NodeKind::CData,
        NodeKind::Comment,
        NodeKind::ProcessingInstruction,
        NodeKind::DocumentType,
    ] {
        let node = source
            .root()
            .as_node()
            .descendants()
            .find(|node| node.kind() == kind)
            .expect("fixture node");
        let mut target = Document::new().expect("target");
        target.limits.nodes = target.nodes.len();
        let root = target.root_handle().as_node();
        let mut sink = crate::dom::append_sink::AppendSink::new(&mut target, root);
        assert!(matches!(
            super::nav_replay::emit_nav_node(node, &mut sink)
                .expect_err("the node budget is exhausted"),
            NodeAccessError::CapacityExceeded { .. }
        ));
    }
    let mut target = Document::new().expect("target");
    target.limits.nodes = target.nodes.len();
    assert!(matches!(
        Document::copy_into(target, &source).expect_err("whole-copy replay failure"),
        NodeAccessError::CapacityExceeded { .. }
    ));
}

#[test]
fn native_writer_retains_each_element_origin_and_selected_text_has_no_origin() {
    let mut sink = crate::dom::DocumentSink::new().unwrap();
    sink.start_document(None).unwrap();
    sink.start_element(None, "r", &[], &[]).unwrap();
    sink.event_origin(
        crate::model::EventOrigin::new("urn:root"),
        crate::NodeKind::Element,
    );
    sink.text("text").unwrap();
    sink.processing_instruction("process", "data").unwrap();
    sink.event_origin(
        crate::model::EventOrigin::new("urn:pi"),
        crate::NodeKind::ProcessingInstruction,
    );
    for (local, uri) in [("a", "urn:a"), ("b", "urn:b")] {
        sink.start_element(None, local, &[], &[]).unwrap();
        sink.event_origin(
            crate::model::EventOrigin::new(uri),
            crate::NodeKind::Element,
        );
        sink.end_element(None, local).unwrap();
    }
    sink.end_element(None, "r").unwrap();
    sink.end_document().unwrap();
    let doc = sink.into_document();
    let mut probe = OriginProbe::default();
    doc.write_to(doc.root_handle().as_node(), &mut probe)
        .unwrap();
    assert_eq!(
        probe.origins,
        [
            (String::from("r"), String::from("urn:root")),
            (String::from("process"), String::from("urn:pi")),
            (String::from("a"), String::from("urn:a")),
            (String::from("b"), String::from("urn:b")),
        ]
    );
    let text = doc
        .document_element()
        .unwrap()
        .as_node()
        .first_child()
        .unwrap();
    let mut events = crate::dom::Events::new(text);
    assert!(matches!(
        events.next_raw_event().unwrap().unwrap(),
        crate::XmlEvent::Text(_)
    ));
    assert!(crate::stream::adapters::EventReader::event_origin(&events).is_none());
}

#[cfg(all(feature = "std", feature = "xinclude"))]
#[test]
fn namespace_segments_merge_reused_materializations_before_later_declarations() {
    let mut doc = parse("<r xmlns:p='urn:p'><a/><b/></r>");
    let root = doc.document_element_handle().unwrap().as_node();
    let a = doc.cursor_first_child(root).unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let previous = doc.cursor_namespaces_in_scope(a);
    let prefix = doc.interner.get("p").unwrap();
    let uri = doc.interner.get("urn:p").unwrap();
    doc.declare_namespace_local(a.storage_index(), Some(prefix), uri)
        .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(doc.cursor_namespaces_in_scope(a), previous);
    let mut segment = Vec::new();
    doc.push_namespace_segment(a.index(), &mut segment);
    assert_eq!(segment.len(), 3);
    for pair in segment.windows(2) {
        assert_eq!(
            doc.compare_document_order_structural(
                doc.node_handle(u32::try_from(pair[0]).unwrap()),
                doc.node_handle(u32::try_from(pair[1]).unwrap())
            ),
            Ordering::Less
        );
    }
    let doc = parse("<r xmlns:p='urn:p' xmlns:q='urn:q'/>");
    let mut doc = doc;
    let root = doc.document_element_handle().unwrap().as_node();
    doc.materialize_namespace_nodes().unwrap();
    let mut segment = Vec::new();
    doc.push_namespace_segment(root.index(), &mut segment);
    for pair in segment.windows(2) {
        assert_eq!(
            doc.compare_document_order_structural(
                doc.node_handle(u32::try_from(pair[0]).unwrap()),
                doc.node_handle(u32::try_from(pair[1]).unwrap())
            ),
            Ordering::Less
        );
    }
}
#[test]
fn borrowed_mutable_attribute_navigation_ends_normally_and_keeps_edits() {
    let mut document = Document::new().expect("document");
    let root = document.create_element("root").expect("root").into_handle();
    let mut edit = document.edit_element(root).expect("editable root");
    assert!(edit.first_attribute().is_none());
    edit.set_attribute("a", "old").expect("first attribute");
    edit.set_attribute("b", "old").expect("second attribute");
    let mut first = edit.first_attribute().expect("first attribute");
    first.set_value("first").expect("first edit");
    let mut second = first.next_attribute().expect("second attribute");
    second.set_value("last").expect("last edit");
    assert!(second.next_attribute().is_none());
    let element = document.resolve_element(root).expect("root still exists");
    assert_eq!(element.attribute("a").as_deref(), Some("first"));
    assert_eq!(element.attribute("b").as_deref(), Some("last"));
}

#[test]
fn local_name_namespace_and_typed_value_failures_preserve_existing_content() {
    let mut document = parse("<r a='old'>old</r>");
    let root = document.document_element_handle().unwrap().as_node();
    document
        .interner
        .set_capacity_limits(document.interner.len(), usize::MAX);
    assert_eq!(
        document.rename_qualified_local(root.storage_index(), None, None, "new-name"),
        Err(capacity_error("name interner"))
    );
    document.limits.nodes = document.nodes.len();
    #[cfg(feature = "xinclude")]
    assert_eq!(
        document.declare_namespace_local(root.storage_index(), None, Atom::XML_NS_URI),
        Err(capacity_error("node arena"))
    );
    document.limits.nodes = usize::MAX;
    document.limits.text_length = 3;
    assert_eq!(
        document.set_typed_local(root.storage_index(), 1234),
        Err(capacity_error("text arena"))
    );
    let attribute = document.nodes[root.index()].first_attr.unwrap();
    assert_eq!(
        document.set_typed_local(attribute, 1234),
        Err(capacity_error("text arena"))
    );
    assert_eq!(document.to_xml_string().unwrap(), "<r a=\"old\">old</r>");
}

#[test]
fn unlinking_a_noninitial_namespace_preserves_both_neighbor_links() {
    let mut document = parse("<r xmlns:p='urn:p' xmlns:q='urn:q' xmlns:s='urn:s'/>");
    let root = document
        .document_element_handle()
        .unwrap()
        .as_node()
        .storage_index();
    let first = document.nodes[root.get() as usize].first_ns.unwrap();
    let removed = document.nodes[first.get() as usize].next.unwrap();
    let last = document.nodes[removed.get() as usize].next.unwrap();
    assert!(document.unlink_namespace_local(root, removed));
    assert_eq!(document.nodes[root.get() as usize].first_ns, Some(first));
    assert_eq!(document.nodes[first.get() as usize].next, Some(last));
    assert_eq!(document.nodes[last.get() as usize].next, None);
    assert_eq!(
        document.to_xml_string().unwrap(),
        "<r xmlns:p=\"urn:p\" xmlns:s=\"urn:s\"></r>"
    );
}

#[test]
fn replacing_a_detached_node_does_not_invalidate_live_namespace_handles() {
    let mut document = parse("<r xmlns:p='urn:p'/>");
    let root = document.document_element_handle().unwrap().as_node();
    let detached = document.create_element_handle("detached").unwrap();
    let replacement = document.create_element_handle("replacement").unwrap();
    document.materialize_namespace_nodes().unwrap();
    let namespaces = document.cursor_namespaces_in_scope(root);
    let revision = document.revision;
    document.replace_with_local(detached.storage_index(), replacement.storage_index());
    assert_eq!(document.revision, revision);
    assert_eq!(document.cursor_namespaces_in_scope(root), namespaces);
    for namespace in namespaces {
        assert_eq!(document.cursor_parent(namespace), Some(root));
    }
}

#[cfg(feature = "std")]
#[test]
fn repaired_id_queries_skip_non_id_xml_attributes_and_reuse_the_read_lock() {
    use super::super::campaign_work::{self, Work};

    let mut document = parse("<r xml:lang='not-an-id' xml:id='real-id'/>");
    let root = document.document_element_handle().unwrap().as_node();
    document.set_attribute(root, "changed", "yes").unwrap();
    for _ in 0..=MUTATED_ID_INDEX_THRESHOLD {
        assert!(document.element_by_id("real-id").is_some());
        assert!(document.element_by_id("not-an-id").is_none());
    }
    let ((), work) = campaign_work::observe(|| {
        for _ in 0..64 {
            assert!(document.element_by_id("real-id").is_some());
            assert!(document.element_by_id("not-an-id").is_none());
        }
    });
    assert_eq!(
        work.get(&Work::RepairedIdWriteLock).copied().unwrap_or(0),
        0
    );
}

#[cfg(feature = "xinclude")]
#[test]
fn raw_namespace_scopes_keep_the_default_undeclaration_but_not_named_undeclarations() {
    let mut document = parse("<r xmlns='urn:old' xmlns:p='urn:p'><a xmlns=''/></r>");
    let root = document.document_element_handle().unwrap().as_node();
    let child = document.cursor_first_child(root).unwrap();
    let prefix = document.interner.get("p").unwrap();
    let empty = document.interner.intern("");
    document
        .declare_namespace_local(child.storage_index(), Some(prefix), empty)
        .unwrap();
    let element = document.resolve(child).unwrap().as_element().unwrap();
    let raw: Vec<_> = element
        .raw_namespaces_in_scope()
        .map(|namespace| (namespace.prefix(), namespace.uri()))
        .collect();
    assert!(raw.contains(&(None, "")));
    assert!(!raw.iter().any(|&(prefix, _)| prefix == Some("p")));
    assert_eq!(
        element
            .namespaces_in_scope()
            .map(|namespace| (namespace.prefix(), namespace.uri()))
            .collect::<Vec<_>>(),
        [(Some("xml"), XML_NS_URI)]
    );
}

#[test]
fn namespace_alias_selection_keeps_the_first_in_scope_binding() {
    let document = parse("<r xmlns:p='urn:alias' xmlns:q='urn:alias'/>");
    let element = document.document_element().unwrap();
    let mut aliases = Vec::new();
    element.for_each_namespace_in_scope(|namespace| {
        if namespace.uri() == "urn:alias" {
            aliases.push(namespace.prefix().unwrap());
        }
    });
    assert_eq!(aliases.len(), 2);
    assert_eq!(element.prefix_for_namespace("urn:alias"), Some(aliases[0]));
}

#[cfg(feature = "xinclude")]
#[test]
fn detached_event_origins_preserve_the_nearest_entity_boundary_and_base_order() {
    let mut sink = crate::dom::DocumentSink::new().unwrap();
    sink.start_document(None).unwrap();
    sink.start_element(
        None,
        "r",
        &[crate::sink::SinkAttr {
            prefix: Some("xml"),
            local: "base",
            value: "outer/",
        }],
        &[],
    )
    .unwrap();
    sink.event_origin(
        crate::model::EventOrigin::new("https://example.test/entity/"),
        NodeKind::Element,
    );
    sink.start_element(
        None,
        "middle",
        &[crate::sink::SinkAttr {
            prefix: Some("xml"),
            local: "base",
            value: "inner/",
        }],
        &[],
    )
    .unwrap();
    sink.start_element(None, "leaf", &[], &[]).unwrap();
    sink.end_element(None, "leaf").unwrap();
    sink.end_element(None, "middle").unwrap();
    sink.end_element(None, "r").unwrap();
    sink.end_document().unwrap();
    let document = sink.into_document();
    let root = document.document_element().unwrap().as_node();
    let leaf = root.first_child().unwrap().first_child().unwrap();
    assert_eq!(
        root.detached_entity_origin().as_deref(),
        Some("https://example.test/entity/")
    );
    assert_eq!(
        leaf.detached_entity_origin().as_deref(),
        Some("https://example.test/entity/outer/inner/")
    );
    let mut events = crate::dom::Events::new(leaf);
    events.next_raw_event().unwrap().unwrap();
    assert_eq!(
        crate::stream::adapters::EventReader::event_origin(&events)
            .unwrap()
            .base_uri(),
        "https://example.test/entity/outer/inner/"
    );
    assert!(
        parse("<r/>")
            .root()
            .as_node()
            .detached_entity_origin()
            .is_none()
    );
}

#[cfg(feature = "std")]
#[test]
fn appended_event_streams_reserve_streamed_arena_growth_before_the_first_element() {
    use super::super::campaign_work::{self, Work};
    let mut document = parse("<r/>");
    let root = document.document_element_handle().unwrap().as_node();
    let input = format!("<s>{}</s>", "<a/>".repeat(40));
    let ((), work) = campaign_work::observe(|| {
        document
            .edit(root)
            .unwrap()
            .append_events(crate::stream::adapters::StringEventReader::from_str(&input))
            .unwrap();
    });
    assert_eq!(
        document
            .resolve(root)
            .unwrap()
            .first_child()
            .unwrap()
            .children()
            .count(),
        40
    );
    assert_eq!(work.get(&Work::StreamedNodeGrowth), Some(&1));
}

#[cfg(feature = "std")]
#[test]
fn borrowed_attribute_replay_does_not_clone_the_start_tag_buffer() {
    use super::super::campaign_work::{self, Work};
    let document = parse("<r a='one' b='two'><c a='three'/></r>");
    let (copy, work) = campaign_work::observe(|| Document::from_document(&document).unwrap());
    assert_eq!(
        copy.to_xml_string().unwrap(),
        document.to_xml_string().unwrap()
    );
    assert_eq!(
        work.get(&Work::NavReplayAttributeClone)
            .copied()
            .unwrap_or(0),
        0
    );
}

#[cfg(feature = "std")]
#[test]
fn sorting_retained_handles_reuses_native_order_and_skips_an_already_ordered_fallback() {
    use super::super::campaign_work::{self, Work};
    use crate::dom::node_read::NodeRead as _;

    fn check(source: &dyn crate::dom::Navigator, native: bool) {
        let expected: Vec<_> = source
            .root()
            .descendants_and_self()
            .map(NodeRef::handle)
            .collect();
        let mut handles: Vec<_> = expected.iter().flat_map(|&node| [node, node]).collect();
        let ((), work) = campaign_work::observe(|| source.storage_sort_dedup(&mut handles));
        assert_eq!(handles, expected);
        assert_eq!(work.get(&Work::DedupSort).copied().unwrap_or(0), 0);
        if native {
            assert_eq!(work.get(&Work::DedupComparison).copied().unwrap_or(0), 0);
        } else {
            assert!(work.get(&Work::DedupComparison).copied().unwrap_or(0) > 0);
        }
    }

    let document = parse(&format!("<r>{}</r>", "<a/>".repeat(64)));
    check(&document, true);
    check(
        &crate::dom::NamespaceAxisView::new(&document).unwrap(),
        false,
    );
}

#[test]
fn metadata_absorption_returns_name_capacity_errors_for_borrowed_and_native_declarations() {
    use crate::dom::dtd_metadata::{DtdMetadata, IdDeclarations};
    use crate::dom::tree_builder::TreeBuilder as _;

    let input = "<!DOCTYPE r [<!ATTLIST unused never ID #IMPLIED>]><r/>";
    let mut native = crate::reader::PushReader::new();
    loop {
        let step = native.next_event(input, true);
        if matches!(step, crate::reader::PushReaderStep::Eof) {
            break;
        }
        assert!(
            matches!(step, crate::reader::PushReaderStep::Event(_)),
            "unexpected metadata parse step: {step:?}"
        );
    }
    let mut borrowed = crate::stream::adapters::StringEventReader::from_str(input);
    while let Some(event) = borrowed.next_event() {
        event.unwrap();
    }
    for metadata in [
        DtdMetadata::from_parser(&native),
        DtdMetadata::from_reader(&borrowed),
    ] {
        match &metadata.declared_ids {
            IdDeclarations::Native(declarations, _) => assert_eq!(declarations.len(), 1),
            IdDeclarations::Borrowed(declarations) => assert_eq!(declarations.len(), 1),
        }
        let mut sink = crate::dom::DocumentSink::new().unwrap();
        sink.doc
            .interner
            .set_capacity_limits(sink.doc.interner.len(), usize::MAX);
        assert_eq!(
            sink.absorb_metadata(metadata).unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit
        );
        assert_eq!(sink.doc.id_attributes, Vec::<IdAttribute>::new());
    }
}

#[cfg(feature = "std")]
#[test]
fn leaf_ancestor_checks_do_not_walk_an_unrelated_deep_tree_after_late_attribute_allocation() {
    use super::super::campaign_work::{self, Work};
    let mut document = parse(&format!(
        "<r><leaf/>{}{}</r>",
        "<n>".repeat(64),
        "</n>".repeat(64)
    ));
    let root = document.document_element_handle().unwrap().as_node();
    let leaf = document.cursor_first_child(root).unwrap();
    let chain = document.cursor_next_sibling(leaf).unwrap();
    let mut deepest = chain;
    while let Some(child) = document.cursor_first_child(deepest) {
        deepest = child;
    }
    let detached = document.create_element_handle("detached").unwrap();
    document.append_child(detached, chain);
    document.set_attribute(leaf, "late", "value").unwrap();
    let (answer, work) = campaign_work::observe(|| {
        document.is_inclusive_ancestor_local(leaf.storage_index(), deepest.storage_index())
    });
    assert!(!answer);
    assert_eq!(work.get(&Work::AncestorParentWalk).copied().unwrap_or(0), 0);
}

#[test]
fn native_ordinal_keys_remain_unique_and_attached_to_the_same_nodes_across_reparenting() {
    let mut document = parse("<r><a/><b/></r>");
    let keys: BTreeMap<_, _> = document
        .root()
        .as_node()
        .descendants_and_self()
        .map(|node| (node.node_ordinal(), node.handle()))
        .collect();
    assert_eq!(
        keys.len(),
        document.root().as_node().descendants_and_self().count()
    );
    let root = document.document_element_handle().unwrap().as_node();
    let a = document.cursor_first_child(root).unwrap();
    let b = document.cursor_next_sibling(a).unwrap();
    document.append_child(a, b);
    for (ordinal, handle) in keys {
        assert_eq!(document.resolve(handle).unwrap().node_ordinal(), ordinal);
    }
    assert_eq!(
        document.resolve(a).unwrap().first_child().unwrap().handle(),
        b
    );
}

#[test]
fn namespace_repair_name_exhaustion_is_an_error_for_events_bytes_and_chunks() {
    let mut document = parse("<r xmlns:p='urn:bound'/>");
    let root = document.document_element_handle().unwrap().as_node();
    document
        .rename_qualified_local(root.storage_index(), Some("urn:target"), Some("p"), "r")
        .unwrap();
    document
        .interner
        .set_capacity_limits(document.interner.len(), usize::MAX);
    let view = crate::dom::NamespaceAxisView::new(&document).unwrap();
    let node = view.root();
    let expected = node.to_bytes().unwrap_err();
    assert_eq!(expected.category(), crate::ErrorCategory::ResourceLimit);
    let mut events = crate::dom::Events::new(node);
    assert!(matches!(
        events.next_raw_event().unwrap().unwrap(),
        crate::XmlEvent::StartDocument { .. }
    ));
    assert_eq!(events.next_raw_event().unwrap().unwrap_err(), expected);
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut chunks = node.to_chunks(&memory);
    assert_eq!(chunks.next().unwrap().unwrap_err(), expected);
    assert_eq!(chunks.failure(), Some(&expected));
    assert!(chunks.next().is_none());
}

#[cfg(feature = "std")]
#[test]
fn writer_chunks_yield_before_prefetching_an_event_after_a_full_output_chunk() {
    use super::super::campaign_work::{self, Work};
    use core::num::NonZeroUsize;

    let document = parse("<r/>");
    let memory = bytesbuf::mem::GlobalPool::new();
    for limit in [1, 2, 3] {
        let options = crate::stream::WriterOptions::default()
            .with_write_declaration(false)
            .with_output_chunk_size(NonZeroUsize::new(limit).unwrap());
        let mut chunks = document.to_chunks_with_options(options, &memory);
        let (mut first, work) = campaign_work::observe(|| chunks.next().unwrap().unwrap());
        let mut bytes = Vec::new();
        first.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        assert_eq!(bytes, &b"<r>"[..limit]);
        assert_eq!(work.get(&Work::WriterInputEvent), Some(&2));
        for chunk in chunks {
            chunk
                .unwrap()
                .consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(bytes, b"<r></r>");
    }
}

#[cfg(feature = "std")]
#[test]
fn owned_start_tag_replay_preserves_a_destination_capacity_error() {
    let document = parse("<r a='owned'/>");
    let source = crate::dom::campaign_source::OwnedValues(&document);
    let node = crate::dom::NavigatorExt::document_element(&source)
        .unwrap()
        .as_node();
    assert!(matches!(
        node.as_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .value(),
        Cow::Owned(_)
    ));
    let mut target = Document::new().unwrap();
    target.limits.nodes = target.nodes.len();
    let root = target.root_handle().as_node();
    let mut sink = crate::dom::append_sink::AppendSink::new(&mut target, root);
    assert_eq!(
        super::nav_replay::emit_nav_node(node, &mut sink),
        Err(capacity_error("node arena"))
    );
}

#[cfg(feature = "std")]
#[test]
fn scope_callbacks_starting_at_text_skip_non_element_namespace_axes() {
    use super::super::campaign_work::{self, Work};
    let document = parse("<r xmlns:p='urn:p'>text</r>");
    let source = crate::dom::campaign_source::OwnedValues(&document);
    let text = crate::dom::NavigatorExt::document_element(&source)
        .unwrap()
        .as_node()
        .first_child()
        .unwrap();
    let mut bindings = Vec::new();
    let ((), work) = campaign_work::observe(|| {
        source.storage_for_each_namespace_in_scope(text.position(), &mut |position| {
            bindings.push(source.storage_namespace_binding(position).unwrap());
        });
    });
    assert_eq!(bindings.len(), 2);
    assert!(bindings.contains(&(
        Some(document.interner.get("p").unwrap()),
        document.interner.get("urn:p").unwrap()
    )));
    assert_eq!(
        work.get(&Work::LeafNamespaceLookup).copied().unwrap_or(0),
        0
    );
}

#[test]
fn event_namespace_repair_does_not_rebind_a_prefix_already_used_by_an_earlier_attribute() {
    let mut document = parse("<outer xmlns:p='urn:original'><r p:a='one'/></outer>");
    let root = document.document_element_handle().unwrap().as_node();
    let child = document.cursor_first_child(root).unwrap();
    document
        .edit(child)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute_ns(Some("urn:other"), Some("p"), "b", "two")
        .unwrap();
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut bytes = Vec::new();
    let options = crate::stream::WriterOptions::default().with_write_declaration(false);
    for chunk in document.to_chunks_with_options(options, &memory) {
        chunk
            .unwrap()
            .consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    let reparsed = parse(str::from_utf8(&bytes).unwrap());
    let child = reparsed
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    assert_eq!(
        child.attribute_ns(Some("urn:original"), "a").as_deref(),
        Some("one")
    );
    assert_eq!(
        child.attribute_ns(Some("urn:other"), "b").as_deref(),
        Some("two")
    );
}
