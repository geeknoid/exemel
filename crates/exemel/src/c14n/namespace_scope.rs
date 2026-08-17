//! Namespace selection and scope helpers for contextual canonicalization adapters.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::ops::Deref;

use crate::Atom;
use crate::dom::{ElementRef, Navigator};
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeMap;
#[cfg(test)]
use core::cell::Cell;
#[cfg(test)]
use core::ops;

#[cfg(test)]
std::thread_local! {
    static SCOPE_WORK: Cell<(usize, usize)> =
        const { Cell::new((0, usize::MAX)) };
}

#[cfg(test)]
fn record_scope_work(units: usize) -> usize {
    SCOPE_WORK.with(|work| {
        let (used, limit) = work.get();
        let used = used.saturating_add(units);
        assert!(
            used <= limit,
            "namespace scope work exceeded {limit} visits"
        );
        work.set((used, limit));
        used
    })
}

#[cfg(all(test, feature = "std", feature = "dsig"))]
fn reset_scope_work(limit: usize) {
    SCOPE_WORK.with(|work| work.set((0, limit)));
}

#[cfg(all(test, feature = "std", feature = "dsig"))]
fn scope_work() -> usize {
    SCOPE_WORK.with(|work| work.get().0)
}

#[cfg(exemel_seeded_hash)]
type Index = hashbrown::HashMap<Option<Atom>, usize, ahash::RandomState>;
#[cfg(not(exemel_seeded_hash))]
type Index = BTreeMap<Option<Atom>, usize>;

/// A reversible namespace stack with bounded-cost prefix lookup.
#[derive(Debug)]
pub(super) struct NamespaceStack {
    bindings: Vec<(Option<Atom>, Atom)>,
    previous: Vec<Option<usize>>,
    index: Option<Index>,
}

impl NamespaceStack {
    pub(super) fn new() -> Self {
        Self {
            bindings: Vec::new(),
            previous: Vec::new(),
            index:
                // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Pre-initializing an empty Index map behaves identically to lazily inserting one on first extend; nearest still returns None.")]
                None,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.bindings.len()
    }

    pub(super) fn extend(&mut self, bindings: impl IntoIterator<Item = (Option<Atom>, Atom)>) {
        for binding in bindings {
            #[cfg(test)]
            let _visits = record_scope_work(1);
            self.previous.push(
                self.index
                    .get_or_insert_with(Index::default)
                    .insert(binding.0, self.bindings.len()),
            );
            #[cfg(all(test, feature = "std"))]
            crate::dom::campaign_work::record(crate::dom::campaign_work::Work::CanonicalScopePush);
            self.bindings.push(binding);
        }
    }

    pub(super) fn extend_from_slice(&mut self, bindings: &[(Option<Atom>, Atom)]) {
        self.extend(bindings.iter().copied());
    }

    pub(super) fn truncate(&mut self, mark: usize) {
        while self.bindings.len() > mark {
            #[cfg(test)]
            let _visits = record_scope_work(1);
            let (prefix, _) = self.bindings.pop().expect("binding above mark");
            let index = self.index.as_mut().expect("index for recorded bindings");
            if let Some(previous) = self.previous.pop().expect("matching shadow entry") {
                let _ = index.insert(prefix, previous);
            } else {
                let _ = index.remove(&prefix);
            }
        }
    }

    pub(super) fn nearest(&self, prefix: Option<Atom>) -> Option<Atom> {
        #[cfg(test)]
        let _visits = record_scope_work(1);
        self.index
            .as_ref()?
            .get(&prefix)
            .map(|&position| self.bindings[position].1)
    }
}

impl Deref for NamespaceStack {
    type Target = [(Option<Atom>, Atom)];

    fn deref(&self) -> &Self::Target {
        #[cfg(test)]
        let _visits = record_scope_work(self.bindings.len());
        &self.bindings
    }
}

#[cfg(test)]
impl core::ops::Index<ops::RangeFrom<usize>> for NamespaceStack {
    type Output = [(Option<Atom>, Atom)];

    fn index(&self, index: ops::RangeFrom<usize>) -> &Self::Output {
        let bindings = &self.bindings[index];
        let _visits = record_scope_work(bindings.len());
        bindings
    }
}

pub(super) fn should_render(prefix: Option<Atom>, uri: Atom, rendered: &NamespaceStack) -> bool {
    let current = rendered.nearest(prefix);
    if prefix.is_none() && uri == Atom::EMPTY {
        return matches!(current, Some(u) if u != Atom::EMPTY);
    }
    current != Some(uri)
}

/// The namespace bindings declared directly on `elem`.
pub(super) fn local_bindings(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
) -> impl Iterator<Item = (Option<Atom>, Atom)> {
    elem.namespaces().map(crate::dom::NamespaceRef::raw_binding)
}

/// All namespace bindings in scope at `elem`. The nearest declaration for each prefix wins. Includes a
/// prefix explicitly undeclared here as `(None, Atom::EMPTY)`.
///
/// Callers use these bindings to initialize the namespace stack for a walk.
/// This lets [`nearest_binding`] distinguish "no default namespace was ever declared" from
/// "an ancestor declared one and this element undeclared it".
pub(super) fn in_scope_bindings_all(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
) -> Vec<(Option<Atom>, Atom)> {
    let mut out: Vec<(Option<Atom>, Atom)> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut collect = |prefix: Option<Atom>, uri: Atom, out: &mut Vec<(Option<Atom>, Atom)>| {
        #[cfg(test)]
        let _visits = record_scope_work(1);
        if seen.insert(prefix) {
            out.push((prefix, uri));
        }
    };
    for (prefix, uri) in local_bindings(elem) {
        collect(prefix, uri, &mut out);
    }
    for anc in elem
        .as_node()
        .ancestors()
        .filter_map(crate::dom::NodeRef::as_element)
    {
        for (prefix, uri) in local_bindings(anc) {
            collect(prefix, uri, &mut out);
        }
    }
    out
}

/// All namespace bindings in scope at `elem`. The nearest declaration for each prefix wins.
/// Omits an empty default namespace, which means that no binding exists.
pub(super) fn in_scope_bindings(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
) -> Vec<(Option<Atom>, Atom)> {
    let mut out = in_scope_bindings_all(elem);
    out.retain(|&(prefix, uri)| !(prefix.is_none() && uri == Atom::EMPTY));
    out
}

/// The binding for `prefix` nearest the top of an in-scope stack, where later entries shadow
/// earlier ones. `None` when the prefix has no declaration in scope.
pub(super) fn nearest_binding(in_scope: &NamespaceStack, prefix: Option<Atom>) -> Option<Atom> {
    in_scope.nearest(prefix)
}

/// Append the prefixes visibly used by `elem` and its attributes to `out` (exclusive c14n).
/// `None` means the default namespace. Can name a prefix twice, once for the element name and
/// once for an attribute.
pub(super) fn visibly_utilized(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
    out: &mut Vec<Option<Atom>>,
) {
    #[cfg(all(test, feature = "std"))]
    let initial_capacity = out.capacity();
    out.push(elem.raw_qname().prefix);
    for a in elem.attributes() {
        if let Some(prefix) = a.raw_qname().prefix {
            out.push(Some(prefix));
        }
    }
    #[cfg(all(test, feature = "std"))]
    if out.capacity() != initial_capacity {
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::CanonicalPrefixGrowth);
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    #[cfg(all(feature = "std", feature = "dsig"))]
    use core::iter;

    #[test]
    fn prefixed_xml11_undeclarations_remain_distinct_from_absent_default_bindings() {
        use crate::c14n::test_support::CollectCanonicalization as _;
        let document =
            Document::parse_str_internal("<?xml version='1.1'?><r xmlns:p=''><a/></r>").unwrap();
        let root = document.document_element().unwrap();
        let prefix = document.interner().get("p").unwrap();
        assert!(in_scope_bindings(root).contains(&(Some(prefix), Atom::EMPTY)));
        assert!(should_render(
            Some(prefix),
            Atom::EMPTY,
            &NamespaceStack::new()
        ));
        assert_eq!(
            crate::c14n::CanonicalizationEngine::builder()
                .build()
                .collect_subtree(root.as_node()),
            "<r xmlns:p=\"\"><a></a></r>"
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn canonical_walks_reserve_typical_exclusive_prefixes_and_avoid_unused_inclusive_scope() {
        use crate::c14n::test_support::CollectCanonicalization as _;
        use crate::dom::campaign_work::{self, Work};
        let document =
            Document::parse_str_internal("<r xmlns:p='urn:p'><p:a p:key='value'/></r>").unwrap();
        let element = document.document_element().unwrap().as_node();
        let set = BTreeSet::from([element.handle(), element.first_child().unwrap().handle()]);
        let engine = crate::c14n::CanonicalizationEngine::builder()
            .mode(crate::c14n::CanonicalizationMode::Exclusive)
            .build();
        for subset in [false, true] {
            let (_, work) = campaign_work::observe(|| {
                if subset {
                    engine.collect_subset(&document, &set)
                } else {
                    engine.collect_subtree(element)
                }
            });
            assert!(!work.contains_key(&Work::CanonicalPrefixGrowth));
        }
        let engine = crate::c14n::CanonicalizationEngine::builder().build();
        let (output, work) = campaign_work::observe(|| engine.collect_subtree(element));
        assert_eq!(
            output,
            "<r xmlns:p=\"urn:p\"><p:a p:key=\"value\"></p:a></r>"
        );
        assert_eq!(work.get(&Work::CanonicalScopePush), Some(&1));
    }

    #[cfg(all(feature = "std", feature = "dsig"))]
    #[test]
    fn large_inherited_scopes_have_bounded_signed_info_and_event_work() {
        use alloc::format;
        use alloc::string::String;
        use core::fmt::Write as _;

        use crate::c14n::event_engine::EventEngine;
        use crate::c14n::{CanonicalizationEngine, CanonicalizationMode};
        use crate::stream::ReaderOptions;
        use crate::stream::adapters::StringEventReader;

        const BINDINGS: usize = 256;
        const DSIG: &str = "http://www.w3.org/2000/09/xmldsig#";

        for (levels, children) in [(128, 50_000), (256, 100_000)] {
            let mut xml = String::new();
            for level in 0..levels {
                xml.push_str("<n");
                for binding in 0..BINDINGS {
                    if level == 0 && binding == 0 {
                        write!(xml, " xmlns:ds='{DSIG}'").unwrap();
                    } else {
                        write!(xml, " xmlns:p{level}_{binding}='urn:test'").unwrap();
                    }
                }
                xml.push('>');
            }
            xml.push_str("<ds:SignedInfo>");
            xml.push_str(&"<a/>".repeat(children));
            xml.push_str("</ds:SignedInfo>");
            xml.push_str(&"</n>".repeat(levels));
            let options = ReaderOptions::hardened().with_max_depth(levels + 2);
            let document =
                Document::parse(StringEventReader::from_str_with_options(&xml, &options)).unwrap();
            let signed_info = document
                .document_element()
                .unwrap()
                .as_node()
                .descendants()
                .find(|node| node.local_name() == Some("SignedInfo"))
                .unwrap();
            let budget = 64 * (levels * BINDINGS + levels + children + 1);
            for listed in [false, true] {
                let engine = CanonicalizationEngine::builder()
                    .mode(CanonicalizationMode::Exclusive)
                    .inclusive_prefixes(iter::once("p0_1").filter(|_| listed))
                    .build();
                let mut expected = format!("<ds:SignedInfo xmlns:ds=\"{DSIG}\"");
                if listed {
                    expected.push_str(" xmlns:p0_1=\"urn:test\"");
                }
                expected.push('>');
                expected.push_str(&"<a></a>".repeat(children));
                expected.push_str("</ds:SignedInfo>");
                reset_scope_work(budget);
                let mut output = Vec::new();
                for chunk in engine.signature_subtree(signed_info) {
                    output.extend_from_slice(&chunk.unwrap());
                }
                assert_eq!(output, expected.as_bytes());
                let navigator_work = scope_work();
                assert!(navigator_work >= children);
                std::println!(
                    "c14n_signed_info bindings={} elements={children} listed={listed} visits={navigator_work}",
                    levels * BINDINGS
                );

                reset_scope_work(budget);
                let mut event_engine = EventEngine::new(&engine);
                let mut reader = StringEventReader::from_str_with_options(&xml, &options);
                let mut elements = 0;
                let mut event_bytes = 0;
                while let Some(event) = reader.next_raw_event() {
                    let event = event.unwrap();
                    elements += usize::from(matches!(event, crate::XmlEvent::StartElement { .. }));
                    event_bytes += event_engine.count_event(&event, reader.interner()).unwrap();
                }
                event_engine.finish().unwrap();
                assert_eq!(elements, levels + children + 1);
                assert_eq!(
                    event_bytes,
                    u64::try_from(expected.len() + 7 * levels).unwrap()
                );
                let event_work = scope_work();
                assert!(event_work >= children);
                std::println!(
                    "c14n_events bindings={} elements={children} listed={listed} visits={event_work}",
                    levels * BINDINGS
                );
                reset_scope_work(usize::MAX);
            }
        }
    }

    #[test]
    fn indexed_scopes_restore_all_shadowed_prefixes_and_missing_defaults() {
        let mut names = crate::Interner::new();
        let prefixes: Vec<_> = (0..64).map(|i| names.intern(format!("p{i}"))).collect();
        let outer = names.intern("urn:outer");
        let inner = names.intern("urn:inner");
        let mut scope = NamespaceStack::new();
        scope.extend(prefixes.iter().map(|&prefix| (Some(prefix), outer)));
        let mark = scope.len();
        scope.extend(prefixes.iter().map(|&prefix| (Some(prefix), inner)));
        scope.extend([(None, inner), (None, Atom::EMPTY)]);
        assert_eq!(scope.nearest(None), Some(Atom::EMPTY));
        for &prefix in &prefixes {
            assert_eq!(scope.nearest(Some(prefix)), Some(inner));
        }
        scope.truncate(mark);
        assert_eq!(scope.nearest(None), None);
        for &prefix in &prefixes {
            assert_eq!(scope.nearest(Some(prefix)), Some(outer));
        }
        scope.truncate(0);
        scope.extend([(Some(prefixes[0]), inner)]);
        assert_eq!(scope.nearest(Some(prefixes[0])), Some(inner));
        assert_eq!(scope.nearest(Some(prefixes[1])), None);
    }

    #[test]
    fn nearest_bindings_shadow_prefixes_and_drop_an_empty_default_namespace() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns="urn:outer" xmlns:p="urn:outer"><mid xmlns=""><leaf xmlns:p="urn:inner"/></mid></root>"#))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mid = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let leaf = doc
            .child_elements(mid)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();

        let all = in_scope_bindings_all(crate::dom::NodeRef::new(&doc, leaf).as_element().unwrap());
        assert_eq!(all.len(), 2);
        assert!(all.contains(&(None, Atom::EMPTY)));
        let p = all
            .iter()
            .find(|(prefix, _)| prefix.is_some())
            .expect("prefixed binding");
        assert_eq!(doc.interner().resolve(p.1), "urn:inner");

        let visible = in_scope_bindings(crate::dom::NodeRef::new(&doc, leaf).as_element().unwrap());
        assert_eq!(visible.len(), 1);
        assert_eq!(doc.interner().resolve(visible[0].1), "urn:inner");
    }
}
