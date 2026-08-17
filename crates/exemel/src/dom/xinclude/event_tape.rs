use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use crate::{Atom, Attribute, ExpandedName, Interner, NamespaceBinding, QName, Result, XmlEvent};
#[cfg(all(test, feature = "std"))]
use core::cell::Cell;

#[cfg(all(test, feature = "std"))]
std::thread_local! {
    static CAMPAIGN_NAME_LIMIT: Cell<Option<usize>> = const {
        Cell::new(None)
    };
}

#[derive(Debug)]
pub(super) struct RecordedEvent {
    pub event: XmlEvent<'static>,
    pub origin: Option<String>,
}

#[derive(Debug)]
pub(super) struct EventTape {
    pub names: Interner,
    pub events: VecDeque<RecordedEvent>,
    /// The atoms of `names` for the atoms of the interner that the last pushed event came from.
    imports: AtomImports,
}

impl EventTape {
    pub(super) fn new() -> Self {
        let names = Interner::new();
        #[cfg(all(test, feature = "std"))]
        let names = {
            let mut names = names;
            CAMPAIGN_NAME_LIMIT.with(|limit| {
                if let Some(limit) = limit.get() {
                    names.set_capacity_limits(limit, usize::MAX);
                }
            });
            names
        };
        Self {
            names,
            events: VecDeque::new(),
            imports: AtomImports::default(),
        }
    }
    #[cfg(all(test, feature = "std"))]
    pub(super) fn with_campaign_name_limit<T>(limit: usize, run: impl FnOnce() -> T) -> T {
        struct Reset(Option<usize>);
        impl Drop for Reset {
            fn drop(&mut self) {
                CAMPAIGN_NAME_LIMIT.with(|limit| limit.set(self.0));
            }
        }
        let _reset = Reset(CAMPAIGN_NAME_LIMIT.with(|current| current.replace(Some(limit))));
        run()
    }

    pub(super) fn push(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        origin: Option<&str>,
    ) -> Result<()> {
        self.push_owned(
            crate::reader::event_into_owned(event.clone()),
            names,
            origin.map(String::from),
        )
    }

    /// Push a record whose names are those of `names`, keeping its text.
    pub(super) fn push_record(&mut self, record: RecordedEvent, names: &Interner) -> Result<()> {
        self.push_owned(record.event, names, record.origin)
    }

    fn push_owned(
        &mut self,
        mut event: XmlEvent<'static>,
        names: &Interner,
        origin: Option<String>,
    ) -> Result<()> {
        check_capacity(&self.names, &event, names)?;
        self.imports.select(names);
        self.imports.remap(&mut event, &mut self.names, names);
        self.events.push_back(RecordedEvent { event, origin });
        Ok(())
    }

    /// Record that an external entity produced the last pushed event.
    pub(super) fn retain_origin(&mut self, origin: crate::model::EventOrigin<'_>) {
        self.events
            .back_mut()
            .expect("an origin follows the event that it describes")
            .origin = Some(String::from(origin.base_uri()));
    }

    pub(super) fn append(&mut self, other: Self) -> Result<()> {
        if self.events.is_empty() {
            *self = other;
            return Ok(());
        }
        // A table of its own keeps the one of `self` for the source that it pushes from.
        let mut imports = AtomImports::default();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "imports is a fresh default; its first import selects the same source table before any cached entry exists.")]
        imports.select(&other.names);
        let all_names_fit = self.names.can_merge_without_lookup(&other.names);
        for mut record in other.events {
            // Every name added by this loop comes from the same immutable source table.
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "check_capacity begins with the identical can_merge_without_lookup check and immediately returns Ok(()).")]
            !all_names_fit {
                check_capacity(&self.names, &record.event, &other.names)?;
            }
            imports.remap(&mut record.event, &mut self.names, &other.names);
            self.events.push_back(record);
        }
        Ok(())
    }
}

/// Fail if the names of `event`, which come from `source`, do not fit in `names`.
fn check_capacity(names: &Interner, event: &XmlEvent<'_>, source: &Interner) -> Result<()> {
    if names.can_merge_without_lookup(source) {
        return Ok(());
    }
    let (mut count, mut bytes) = (0_usize, 0_usize);
    for_each_name(event, |atom| {
        count += 1;
        bytes = bytes.saturating_add(source.resolve(atom).len());
    });
    // Counting every name as new is an upper bound, so an event within it needs no lookups.
    if names.fits_new_names(count, bytes) {
        return Ok(());
    }
    #[cfg(all(test, feature = "std"))]
    crate::dom::campaign_work::record(crate::dom::campaign_work::Work::XIncludeNameSlow);
    let mut atoms = Vec::with_capacity(count);
    for_each_name(event, |atom| atoms.push(atom));
    names.check_capacity(atoms.into_iter().map(|atom| source.resolve(atom)))
}

/// Call `f` with each name atom of `event`.
fn for_each_name(event: &XmlEvent<'_>, mut f: impl FnMut(Atom)) {
    fn name(f: &mut impl FnMut(Atom), name: QName, expanded: ExpandedName) {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Valid events have equal QName.local and ExpandedName.local; the other callback visits the same atom.")]
        f(name.local);
        name.prefix.into_iter().for_each(&mut *f);
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Valid events have equal QName.local and ExpandedName.local; the first callback already visited this atom.")]
        f(expanded.local);
        expanded.namespace.into_iter().for_each(f);
    }
    match event {
        XmlEvent::StartElement {
            name: element,
            expanded,
            attributes,
            namespaces,
            ..
        } => {
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The original helper still executes all callbacks; its unit result is replaced with the identical unit default.")]
            name(&mut f, *element, *expanded);
            for attribute in attributes {
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The original helper still executes all callbacks; its unit result is replaced with the identical unit default.")]
                name(&mut f, attribute.name, attribute.expanded);
            }
            for namespace in namespaces {
                f(namespace.uri);
                namespace.prefix.into_iter().for_each(&mut f);
            }
        }
        XmlEvent::EndElement {
            name: element,
            expanded,
        } =>
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "name invokes the same callbacks before returning unit; default_after executes that entire call and replaces its unit return with the identical unit default.")]
        {
            name(&mut f, *element, *expanded);
        }
        _ => {}
    }
}

/// The atoms of one interner for the atoms of a source interner, filled as names are first seen.
#[derive(Debug, Default)]
struct AtomImports {
    source: Option<NonZeroUsize>,
    atoms: Vec<Option<Atom>>,
}

impl AtomImports {
    /// Use the table for `source`, and clear it when it holds the atoms of another interner.
    fn select(&mut self, source: &Interner) {
        self.select_source(source.identity());
    }

    fn select_source(&mut self, identity: Option<NonZeroUsize>) {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Re-interning after clearing this optimization cache returns the same destination atom for each complete source string.")]
        identity.is_none() || identity != self.source {
            self.atoms.clear();
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Leaving source at its initial None only clears the import cache on every identified source selection; identity-less sources are independently cleared each time.")]
            self.source = identity;
        }
    }

    fn import(&mut self, names: &mut Interner, source: &Interner, atom: Atom) -> Atom {
        let index = atom.index() as usize;
        if index >= self.atoms.len() {
            self.atoms.resize(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "One extra None cache slot holds no imported value; get_or_insert_with fills it with the same interned name on first use.")]
                index +
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "One extra None cache slot holds no imported value; get_or_insert_with fills it with the same interned name on first use.")]
                1,
                None,
            );
        }
        *self.atoms[index].get_or_insert_with(|| {
            #[cfg(all(test, feature = "std"))]
            crate::dom::campaign_work::record(crate::dom::campaign_work::Work::XIncludeAtomImport);
            names.intern(source.resolve(atom))
        })
    }

    /// Replace the atoms of `event`, which come from `source`, with those of `names`.
    fn remap(&mut self, event: &mut XmlEvent<'static>, names: &mut Interner, source: &Interner) {
        let mut name = |imports: &mut Self, name: &mut QName, expanded: &mut ExpandedName| {
            let local = imports.import(names, source, name.local);
            name.prefix = name
                .prefix
                .map(|prefix| imports.import(names, source, prefix));
            name.local = local;
            *expanded = ExpandedName::new(
                expanded
                    .namespace
                    .map(|namespace| imports.import(names, source, namespace)),
                local,
            );
        };
        match event {
            XmlEvent::StartElement {
                name: element,
                expanded,
                attributes,
                namespaces,
                ..
            } => {
                name(self, element, expanded);
                for attribute in attributes {
                    name(self, &mut attribute.name, &mut attribute.expanded);
                }
                for namespace in namespaces {
                    namespace.prefix = namespace
                        .prefix
                        .map(|prefix| self.import(names, source, prefix));
                    namespace.uri = self.import(names, source, namespace.uri);
                }
            }
            XmlEvent::EndElement {
                name: element,
                expanded,
            } => name(self, element, expanded),
            _ => {}
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Context {
    pub base: Option<String>,
    pub namespaces: Vec<(Option<String>, String)>,
    pub boundary: bool,
}

impl Context {
    /// The context of an element with `attributes` and `namespaces` whose parent element has the
    /// context `parent`.
    pub(super) fn child(
        parent: Option<&Self>,
        attributes: &[Attribute<'_>],
        namespaces: &[NamespaceBinding],
        names: &Interner,
        origin: Option<&str>,
    ) -> Self {
        let root = Self::default();
        parent
            .unwrap_or(&root)
            .enter(attributes, namespaces, names, origin)
    }

    /// The context of a child element with `attributes` and `namespaces`.
    pub(super) fn enter(
        &self,
        attributes: &[Attribute<'_>],
        namespaces: &[NamespaceBinding],
        names: &Interner,
        origin: Option<&str>,
    ) -> Self {
        let mut result = self.clone();
        if let Some(origin) = origin {
            result.base = Some(String::from(origin));
            result.boundary = true;
        }
        for attr in attributes {
            if attr.expanded.namespace == Some(crate::Atom::XML_NS_URI)
                && names.resolve(attr.expanded.local) == "base"
            {
                result.base = Some(result.base.as_deref().map_or_else(
                    || String::from(attr.value.as_str()),
                    |base| crate::uri::resolve(base, attr.value.as_str()),
                ));
            }
        }
        for namespace in namespaces {
            let prefix = namespace
                .prefix
                .map(|prefix| String::from(names.resolve(prefix)));
            result
                .namespaces
                .retain(|(existing, _)| *existing != prefix);
            result
                .namespaces
                .push((prefix, String::from(names.resolve(namespace.uri))));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use alloc::vec;

    #[test]
    fn anonymous_atom_tables_never_reuse_another_sources_mapping() {
        let mut destination = Interner::new();
        let mut imports = AtomImports::default();
        for lexical in ["first-source", "second-source"] {
            let mut source = Interner::new();
            let atom = source.intern(lexical);
            imports.select_source(None);
            let imported = imports.import(&mut destination, &source, atom);
            assert_eq!(destination.resolve(imported), lexical);
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn identified_atom_tables_reuse_mappings_without_another_name_import() {
        use crate::dom::campaign_work::{self, Work};
        let mut source = Interner::new();
        let atom = source.intern("retained");
        let mut destination = Interner::new();
        let mut imports = AtomImports::default();
        imports.select(&source);
        let expected = imports.import(&mut destination, &source, atom);
        let (actual, work) = campaign_work::observe(|| {
            imports.select(&source);
            imports.import(&mut destination, &source, atom)
        });
        assert_eq!(actual, expected);
        assert_eq!(work.get(&Work::XIncludeAtomImport), None);
    }

    #[test]
    fn tape_admits_name_bytes_only_at_the_real_byte_budget() {
        let mut source = Interner::new();
        let (start, _) = element(&mut source, "a-long-element-name");
        let mut tape = EventTape::new();
        let existing = tape.names.stored_bytes();
        tape.names
            .set_capacity_limits(usize::MAX, existing + "a-long-element-name".len() - 1);
        assert!(
            tape.push(&start, &source, None)
                .unwrap_err()
                .is_capacity_exceeded()
        );
        assert!(tape.events.is_empty());
        tape.names
            .set_capacity_limits(usize::MAX, existing + "a-long-element-name".len());
        tape.push(&start, &source, None).unwrap();
        assert_eq!(tape.events.len(), 1);
    }

    #[test]
    fn empty_append_moves_the_existing_tape_and_nonempty_append_propagates_capacity() {
        let mut source = Interner::new();
        let (start, _) = element(&mut source, "known");
        let (unknown, _) = element(&mut source, "unknown");
        let mut input = EventTape::new();
        input.push(&start, &source, None).unwrap();
        input.events.reserve(100);
        let pointer = input.events.as_slices().0.as_ptr();
        let identity = input.names.identity();
        let mut output = EventTape::new();
        output.append(input).unwrap();
        assert_eq!(output.events.as_slices().0.as_ptr(), pointer);
        assert_eq!(output.names.identity(), identity);
        output
            .names
            .set_capacity_limits(output.names.len(), usize::MAX);
        let mut tail = EventTape::new();
        tail.push(&unknown, &source, None).unwrap();
        assert!(output.append(tail).unwrap_err().is_capacity_exceeded());
        assert_eq!(output.events.len(), 1);
    }

    #[test]
    fn unused_source_names_do_not_prevent_an_append_at_capacity() {
        let mut source = Interner::new();
        let (known, _) = element(&mut source, "known");
        let mut output = EventTape::new();
        output.push(&known, &source, None).unwrap();
        output
            .names
            .set_capacity_limits(output.names.len(), output.names.stored_bytes());
        let mut tail = EventTape::new();
        tail.push(&known, &source, Some("urn:tail")).unwrap();
        tail.names.intern("unused-name-that-does-not-fit");
        output.append(tail).unwrap();
        assert_eq!(output.events.len(), 2);
        assert_eq!(
            output.events.back().unwrap().origin.as_deref(),
            Some("urn:tail")
        );
        assert!(output.names.get("unused-name-that-does-not-fit").is_none());
    }

    #[test]
    fn an_append_that_exceeds_capacity_keeps_only_the_admitted_prefix() {
        let mut source = Interner::new();
        let (known, _) = element(&mut source, "known");
        let (admitted, _) = element(&mut source, "admitted");
        let (rejected, _) = element(&mut source, "rejected");
        let mut output = EventTape::new();
        output.push(&known, &source, None).unwrap();
        output.names.set_capacity_limits(
            output.names.len() + 1,
            output.names.stored_bytes() + "admitted".len(),
        );
        let mut tail = EventTape::new();
        tail.push(&admitted, &source, Some("urn:admitted")).unwrap();
        tail.push(&rejected, &source, Some("urn:rejected")).unwrap();
        assert!(output.append(tail).unwrap_err().is_capacity_exceeded());
        assert_eq!(output.events.len(), 2);
        assert_eq!(
            output.events.back().unwrap().origin.as_deref(),
            Some("urn:admitted")
        );
        assert!(output.names.get("admitted").is_some());
        assert!(output.names.get("rejected").is_none());
    }

    #[test]
    fn prefix_and_namespace_admission_are_checked_even_without_a_declaration_event() {
        for missing_prefix in [false, true] {
            let mut source = Interner::new();
            let local = source.intern("known");
            let prefix = source.intern("p");
            let namespace = source.intern("urn:known");
            let end = XmlEvent::EndElement {
                name: QName {
                    prefix: Some(prefix),
                    local,
                },
                expanded: ExpandedName::new(Some(namespace), local),
            };
            let mut tape = EventTape::new();
            tape.names.intern("known");
            tape.names
                .intern(if missing_prefix { "urn:known" } else { "p" });
            tape.names.set_capacity_limits(tape.names.len(), usize::MAX);
            assert!(
                tape.push(&end, &source, None)
                    .unwrap_err()
                    .is_capacity_exceeded()
            );
            assert!(tape.events.is_empty());
        }
    }

    #[test]
    #[cfg(feature = "std")]
    fn exact_conservative_name_bounds_keep_the_fast_path_and_imports_do_not_shrink() {
        use crate::dom::campaign_work::{self, Work};
        let mut source = Interner::new();
        let (_, end) = element(&mut source, "new");
        let mut names = Interner::new();
        names.set_capacity_limits(names.len() + 2, names.stored_bytes() + 6);
        let ((), work) = campaign_work::observe(|| check_capacity(&names, &end, &source).unwrap());
        assert_eq!(work.get(&Work::XIncludeNameSlow), None);

        // When the entire source table fits via can_merge_without_lookup, repeated atoms in one
        // event that would exceed fits_new_names still skip the slow lookup path.
        let mut repeated_source = Interner::new();
        let (mut repeated_start, _) = element(&mut repeated_source, "a");
        if let XmlEvent::StartElement { attributes, .. } = &mut repeated_start {
            let attr = repeated_source.intern("a");
            for _ in 0..8 {
                attributes.push(Attribute {
                    name: QName::local(attr),
                    expanded: ExpandedName::no_namespace(attr),
                    value: crate::XmlText::from("v"),
                });
            }
        }
        let mut merged_names = Interner::new();
        merged_names.set_capacity_limits(
            merged_names.len() + repeated_source.len(),
            merged_names.stored_bytes() + repeated_source.stored_bytes(),
        );
        assert!(merged_names.can_merge_without_lookup(&repeated_source));
        let ((), work) = campaign_work::observe(|| {
            check_capacity(&merged_names, &repeated_start, &repeated_source).unwrap();
        });
        assert_eq!(work.get(&Work::XIncludeNameSlow), None);

        let mut names = Interner::new();
        let low = source.intern("low");
        let high = source.intern("high");
        let mut imports = AtomImports::default();
        imports.select(&source);
        let ((), work) = campaign_work::observe(|| {
            let first = imports.import(&mut names, &source, high);
            let lower = imports.import(&mut names, &source, low);
            assert_eq!(imports.import(&mut names, &source, high), first);
            assert_eq!(names.resolve(lower), "low");
        });
        assert_eq!(work.get(&Work::XIncludeAtomImport), Some(&2));
    }

    fn element(source: &mut Interner, local: &str) -> (XmlEvent<'static>, XmlEvent<'static>) {
        let local = source.intern(local);
        let name = QName {
            prefix: None,
            local,
        };
        let expanded = ExpandedName::new(None, local);
        let start = XmlEvent::StartElement {
            name,
            expanded,
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: true,
        };
        (start, XmlEvent::EndElement { name, expanded })
    }

    #[test]
    fn a_full_tape_admits_known_names_and_rejects_new_ones() {
        let mut source = Interner::new();
        let (start, end) = element(&mut source, "known");
        let (unseen, _) = element(&mut source, "unseen");
        let mut tape = EventTape::new();
        tape.push(&start, &source, None).unwrap();
        tape.names.set_capacity_limits(tape.names.len(), usize::MAX);
        tape.push(&end, &source, None).unwrap();
        let error = tape.push(&unseen, &source, None).unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");
        assert_eq!(tape.events.len(), 2);
    }

    #[test]
    fn interleaved_source_tables_and_appended_tapes_keep_names_and_origins() {
        let mut first = Interner::new();
        let mut second = Interner::new();
        let (one, one_end) = element(&mut first, "first");
        let (two, two_end) = element(&mut second, "second");
        let mut tape = EventTape::new();
        tape.push(&one, &first, Some("urn:first")).unwrap();
        tape.push(&two, &second, Some("urn:second")).unwrap();
        tape.push(&one_end, &first, None).unwrap();
        let mut tail = EventTape::new();
        tail.push(&two_end, &second, Some("urn:tail")).unwrap();
        tape.append(tail).unwrap();
        for (record, (expected, origin)) in tape.events.iter().zip([
            ("first", Some("urn:first")),
            ("second", Some("urn:second")),
            ("first", None),
            ("second", Some("urn:tail")),
        ]) {
            let (name, expanded) = match &record.event {
                XmlEvent::StartElement { name, expanded, .. }
                | XmlEvent::EndElement { name, expanded } => Some((name, expanded)),
                _ => None,
            }
            .expect("element event");
            assert_eq!(tape.names.resolve(name.local), expected);
            assert_eq!(tape.names.resolve(expanded.local), expected);
            assert_eq!(record.origin.as_deref(), origin);
        }
    }

    #[test]
    fn capacity_checks_include_attribute_namespace_and_end_element_names() {
        let mut source = Interner::new();
        let (known, _) = element(&mut source, "known");
        let (_, new_end) = element(&mut source, "new-end");
        let attribute = source.intern("new-attribute");
        let prefix = source.intern("new-prefix");
        let uri = source.intern("urn:new");
        let mut with_attribute = known.clone();
        if let XmlEvent::StartElement { attributes, .. } = &mut with_attribute {
            attributes.push(Attribute {
                name: QName::local(attribute),
                expanded: ExpandedName::no_namespace(attribute),
                value: crate::XmlText::from("value"),
            });
        }
        let mut with_namespace = known.clone();
        if let XmlEvent::StartElement { namespaces, .. } = &mut with_namespace {
            namespaces.push(NamespaceBinding {
                prefix: Some(prefix),
                uri: Atom::XML_NS_URI,
            });
        }
        let mut with_namespace_uri = known.clone();
        if let XmlEvent::StartElement { namespaces, .. } = &mut with_namespace_uri {
            namespaces.push(NamespaceBinding { prefix: None, uri });
        }
        for event in [new_end, with_attribute, with_namespace, with_namespace_uri] {
            let mut tape = EventTape::new();
            tape.push(&known, &source, None).unwrap();
            tape.names.set_capacity_limits(tape.names.len(), usize::MAX);
            let before = tape.events.len();
            assert!(
                tape.push(&event, &source, None)
                    .unwrap_err()
                    .is_capacity_exceeded()
            );
            assert_eq!(
                tape.events.len(),
                before,
                "failed events must not be recorded"
            );
        }
    }

    #[test]
    fn child_context_shadows_bindings_and_recognizes_only_xml_base() {
        let mut names = Interner::new();
        let base = names.intern("base");
        let lang = names.intern("lang");
        let prefix = names.intern("p");
        let replacement = names.intern("urn:new");
        let attribute = |local, namespace: Option<Atom>, value: &'static str| Attribute {
            name: QName {
                prefix: namespace.map(|_| Atom::XML),
                local,
            },
            expanded: ExpandedName::new(namespace, local),
            value: crate::XmlText::from(value),
        };
        let parent = Context {
            base: Some(String::from("https://example.test/parent/")),
            namespaces: vec![(Some(String::from("p")), String::from("urn:old"))],
            boundary: false,
        };
        let child = parent.enter(
            &[
                attribute(base, None, "ignored/"),
                attribute(lang, Some(Atom::XML_NS_URI), "also-ignored/"),
                attribute(base, Some(Atom::XML_NS_URI), "child/"),
            ],
            &[NamespaceBinding {
                prefix: Some(prefix),
                uri: replacement,
            }],
            &names,
            Some("https://example.test/entity/"),
        );
        assert_eq!(
            child.base.as_deref(),
            Some("https://example.test/entity/child/")
        );
        assert!(child.boundary);
        assert_eq!(
            child.namespaces,
            [(Some(String::from("p")), String::from("urn:new"))]
        );
        assert_eq!(parent.base.as_deref(), Some("https://example.test/parent/"));
        assert_eq!(parent.namespaces[0].1, "urn:old");
        assert!(!parent.boundary);
    }

    #[test]
    fn non_element_events_pass_slow_name_capacity_check() {
        let mut source = Interner::new();
        source.intern("unused-source-name");
        let mut names = Interner::new();
        names.set_capacity_limits(names.len(), usize::MAX);
        let text = XmlEvent::Text(crate::XmlText::from("plain text"));
        check_capacity(&names, &text, &source).expect("non-element event needs no interned names");
    }
}
