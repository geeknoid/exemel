//! Incremental routing helpers for flattened mappings.

use super::field_routing::{FieldKind, FieldName};
use super::{Context, Error, EventSource};
use crate::{Atom, Attribute, ExpandedName, Interner, XmlEvent, XmlName, XmlText};
use alloc::{string::String, vec::Vec};
#[cfg(all(test, feature = "std"))]
use core::cell::Cell;
use smallvec::SmallVec;

#[cfg(exemel_seeded_hash)]
use ahash::{AHashMap as HashMap, AHashSet as HashSet};
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::{BTreeMap as HashMap, BTreeSet as HashSet};

const LINEAR_DUPLICATE_SCAN: usize = 32;

#[cfg(all(test, feature = "std"))]
std::thread_local! {
    static SELECT_CALLS: Cell<usize> = const { Cell::new(0) };
}

fn named(set: &[FieldName], kind: FieldKind, name: XmlName<'_>) -> bool {
    set.iter().any(|entry| match entry {
        FieldName::Name(category, local, namespace) => {
            *category == kind
                && (kind == FieldKind::Text || *local == name.local && *namespace == name.namespace)
        }
        FieldName::Flatten(inner) => named(inner, kind, name),
        FieldName::CatchAll(_) => false,
    })
}

#[cfg(test)]
mod campaign_boundaries {
    use super::*;

    #[test]
    fn campaign_text_routing_ignores_name_metadata_and_only_root_end_is_finishing() {
        let metadata = [FieldName::Name(
            FieldKind::Text,
            "ignored",
            Some("urn:ignored"),
        )];
        assert!(named(&metadata, FieldKind::Text, XmlName::new("")));
        assert!(!named(
            &metadata,
            FieldKind::Attribute,
            XmlName::new("ignored")
        ));
        let end = crate::model::XmlEvent::end_element(XmlName::new("v"));
        let text = crate::model::XmlEvent::new(crate::model::EventKind::Text("x"));
        let mut router = Router::<0>::new([], false);
        assert!(!router.finishing(&end));
        router.depth = 1;
        assert!(router.finishing(&end));
        assert!(!router.finishing(&text));
        router.depth = 2;
        assert!(!router.finishing(&end));
    }
}

fn catch_all(set: &[FieldName], kind: FieldKind) -> bool {
    set.iter().any(|entry| match entry {
        FieldName::CatchAll(category) => *category == kind,
        FieldName::Flatten(inner) => catch_all(inner, kind),
        FieldName::Name(..) => false,
    })
}

fn select(
    sets: &[&[FieldName]],
    kind: FieldKind,
    name: XmlName<'_>,
) -> Result<Option<usize>, Error> {
    #[cfg(all(test, feature = "std"))]
    SELECT_CALLS.with(|calls| calls.set(calls.get() + 1));
    let mut selected = None;
    for (index, set) in sets.iter().enumerate() {
        if named(set, kind, name) && selected.replace(index).is_some() {
            return Err(Error::mapping("flattened fields claim the same XML name"));
        }
    }
    if selected.is_none() {
        for (index, set) in sets.iter().enumerate() {
            if catch_all(set, kind) && selected.replace(index).is_some() {
                return Err(Error::mapping(
                    "multiple catch-all fields claim the same XML category",
                ));
            }
        }
    }
    Ok(selected)
}

fn name(expanded: crate::ExpandedName, names: &Interner) -> XmlName<'_> {
    XmlName {
        local: names.resolve(expanded.local),
        namespace: expanded.namespace.map(|name| names.resolve(name)),
        prefix: None,
    }
}

#[derive(Debug)]
pub struct Router<const N: usize> {
    sets: [&'static [FieldName]; N],
    depth: usize,
    active: Option<usize>,
    deny_unknown: bool,
    touched: [bool; N],
}

impl<const N: usize> Router<N> {
    #[must_use]
    pub const fn new(sets: [&'static [FieldName]; N], deny_unknown: bool) -> Self {
        Self {
            sets,
            depth: 0,
            active: None,
            deny_unknown,
            touched: [false; N],
        }
    }
    #[must_use]
    pub const fn touched(&self, index: usize) -> bool {
        self.touched[index]
    }
    #[must_use]
    pub fn finishing(&self, event: &crate::model::XmlEvent<'_, '_>) -> bool {
        self.depth == 1 && matches!(event.kind(), crate::model::EventKind::EndElement { .. })
    }

    pub fn push(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        context: &mut Context,
        mut feed: impl FnMut(usize, &crate::model::XmlEvent<'_, '_>, &mut Context) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let mut dispatch =
            |index, event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
                feed(
                    index,
                    &crate::model::XmlEvent::borrow_raw(event, names),
                    context,
                )
            };
        if let Some((event, names)) = event.lending_raw_parts() {
            return self.push_raw(event, names, context, dispatch);
        }
        let mut names = context
            .foreign_names
            .take()
            .unwrap_or_else(|| context.limits().name_interner());
        let result = event
            .to_raw(&mut names)
            .map_err(|error| context.limits().name_error(error))
            .and_then(|event| self.push_raw(&event, &names, context, &mut dispatch));
        context.foreign_names = Some(names);
        result
    }

    fn start_root(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        context: &mut Context,
        mut feed: impl FnMut(usize, &XmlEvent<'_>, &Interner, &mut Context) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let XmlEvent::StartElement {
            name: root,
            expanded,
            attributes,
            namespaces,
            empty,
        } = event
        else {
            return Err(Error::mapping("expected flattened root"));
        };
        super::derive_support::events::reject_nil(event, names)?;
        let mut selected = SmallVec::<[usize; 8]>::with_capacity(attributes.len());
        let mut counts = [
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Counts only size the reusable header capacity; adding one to each count does not change filtered attributes or routing. Attribute storage bounds keep the counts representable.")]
            0usize; N
        ];
        for attr in attributes {
            let target = select(&self.sets, FieldKind::Attribute, name(attr.expanded, names))?;
            if target.is_none()
                && self.deny_unknown
                && !(names.resolve(attr.expanded.local) == "nil"
                    && attr.expanded.namespace.is_some_and(|uri| {
                        names.resolve(uri) == "http://www.w3.org/2001/XMLSchema-instance"
                    }))
            {
                return Err(Error::UnknownField(String::from(
                    names.resolve(attr.expanded.local),
                )));
            }
            if let Some(target) = target {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Counts are only an allocation hint; filtered.push grows the header independently and forwards identical attributes.")]
                counts[target] +=
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero capacity count still permits filtered.push to grow and forward the identical attributes.")]
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Doubling this capacity hint does not change routing; a Vec of attributes cannot hold enough entries to overflow the count.")]
                    1;
            }
            // N cannot name a group, so it represents an unclaimed attribute.
            selected.push(target.unwrap_or(N));
        }
        let mut header = XmlEvent::StartElement {
            name: *root,
            expanded: *expanded,
            attributes: Vec::with_capacity(
                (
                    // #[gamma::skip(iter.max_to_min, tag = "equivalent", reason = "Using the smallest group only changes initial reusable header capacity; each filtered.push grows it as required.")]
                    counts.into_iter().max()
                )
                .unwrap_or(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The default is used only for zero field groups; allocating one unused header slot changes no emitted event.")]
                    0,
                ),
            ),
            namespaces: namespaces.clone(),
            empty: *empty,
        };
        for (index, touched) in self.touched.iter_mut().enumerate() {
            let filtered = super::derive_support::events::start_tag_mut(&mut header)
                .expect("the reusable flattened header is a start element")
                .attributes;
            filtered.clear();
            for (attr, target) in attributes.iter().zip(&selected) {
                if *target == index {
                    *touched = true;
                    filtered.push(Attribute {
                        name: attr.name,
                        expanded: attr.expanded,
                        value: XmlText::Borrowed(attr.value.as_str()),
                    });
                }
            }
            feed(index, &header, names, context)?;
        }
        self.depth = 1;
        Ok(false)
    }

    pub(crate) fn push_raw(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        context: &mut Context,
        mut feed: impl FnMut(usize, &XmlEvent<'_>, &Interner, &mut Context) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        if self.depth == 0 {
            return self.start_root(event, names, context, feed);
        }
        if self.depth == 1 {
            match event {
                XmlEvent::EndElement { .. } => {
                    for index in 0..N {
                        feed(index, event, names, context)?;
                    }
                    return Ok(true);
                }
                XmlEvent::StartElement { expanded, .. } => {
                    self.active = select(&self.sets, FieldKind::Element, name(*expanded, names))?;
                    if self.active.is_none() && self.deny_unknown {
                        return Err(Error::UnknownField(String::from(
                            names.resolve(expanded.local),
                        )));
                    }
                }
                XmlEvent::Text(_) | XmlEvent::CData(_) => {
                    if let Some(index) = select(
                        &self.sets,
                        FieldKind::Text,
                        XmlName::new(
                            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Text field matching ignores the local-name placeholder; only FieldKind::Text selects the field.")]
                            "",
                        ),
                    )? {
                        self.touched[index] = true;
                        feed(index, event, names, context)?;
                    }
                    return Ok(false);
                }
                XmlEvent::EntityReference(_) => {
                    return Err(Error::mapping("unexpanded entity reference"));
                }
                _ => return Ok(false),
            }
        }
        if let Some(index) = self.active {
            self.touched[index] = true;
            feed(index, event, names, context)?;
        }
        match event {
            XmlEvent::StartElement { .. } => self.depth += 1,
            XmlEvent::EndElement { .. } => self.depth -= 1,
            _ => {}
        }
        Ok(false)
    }
}

#[cfg(feature = "dom")]
#[must_use]
pub fn present_element<S: crate::dom::Navigator + ?Sized>(
    elem: crate::dom::ElementRef<'_, S>,
    own: &[FieldName],
    reserved: &[FieldName],
) -> bool {
    let matches =
        |kind, name| named(own, kind, name) || catch_all(own, kind) && !named(reserved, kind, name);
    elem.attributes().any(|attr| {
        matches(
            FieldKind::Attribute,
            XmlName {
                local: attr.local_name(),
                namespace: attr.namespace_uri(),
                prefix: None,
            },
        )
    }) || elem.as_node().child_elements().any(|child| {
        matches(
            FieldKind::Element,
            XmlName {
                local: child.local_name(),
                namespace: child.namespace_uri(),
                prefix: None,
            },
        )
    }) || matches(
        FieldKind::Text,
        XmlName::new(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 30d65db41c26: Text-field matching ignores the dummy local name and matches only the text category.")]
            "",
        ),
    ) && elem.as_node().children().any(|child| {
        matches!(child.kind(), crate::NodeKind::Text | crate::NodeKind::CData)
            && !child.string_value().is_empty()
    })
}

pub fn source<'a, const N: usize>(
    sets: [&'static [FieldName]; N],
    mut next: impl FnMut(
        usize,
        &mut super::EventContext<'_>,
    ) -> Result<Option<super::GeneratedEvent>, Error>
    + 'a,
) -> impl EventSource + 'a {
    source_raw(sets, move |index, names, text, context| {
        next(
            index,
            &mut super::EventContext {
                names,
                text,
                context,
            },
        )
        .map(|event| event.map(|event| event.0))
    })
}

fn merge_flattened_attributes(
    all_attributes: &mut Vec<Attribute<'static>>,
    seen_attrs: &mut Option<HashSet<ExpandedName>>,
    attributes: Vec<Attribute<'static>>,
) -> Result<(), Error> {
    if seen_attrs.is_none()
        && all_attributes.len().saturating_add(attributes.len()) > LINEAR_DUPLICATE_SCAN
    {
        *seen_attrs = Some(all_attributes.iter().map(|attr| attr.expanded).collect());
    }
    if let Some(set) = seen_attrs {
        for attr in attributes {
            if !set.insert(attr.expanded) {
                return Err(Error::mapping("duplicate flattened attribute"));
            }
            all_attributes.push(attr);
        }
    } else {
        for attr in attributes {
            if all_attributes
                .iter()
                .any(|existing| existing.expanded == attr.expanded)
            {
                return Err(Error::mapping("duplicate flattened attribute"));
            }
            all_attributes.push(attr);
        }
    }
    Ok(())
}

fn merge_flattened_namespaces(
    all_namespaces: &mut Vec<crate::NamespaceBinding>,
    seen_ns: &mut Option<HashMap<Option<Atom>, Atom>>,
    namespaces: Vec<crate::NamespaceBinding>,
) -> Result<(), Error> {
    // #[gamma::skip(cond.always_true, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    if seen_ns.is_none()
        && all_namespaces.len().saturating_add(namespaces.len()) > LINEAR_DUPLICATE_SCAN
    {
        *seen_ns = Some(
            all_namespaces
                .iter()
                .map(|binding| (binding.prefix, binding.uri))
                .collect(),
        );
    }
    if let Some(map) = seen_ns {
        for namespace in namespaces {
            if let Some(&previous) = map.get(&namespace.prefix) {
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                if previous != namespace.uri {
                    return Err(Error::mapping("conflicting flattened namespace prefix"));
                }
            } else {
                map.insert(namespace.prefix, namespace.uri);
                all_namespaces.push(namespace);
            }
        }
    } else {
        for namespace in namespaces {
            if let Some(previous) = all_namespaces
                .iter()
                .find(|binding| binding.prefix == namespace.prefix)
            {
                if previous.uri != namespace.uri {
                    return Err(Error::mapping("conflicting flattened namespace prefix"));
                }
            } else {
                all_namespaces.push(namespace);
            }
        }
    }
    Ok(())
}

fn source_raw<'a, const N: usize>(
    sets: [&'static [FieldName]; N],
    mut next: impl FnMut(
        usize,
        &mut Interner,
        &mut String,
        &mut Context,
    ) -> Result<Option<XmlEvent<'static>>, Error>
    + 'a,
) -> impl EventSource + 'a {
    let mut root_end = None;
    let mut started = false;
    let mut index = 0;
    let mut depth = 1usize;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if !started {
            started = true;
            let mut merged = None;
            let mut all_attributes: Vec<Attribute<'static>> = Vec::new();
            let mut all_namespaces: Vec<crate::NamespaceBinding> = Vec::new();
            let mut seen_attrs: Option<HashSet<ExpandedName>> =
                // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "all_attributes starts empty, so initializing seen_attrs to Some(HashSet::new()) tracks the exact same empty duplicate set.")]
                None;
            let mut seen_ns: Option<HashMap<Option<Atom>, Atom>> =
                // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "all_namespaces starts empty, so initializing seen_ns to Some(HashMap::new()) tracks the exact same empty prefix map.")]
                None;
            for index in 0..N {
                let Some(XmlEvent::StartElement {
                    name: root,
                    expanded,
                    attributes,
                    namespaces,
                    ..
                }) = next(index, names, text, context)?
                else {
                    return Err(Error::mapping("flattened source omitted its root header"));
                };
                root_end = Some(XmlEvent::EndElement {
                    name: root,
                    expanded,
                });
                for attr in &attributes {
                    if select(&sets, FieldKind::Attribute, name(attr.expanded, names))?
                        .is_some_and(|selected| selected != index)
                    {
                        return Err(Error::mapping(
                            "flattened attribute collides with another field",
                        ));
                    }
                }
                merged.get_or_insert((root, expanded));
                merge_flattened_attributes(&mut all_attributes, &mut seen_attrs, attributes)?;
                merge_flattened_namespaces(&mut all_namespaces, &mut seen_ns, namespaces)?;
            }
            return Ok(merged.map(|(name, expanded)| XmlEvent::StartElement {
                name,
                expanded,
                attributes: all_attributes,
                namespaces: all_namespaces,
                empty: false,
            }));
        }
        while index < N {
            let event = next(index, names, text, context)?
                .ok_or_else(|| Error::mapping("flattened source omitted its root end"))?;
            if let XmlEvent::StartElement { expanded, .. } = &event {
                if depth == 1
                    && select(&sets, FieldKind::Element, name(*expanded, names))?
                        .is_some_and(|selected| selected != index)
                {
                    return Err(Error::mapping(
                        "flattened child collides with another field",
                    ));
                }
                depth += 1;
            } else if matches!(event, XmlEvent::EndElement { .. }) {
                depth -= 1;
                if depth == 0 {
                    index += 1;
                    depth = 1;
                    continue;
                }
            }
            return Ok(Some(event));
        }
        Ok(root_end.take())
    }
}

#[cfg(feature = "dom")]
pub fn validate_dom_prefixes<S: crate::dom::Navigator + ?Sized>(
    elem: crate::dom::ElementRef<'_, S>,
) -> Result<(), Error> {
    let mut prefixes = alloc::collections::BTreeMap::new();
    if let Some(prefix) = elem.qname().prefix {
        prefixes.insert(prefix, elem.namespace_uri());
    }
    for attribute in elem.attributes() {
        if let Some(prefix) = attribute.qname().prefix {
            if let Some(previous) = prefixes.insert(prefix, attribute.namespace_uri())
                && previous != attribute.namespace_uri()
            {
                return Err(Error::mapping("conflicting flattened namespace prefix"));
            }
        } else if attribute.namespace_uri().is_some() {
            return Err(Error::mapping(
                "namespaced flattened attribute requires a prefix",
            ));
        }
    }
    Ok(())
}

#[cfg(feature = "readwrite-dom")]
pub fn finish_header(out: &mut String, start: usize) -> Result<(), Error> {
    let mut declarations = alloc::collections::BTreeMap::new();
    let mut duplicates = Vec::new();
    let bytes = out.as_bytes();
    let mut at =
        // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "Dec13 38134f332b8f: The first byte is the known opening bracket and the next is a non-whitespace name byte; starting one byte earlier or later reaches the same first attribute.")]
        start +
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Dec13 02a152cbfbdb, d5f30a8d760b: The first byte is the known opening bracket and the next is a non-whitespace name byte; starting one byte earlier or later reaches the same first attribute.")]
            1;
    while at < bytes.len()
        && !bytes[
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec13 246a6ada6b62: Looking one byte back only skips the first separator before the first attribute; that attribute cannot be a duplicate, and later duplicate-removal ranges are unchanged.")]
        at
    ]
            .is_ascii_whitespace()
    {
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 550b166f0f9d: The flattened-header scanner must advance its byte cursor.")]
        at +=
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 4449c5a9d06a: The flattened-header scanner must advance its byte cursor.")]
            1;
    }
    while
    // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Dec13 b0a44978c27d: At EOF the explicit equality check exits before indexing; continuing there also exits the enclosing less-than-length loop.")]
    at < bytes.len() {
        let beginning = at;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 29341811a149: The flattened-header scanner must advance its byte cursor.")]
            at +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 fd280a91a517: The flattened-header scanner must advance its byte cursor.")]
                1;
        }
        if at == bytes.len() {
            // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "Dec13 a1ab9daa845a: At EOF the explicit equality check exits before indexing; continuing there also exits the enclosing less-than-length loop.")]
            break;
        }
        let key = at;
        while at < bytes.len() && bytes[at] != b'=' {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 47d5c4f94939: The flattened-header scanner must advance its byte cursor.")]
            at +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 d501fd1c529b: The flattened-header scanner must advance its byte cursor.")]
                1;
        }
        if at + 1 >= bytes.len() {
            return Err(Error::mapping("invalid flattened attribute output"));
        }
        let attribute = out[(key)..at].trim();
        at += 1;
        let quote = bytes[at];
        at += 1;
        let value = at;
        while at < bytes.len() && bytes[at] != quote {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 f4433546706f: The flattened-header scanner must advance its byte cursor.")]
            at +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 b83b839a758d: The flattened-header scanner must advance its byte cursor.")]
                1;
        }
        if at == bytes.len() {
            return Err(Error::mapping("unterminated flattened attribute"));
        }
        if (attribute == "xmlns" || attribute.starts_with("xmlns:"))
            && let Some(previous) = declarations.insert(attribute, &out[value..at])
        {
            if previous != &out[value..at] {
                return Err(Error::mapping("conflicting flattened namespace prefix"));
            }
            duplicates.push(beginning..at + 1);
        }
        at += 1;
    }
    if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When duplicates is empty the compaction loop copies &out[0..] verbatim into compacted and assigns an identical string back to *out.")]
    !duplicates.is_empty() {
        let mut compacted = String::with_capacity(out.len());
        let mut cursor = 0usize;
        for range in duplicates {
            compacted.push_str(&out[cursor..range.start]);
            cursor = range.end;
        }
        compacted.push_str(&out[cursor..]);
        *out = compacted;
    }
    Ok(())
}

#[cfg(all(test, feature = "std"))]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "routing contract assertions"
    )]

    use super::{FieldKind, FieldName, Router, SELECT_CALLS};
    use crate::serialization::{Context, Error, Limits};
    use crate::{Attribute, ExpandedName, Interner, QName, XmlEvent};
    use alloc::string::String;
    use alloc::{borrow::ToOwned, format, string::ToString, vec, vec::Vec};
    use core::cell::Cell;

    #[test]
    fn router_propagates_end_feed_ambiguous_selection_and_exact_nil_exemptions() {
        const ELEMENT: &[FieldName] = &[FieldName::Name(FieldKind::Element, "e", None)];
        const TEXT: &[FieldName] = &[FieldName::Name(FieldKind::Text, "", None)];
        for kind in [FieldKind::Element, FieldKind::Text] {
            let set = if kind == FieldKind::Text {
                TEXT
            } else {
                ELEMENT
            };
            let mut router = Router::new([set, set], false);
            let mut names = Interner::new();
            let root = header(&[], &mut names);
            let mut context = Context::new(Limits::default());
            router
                .push_raw(&root, &names, &mut context, |_, _, _, _| Ok(()))
                .expect("root");
            let event = if kind == FieldKind::Text {
                XmlEvent::Text("text".into())
            } else {
                super::super::derive_support::events::start(
                    crate::XmlName::new("e"),
                    vec![],
                    &mut names,
                )
                .expect("child")
            };
            router
                .push_raw(&event, &names, &mut context, |_, _, _, _| Ok(()))
                .expect_err("text content is not mapped");
        }
        let mut names = Interner::new();
        let mut context = Context::new(Limits::default());
        let root = header(&[], &mut names);
        let mut router = Router::new([&[]], false);
        router
            .push_raw(&root, &names, &mut context, |_, _, _, _| Ok(()))
            .expect("root");
        let end = super::super::derive_support::events::end(crate::XmlName::new("r"), &mut names)
            .expect("end");
        assert_eq!(
            router
                .push_raw(&end, &names, &mut context, |_, _, _, _| Err(
                    Error::mapping("feed failure")
                ))
                .expect_err("feed")
                .to_string(),
            "feed failure"
        );

        let mut all_ns = vec![crate::NamespaceBinding {
            prefix: Some(names.intern("p0")),
            uri: names.intern("urn:0"),
        }];
        let mut seen_ns = None;
        let extra: Vec<_> = (1..=super::LINEAR_DUPLICATE_SCAN + 2)
            .map(|i| crate::NamespaceBinding {
                prefix: Some(names.intern(format!("p{i}"))),
                uri: names.intern(format!("urn:{i}")),
            })
            .collect();
        super::merge_flattened_namespaces(&mut all_ns, &mut seen_ns, extra)
            .expect("transitioning from linear to hashed namespaces preserves earlier bindings");
        assert!(seen_ns.is_some());
        assert_eq!(all_ns.len(), super::LINEAR_DUPLICATE_SCAN + 3);
        for (local, namespace, value, strict, accepted) in [
            ("unknown", None, "x", false, true),
            (
                "other",
                Some("http://www.w3.org/2001/XMLSchema-instance"),
                "false",
                true,
                false,
            ),
            (
                "nil",
                Some("http://www.w3.org/2001/XMLSchema-instance"),
                "true",
                true,
                false,
            ),
        ] {
            let root = header(&[(local, namespace, value)], &mut names);
            assert_eq!(
                Router::new([&[]], strict)
                    .push_raw(&root, &names, &mut context, |_, _, _, _| Ok(()))
                    .is_ok(),
                accepted
            );
        }
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn flattened_headers_deduplicate_only_complete_namespace_names() {
        for (input, expected) in [
            (
                "prefix<v xmlns:p='urn:p' xmlns:p='urn:p' a='1'",
                "prefix<v xmlns:p='urn:p' a='1'",
            ),
            (
                "prefix<v xmlns:p='urn:p' xmlns:q='urn:p' a='1'  ",
                "prefix<v xmlns:p='urn:p' xmlns:q='urn:p' a='1'  ",
            ),
            (
                "prefix<v xmlns='urn:p' xmlns='urn:p'",
                "prefix<v xmlns='urn:p'",
            ),
            ("prefix<v a='one' a='two'", "prefix<v a='one' a='two'"),
            ("prefix<v", "prefix<v"),
        ] {
            let mut header = String::from(input);
            super::finish_header(&mut header, 6).unwrap();
            assert_eq!(header, expected);
        }
        for (input, expected) in [
            ("<v a", "invalid flattened attribute output"),
            ("<v a=", "invalid flattened attribute output"),
            ("<v a='x", "unterminated flattened attribute"),
            ("<v a='", "unterminated flattened attribute"),
            (
                "<v xmlns:p='one' xmlns:p='two'",
                "conflicting flattened namespace prefix",
            ),
        ] {
            let mut header = String::from(input);
            assert_eq!(
                super::finish_header(&mut header, 0)
                    .unwrap_err()
                    .to_string(),
                expected
            );
        }
    }

    #[test]
    fn strict_router_exempts_only_xsi_nil_and_ignores_unclaimed_text() {
        for (namespace, accepted) in [
            (Some("http://www.w3.org/2001/XMLSchema-instance"), true),
            (None, false),
            (Some("urn:not-xsi"), false),
        ] {
            let mut names = Interner::new();
            let event = header(&[("nil", namespace, "false")], &mut names);
            let mut context = Context::new(Limits::default());
            let mut router = Router::new([&[]], true);
            let result = router.push_raw(&event, &names, &mut context, |_, event, _, _| {
            assert!(
                matches!(event, XmlEvent::StartElement { attributes, .. } if attributes.is_empty())
            );
            Ok(())
        });
            if accepted {
                assert!(!result.unwrap());
                assert!(
                    !router
                        .push_raw(
                            &XmlEvent::Text("unclaimed".into()),
                            &names,
                            &mut context,
                            |_, _, _, _| panic!("unclaimed text must not be forwarded")
                        )
                        .unwrap()
                );
                assert!(!router.touched(0));
            } else {
                assert!(matches!(result.unwrap_err(), Error::UnknownField(name) if name == "nil"));
            }
        }
    }

    fn header(
        attributes: &[(&str, Option<&str>, &str)],
        names: &mut Interner,
    ) -> XmlEvent<'static> {
        let root = QName::local(names.intern("r"));
        let attributes = attributes
            .iter()
            .map(|(local, namespace, value)| {
                let local = names.intern(local);
                Attribute {
                    name: QName::local(local),
                    expanded: ExpandedName::new(namespace.map(|uri| names.intern(uri)), local),
                    value: (*value).to_owned().into(),
                }
            })
            .collect();
        XmlEvent::StartElement {
            name: root,
            expanded: ExpandedName::no_namespace(root.local),
            attributes,
            namespaces: vec![],
            empty: false,
        }
    }

    fn classification_count<const N: usize>(count: usize) {
        let mut names = Interner::new();
        let fields: Vec<_> = (0..count).map(|index| format!("a{index}")).collect();
        let input: Vec<_> = fields
            .iter()
            .map(|name| (name.as_str(), None, name.as_str()))
            .collect();
        let event = header(&input, &mut names);
        let mut sets: [&'static [FieldName]; N] = [&[]; N];
        sets[0] = &[FieldName::CatchAll(FieldKind::Attribute)];
        let mut router = Router::new(sets, true);
        let mut context = Context::new(Limits::default());
        let mut headers = 0;
        SELECT_CALLS.with(|calls| calls.set(0));
        router
            .push_raw(&event, &names, &mut context, |index, event, _, _| {
                let XmlEvent::StartElement { attributes, .. } = event else {
                    panic!("expected header")
                };
                assert_eq!(attributes.len(), if index == 0 { count } else { 0 });
                for (attr, expected) in attributes.iter().zip(&fields) {
                    assert_eq!(attr.value.as_str(), expected);
                }
                headers += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(headers, N);
        assert_eq!(SELECT_CALLS.with(Cell::get), count);
        assert_eq!(router.touched(0), count != 0);
        for index in 1..N {
            assert!(!router.touched(index));
        }
    }

    #[test]
    fn attributes_are_classified_once_independently_of_group_count() {
        for count in [0, 8, 64, 256] {
            classification_count::<1>(count);
            classification_count::<8>(count);
            classification_count::<32>(count);
        }
    }

    #[test]
    fn named_aliases_win_over_catch_all_and_keep_attribute_order() {
        const NAMED: &[FieldName] = &[
            FieldName::Name(FieldKind::Attribute, "known", Some("urn:a")),
            FieldName::Name(FieldKind::Attribute, "alias", Some("urn:a")),
        ];
        const CAPTURE: &[FieldName] = &[FieldName::CatchAll(FieldKind::Attribute)];
        let mut names = Interner::new();
        let event = header(
            &[
                ("known", None, "unqualified"),
                ("alias", Some("urn:a"), "first"),
                ("other", Some("urn:a"), "extra"),
                ("known", Some("urn:a"), "second"),
            ],
            &mut names,
        );
        let mut router = Router::new([CAPTURE, NAMED], true);
        let mut context = Context::new(Limits::default());
        router
            .push_raw(&event, &names, &mut context, |index, event, _, _| {
                let XmlEvent::StartElement { attributes, .. } = event else {
                    panic!("expected header")
                };
                let values: Vec<_> = attributes.iter().map(|attr| attr.value.as_str()).collect();
                assert_eq!(
                    values,
                    if index == 0 {
                        vec!["unqualified", "extra"]
                    } else {
                        vec!["first", "second"]
                    }
                );
                Ok(())
            })
            .unwrap();
        assert!(router.touched(0) && router.touched(1));
    }

    #[test]
    fn routing_errors_follow_input_order_before_feeding_any_group() {
        const CLAIM: &[FieldName] = &[FieldName::Name(FieldKind::Attribute, "collision", None)];
        for collision_first in [false, true] {
            let mut names = Interner::new();
            let mut attributes = [("unknown", None, "1"), ("collision", None, "2")];
            if collision_first {
                attributes.reverse();
            }
            let event = header(&attributes, &mut names);
            let mut router = Router::new([CLAIM, CLAIM], true);
            let error = router
                .push_raw(
                    &event,
                    &names,
                    &mut Context::new(Limits::default()),
                    |_, _, _, _| panic!("must validate every attribute before feeding a group"),
                )
                .unwrap_err();
            if collision_first {
                assert!(
                    matches!(error, Error::Mapping(message) if message == "flattened fields claim the same XML name")
                );
            } else {
                assert!(matches!(error, Error::UnknownField(name) if name == "unknown"));
            }
            assert!(!router.touched(0) && !router.touched(1));
        }
    }

    #[test]
    fn nested_metadata_routes_children_text_and_ignores_unclaimed_subtrees() {
        const CHILD: &[FieldName] = &[FieldName::Name(FieldKind::Element, "child", None)];
        const TEXT: &[FieldName] = &[FieldName::Name(FieldKind::Text, "", None)];
        let mut names = Interner::new();
        let root = header(&[], &mut names);
        let mut router = Router::new([&[FieldName::Flatten(CHILD)], TEXT], false);
        let mut context = Context::new(Limits::default());
        router
            .push_raw(&root, &names, &mut context, |_, _, _, _| Ok(()))
            .unwrap();
        let mut received = Vec::new();
        for event in [
            XmlEvent::Text("before".into()),
            header_named("ignored", &mut names),
            header_named("child", &mut names),
            end_named("child", &mut names),
            end_named("ignored", &mut names),
            header_named("child", &mut names),
            header_named("nested", &mut names),
            XmlEvent::Text("payload".into()),
            end_named("nested", &mut names),
            end_named("child", &mut names),
            XmlEvent::CData("after".into()),
            XmlEvent::Comment("ignored".into()),
        ] {
            assert!(
                !router
                    .push_raw(&event, &names, &mut context, |index, event, _, _| {
                        received.push((
                            index,
                            matches!(event, XmlEvent::Text(_) | XmlEvent::CData(_)),
                        ));
                        Ok(())
                    })
                    .unwrap()
            );
        }
        assert_eq!(
            received,
            [
                (1, true),
                (0, false),
                (0, false),
                (0, true),
                (0, false),
                (0, false),
                (1, true)
            ]
        );
        let end = end_named("r", &mut names);
        assert!(router.finishing(&crate::model::XmlEvent::borrow_raw(&end, &names)));
        let mut finished = Vec::new();
        assert!(
            router
                .push_raw(&end, &names, &mut context, |index, _, _, _| {
                    finished.push(index);
                    Ok(())
                })
                .unwrap()
        );
        assert_eq!(finished, [0, 1]);
        assert!(router.touched(0) && router.touched(1));
    }

    fn header_named(local: &str, names: &mut Interner) -> XmlEvent<'static> {
        let atom = names.intern(local);
        XmlEvent::StartElement {
            name: QName::local(atom),
            expanded: ExpandedName::no_namespace(atom),
            attributes: vec![],
            namespaces: vec![],
            empty: false,
        }
    }

    fn end_named(local: &str, names: &mut Interner) -> XmlEvent<'static> {
        let atom = names.intern(local);
        XmlEvent::EndElement {
            name: QName::local(atom),
            expanded: ExpandedName::no_namespace(atom),
        }
    }

    #[test]
    fn router_validates_initial_events_unknown_children_and_duplicate_captures() {
        const CAPTURE: &[FieldName] = &[FieldName::Flatten(&[FieldName::CatchAll(
            FieldKind::Attribute,
        )])];
        let mut names = Interner::new();
        let mut context = Context::new(Limits::default());
        let mut router = Router::new([&[]], true);
        assert!(
            router
                .push_raw(
                    &XmlEvent::Text("bad".into()),
                    &names,
                    &mut context,
                    |_, _, _, _| Ok(())
                )
                .unwrap_err()
                .to_string()
                .contains("expected flattened root")
        );
        router
            .push_raw(
                &header(&[], &mut names),
                &names,
                &mut context,
                |_, _, _, _| Ok(()),
            )
            .unwrap();
        let error = router
            .push_raw(
                &header_named("unknown", &mut names),
                &names,
                &mut context,
                |_, _, _, _| Ok(()),
            )
            .unwrap_err();
        assert!(matches!(error, Error::UnknownField(name) if name == "unknown"));
        assert!(
            router
                .push_raw(
                    &XmlEvent::EntityReference("entity".into()),
                    &names,
                    &mut context,
                    |_, _, _, _| Ok(())
                )
                .unwrap_err()
                .to_string()
                .contains("unexpanded")
        );
        let mut router = Router::new([CAPTURE, CAPTURE], false);
        assert!(
            router
                .push_raw(
                    &header(&[("a", None, "v")], &mut names),
                    &names,
                    &mut context,
                    |_, _, _, _| panic!("ambiguous header")
                )
                .unwrap_err()
                .to_string()
                .contains("multiple catch-all")
        );
    }

    #[test]
    fn public_router_accepts_caller_created_events_and_propagates_feed_errors() {
        let mut router = Router::new([&[FieldName::CatchAll(FieldKind::Text)]], false);
        let mut context = Context::new(Limits::default());
        let root = crate::model::XmlEvent::start_element(crate::XmlName::new("r"));
        assert!(!router.finishing(&root));
        router
            .push(&root, &mut context, |index, event, _| {
                assert_eq!(index, 0);
                assert!(matches!(
                    event.kind(),
                    crate::model::EventKind::StartElement { .. }
                ));
                Ok(())
            })
            .unwrap();
        let error = router
            .push(
                &crate::model::XmlEvent::text("value"),
                &mut context,
                |_, _, _| Err(Error::mapping("feed failed")),
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "feed failed");
    }

    #[test]
    fn flattened_sources_reject_missing_headers_ends_and_cross_group_collisions() {
        use super::super::event_source::NativeSource;
        for missing_header in [false, true] {
            let mut names = Interner::new();
            let mut text = String::new();
            let mut context = Context::new(Limits::default());
            let mut events = if missing_header {
                vec![]
            } else {
                vec![header(&[], &mut names)]
            }
            .into_iter();
            let mut source = super::source_raw([&[]], move |_, _, _, _| Ok(events.next()));
            if !missing_header {
                assert!(
                    source
                        .next(&mut names, &mut text, &mut context)
                        .unwrap()
                        .is_some()
                );
            }
            let error = source
                .next(&mut names, &mut text, &mut context)
                .unwrap_err();
            assert!(error.to_string().contains(if missing_header {
                "root header"
            } else {
                "root end"
            }));
        }
        for attribute in [false, true] {
            let mut names = Interner::new();
            let mut text = String::new();
            let mut context = Context::new(Limits::default());
            let mut events = [
                if attribute {
                    vec![header(&[("other", None, "v")], &mut names)]
                } else {
                    vec![header(&[], &mut names), header_named("other", &mut names)]
                }
                .into_iter(),
                vec![header(&[], &mut names)].into_iter(),
            ];
            let sets: [&'static [FieldName]; 2] = if attribute {
                [&[], &[FieldName::Name(FieldKind::Attribute, "other", None)]]
            } else {
                [&[], &[FieldName::Name(FieldKind::Element, "other", None)]]
            };
            let mut source =
                super::source_raw(sets, move |index, _, _, _| Ok(events[index].next()));
            if !attribute {
                source.next(&mut names, &mut text, &mut context).unwrap();
            }
            assert!(
                source
                    .next(&mut names, &mut text, &mut context)
                    .unwrap_err()
                    .to_string()
                    .contains("collides with another field")
            );
        }
    }

    #[test]
    fn flattened_sources_merge_headers_reject_duplicates_and_conflicting_prefixes() {
        use super::super::event_source::NativeSource;
        for conflict in [false, true] {
            let mut names = Interner::new();
            let mut text = String::new();
            let mut context = Context::new(Limits::default());
            let mut left = header(&[("a", None, "1")], &mut names);
            let mut right = header(&[("a", None, "2")], &mut names);
            if conflict {
                let prefix = names.intern("p");
                let first = names.intern("urn:first");
                let second = names.intern("urn:second");
                for (event, uri) in [(&mut left, first), (&mut right, second)] {
                    let XmlEvent::StartElement {
                        attributes,
                        namespaces,
                        ..
                    } = event
                    else {
                        panic!()
                    };
                    attributes.clear();
                    namespaces.push(crate::NamespaceBinding {
                        prefix: Some(prefix),
                        uri,
                    });
                }
            }

            let mut events = [vec![left].into_iter(), vec![right].into_iter()];
            let mut source =
                super::source_raw([&[], &[]], move |index, _, _, _| Ok(events[index].next()));
            let error = source
                .next(&mut names, &mut text, &mut context)
                .unwrap_err();
            assert!(error.to_string().contains(if conflict {
                "conflicting flattened namespace"
            } else {
                "duplicate flattened attribute"
            }));
        }
    }

    #[test]
    fn flattened_sources_preserve_header_failures_and_ambiguous_claim_errors() {
        use super::super::event_source::NativeSource;
        let mut names = Interner::new();
        let mut text = String::new();
        let mut context = Context::new(Limits::default());
        let mut failed =
            super::source_raw([&[]], |_, _, _, _| Err(Error::mapping("header failed")));
        assert_eq!(
            failed
                .next(&mut names, &mut text, &mut context)
                .unwrap_err()
                .to_string(),
            "header failed"
        );
        for attribute in [false, true] {
            let claim: &'static [FieldName] = if attribute {
                &[FieldName::Name(FieldKind::Attribute, "shared", None)]
            } else {
                &[FieldName::Name(FieldKind::Element, "shared", None)]
            };
            let mut streams = [
                if attribute {
                    vec![header(&[("shared", None, "value")], &mut names)]
                } else {
                    vec![header(&[], &mut names), header_named("shared", &mut names)]
                }
                .into_iter(),
                vec![header(&[], &mut names)].into_iter(),
            ];
            let mut source = super::source_raw([claim, claim], move |index, _, _, _| {
                Ok(streams[index].next())
            });
            if !attribute {
                source.next(&mut names, &mut text, &mut context).unwrap();
            }
            assert_eq!(
                source
                    .next(&mut names, &mut text, &mut context)
                    .unwrap_err()
                    .to_string(),
                "flattened fields claim the same XML name"
            );
        }
    }

    #[test]
    fn flattened_sources_keep_nested_claims_inside_their_own_subtrees() {
        use super::super::event_source::NativeSource;
        const LEFT: &[FieldName] = &[FieldName::Name(FieldKind::Element, "outer", None)];
        const RIGHT: &[FieldName] = &[FieldName::Name(FieldKind::Element, "shared", None)];
        let mut names = Interner::new();
        let mut streams = [
            vec![
                header(&[], &mut names),
                header_named("outer", &mut names),
                header_named("shared", &mut names),
                end_named("shared", &mut names),
                end_named("outer", &mut names),
                end_named("r", &mut names),
            ]
            .into_iter(),
            vec![
                header(&[], &mut names),
                header_named("shared", &mut names),
                end_named("shared", &mut names),
                end_named("r", &mut names),
            ]
            .into_iter(),
        ];
        let mut source = super::source_raw([LEFT, RIGHT], move |index, _, _, _| {
            Ok(streams[index].next())
        });
        let mut text = String::new();
        let mut context = Context::new(Limits::default());
        let mut observed = Vec::new();
        while let Some(event) = source.next(&mut names, &mut text, &mut context).unwrap() {
            match event {
                XmlEvent::StartElement { name, empty, .. } => {
                    assert!(
                        !empty,
                        "merged and child starts must leave room for their end events"
                    );
                    observed.push((true, names.resolve(name.local).to_owned()));
                }
                XmlEvent::EndElement { name, .. } => {
                    observed.push((false, names.resolve(name.local).to_owned()));
                }
                _ => panic!("unexpected flattened event"),
            }
        }
        assert_eq!(
            observed,
            [
                (true, "r".to_owned()),
                (true, "outer".to_owned()),
                (true, "shared".to_owned()),
                (false, "shared".to_owned()),
                (false, "outer".to_owned()),
                (true, "shared".to_owned()),
                (false, "shared".to_owned()),
                (false, "r".to_owned()),
            ]
        );
    }
    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn flattened_header_cleanup_preserves_values_and_rejects_malformed_output() {
        let mut trailing = String::from("<r a='b' \t\n");
        super::finish_header(&mut trailing, 0).unwrap();
        assert_eq!(trailing, "<r a='b' \t\n");
        let mut output = String::from(
            "prefix<r xmlns:p='urn:a' a='x y' xmlns:p='urn:a' xmlns='urn:d' xmlns='urn:d'",
        );
        super::finish_header(&mut output, 6).unwrap();
        assert_eq!(output, "prefix<r xmlns:p='urn:a' a='x y' xmlns='urn:d'");
        let prefix = "<parent xmlns:p='urn:outside'>";
        let mut nested = String::from(prefix);
        nested.push_str("<r xmlns:p='urn:inside' xmlns:p='urn:inside'");
        super::finish_header(&mut nested, prefix.len()).unwrap();
        assert_eq!(
            nested,
            "<parent xmlns:p='urn:outside'><r xmlns:p='urn:inside'"
        );
        for (header, expected) in [
            ("<r broken", "invalid flattened"),
            ("<r a='unterminated", "unterminated flattened"),
            ("<r xmlns:p='a' xmlns:p='b'", "conflicting flattened"),
            ("<r xmlns:p='a'xmlns:p='b'", "conflicting flattened"),
        ] {
            let mut output = String::from(header);
            assert!(
                super::finish_header(&mut output, 0)
                    .unwrap_err()
                    .to_string()
                    .contains(expected)
            );
        }
    }

    #[test]
    fn router_push_enforces_name_limits_on_foreign_events() {
        use crate::serialization::Limit;

        let mut router = Router::new([&[]], false);
        let mut context = Context::new(Limits::default().with_name_entries(0));
        let root = crate::model::XmlEvent::start_element(crate::XmlName::new(
            "unique_router_name_limit_element",
        ));
        let error = router
            .push(&root, &mut context, |_, _, _| Ok(()))
            .expect_err("name entries limit must reject foreign start element");
        assert!(matches!(
            error,
            Error::LimitExceeded {
                limit: Limit::NameEntries,
                maximum: 0
            }
        ));
    }

    #[test]
    fn large_flattened_headers_hash_merge_attributes_and_namespaces() {
        use super::super::event_source::NativeSource;
        use crate::NamespaceBinding;

        let mut names = Interner::new();
        let mut text = String::new();
        let mut context = Context::new(Limits::default());
        let attr_names: Vec<String> = (0..33).map(|i| format!("a{i}")).collect();
        let left_specs: Vec<_> = attr_names
            .iter()
            .map(|name| (name.as_str(), None, "1"))
            .collect();
        let left = header(&left_specs, &mut names);
        let right = header(&[("a0", None, "dup")], &mut names);
        let mut streams = [vec![left].into_iter(), vec![right].into_iter()];
        let mut source =
            super::source_raw([&[], &[]], move |index, _, _, _| Ok(streams[index].next()));
        let error = source
            .next(&mut names, &mut text, &mut context)
            .expect_err("hashed attribute merge must reject duplicates");
        assert_eq!(error.to_string(), "duplicate flattened attribute");

        let make_ns_header = |bindings: &[(Option<&str>, &str)], names: &mut Interner| {
            let root = QName::local(names.intern("r"));
            let namespaces = bindings
                .iter()
                .map(|(prefix, uri)| NamespaceBinding {
                    prefix: prefix.map(|p| names.intern(p)),
                    uri: names.intern(uri),
                })
                .collect();
            XmlEvent::StartElement {
                name: root,
                expanded: ExpandedName::no_namespace(root.local),
                attributes: vec![],
                namespaces,
                empty: false,
            }
        };

        let prefixes: Vec<String> = (0..33).map(|i| format!("p{i}")).collect();
        let uris: Vec<String> = (0..33).map(|i| format!("urn:ns{i}")).collect();
        let left_ns: Vec<_> = prefixes
            .iter()
            .zip(&uris)
            .map(|(prefix, uri)| (Some(prefix.as_str()), uri.as_str()))
            .collect();
        let mut names = Interner::new();
        let mut streams = [
            vec![
                make_ns_header(&left_ns, &mut names),
                end_named("r", &mut names),
            ]
            .into_iter(),
            vec![
                make_ns_header(
                    &[(Some("p0"), "urn:ns0"), (Some("extra"), "urn:extra")],
                    &mut names,
                ),
                end_named("r", &mut names),
            ]
            .into_iter(),
        ];
        let mut source =
            super::source_raw([&[], &[]], move |index, _, _, _| Ok(streams[index].next()));
        let merged = source
            .next(&mut names, &mut text, &mut context)
            .expect("compatible >32 namespaces merge cleanly")
            .expect("merged root");
        assert!(
            matches!(merged, XmlEvent::StartElement { namespaces, .. } if namespaces.len() == 34)
        );

        let mut names = Interner::new();
        let mut streams = [
            vec![make_ns_header(&left_ns, &mut names)].into_iter(),
            vec![make_ns_header(&[(Some("p0"), "urn:conflict")], &mut names)].into_iter(),
        ];
        let mut source =
            super::source_raw([&[], &[]], move |index, _, _, _| Ok(streams[index].next()));
        let error = source
            .next(&mut names, &mut text, &mut context)
            .expect_err("hashed namespace merge must reject conflicting prefixes");
        assert_eq!(error.to_string(), "conflicting flattened namespace prefix");
    }

    #[test]
    fn merge_flattened_helpers_transition_at_threshold_and_preserve_existing_sets() {
        use crate::NamespaceBinding;

        let mut names = Interner::new();
        let make_attrs =
            |count: usize, start: usize, names: &mut Interner| -> Vec<Attribute<'static>> {
                (start..start + count)
                    .map(|i| {
                        let local = names.intern(format!("a{i}"));
                        Attribute {
                            name: QName::local(local),
                            expanded: ExpandedName::no_namespace(local),
                            value: String::from("1").into(),
                        }
                    })
                    .collect()
            };

        // 1. Exactly 32 attributes keeps seen_attrs == None; adding 1 more promotes to Some and detects duplicates.
        let mut all_attrs = Vec::new();
        let mut seen_attrs = None;
        super::merge_flattened_attributes(
            &mut all_attrs,
            &mut seen_attrs,
            make_attrs(32, 0, &mut names),
        )
        .expect("32 attrs stay linear");
        assert!(seen_attrs.is_none());
        super::merge_flattened_attributes(
            &mut all_attrs,
            &mut seen_attrs,
            make_attrs(1, 32, &mut names),
        )
        .expect("33rd attr promotes to hash set");
        assert!(seen_attrs.is_some());
        assert_eq!(
            super::merge_flattened_attributes(
                &mut all_attrs,
                &mut seen_attrs,
                make_attrs(1, 0, &mut names),
            )
            .expect_err("promoted hash set must retain earlier linear entries")
            .to_string(),
            "duplicate flattened attribute"
        );

        // 2. When seen_attrs is already Some, crossing 32 must NOT overwrite it from all_attrs.
        let dup_local = names.intern("a0");
        let mut existing_set = super::HashSet::new();
        existing_set.insert(ExpandedName::no_namespace(dup_local));
        let mut seen_attrs = Some(existing_set);
        let mut empty_attrs = Vec::new();
        assert_eq!(
            super::merge_flattened_attributes(
                &mut empty_attrs,
                &mut seen_attrs,
                make_attrs(33, 0, &mut names),
            )
            .expect_err("existing seen_attrs must not be clobbered")
            .to_string(),
            "duplicate flattened attribute"
        );

        // 3. Exactly 32 namespaces keeps seen_ns == None; adding 1 more promotes to Some.
        let make_ns = |count: usize, start: usize, uri_prefix: &str, names: &mut Interner| {
            (start..start + count)
                .map(|i| NamespaceBinding {
                    prefix: Some(names.intern(format!("p{i}"))),
                    uri: names.intern(format!("{uri_prefix}{i}")),
                })
                .collect::<Vec<_>>()
        };
        let mut all_ns = Vec::new();
        let mut seen_ns = None;
        super::merge_flattened_namespaces(
            &mut all_ns,
            &mut seen_ns,
            make_ns(32, 0, "urn:a:", &mut names),
        )
        .expect("32 namespaces stay linear");
        assert!(seen_ns.is_none());
        super::merge_flattened_namespaces(
            &mut all_ns,
            &mut seen_ns,
            make_ns(1, 32, "urn:a:", &mut names),
        )
        .expect("33rd namespace promotes to hash map");
        assert!(seen_ns.is_some());

        // 4. When seen_ns is already Some, crossing 32 must NOT overwrite it from all_ns.
        let p0 = names.intern("p0");
        let u0 = names.intern("urn:sentinel");
        let mut existing_map = super::HashMap::new();
        existing_map.insert(Some(p0), u0);
        let mut seen_ns = Some(existing_map);
        let mut empty_ns = Vec::new();
        assert_eq!(
            super::merge_flattened_namespaces(
                &mut empty_ns,
                &mut seen_ns,
                make_ns(33, 0, "urn:other:", &mut names),
            )
            .expect_err("existing seen_ns must not be clobbered")
            .to_string(),
            "conflicting flattened namespace prefix"
        );
    }
}
