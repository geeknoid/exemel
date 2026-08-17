use alloc::{boxed::Box, string::String, vec::Vec};
use core::mem;

#[cfg(exemel_seeded_hash)]
use ahash::{AHashMap as HashMap, AHashSet as HashSet};
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::{BTreeMap as HashMap, BTreeSet as HashSet};

use super::derive_support::events;
use super::{Context, ElementState, Error, EventSource, FromXmlEvents, Limit, ToXmlEvents};
use crate::{
    Attribute, ExpandedName, Interner, NamespaceBinding, QName, XmlEvent, XmlName, XmlText,
};
use alloc::format;
use core::hash;

/// A copy of one element and its content, which you can keep or read with more than one mapping.
///
/// Read it like any other value, for example with [`FromXmlEvents::from_xml_str`].
/// Then call [`Self::decode_with_context`] to map the copy to one or more Rust types.
/// Output writes the stored events back.
/// Ordinary mappings do not create this buffer.
///
/// The buffer owns only the names that its events use.
/// The [`Limits::buffered_bytes`](super::Limits::buffered_bytes) limit counts the event and attribute storage, and the text and name bytes, before the buffer copies them.
/// A name that occurs more than one time counts each time.
/// The count is not a measurement of the memory that the allocator uses.
///
/// Input rejects malformed names and characters that XML forbids.
/// It also rejects comments, instructions, and CDATA that cannot pass through XML 1.0 without change.
/// Examples are text with a carriage return and instruction data that starts with whitespace.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{BufferedElement, Context, FromXmlEvents, Limits};
///
/// let captured = BufferedElement::from_xml_str("<value>42</value>")?;
/// assert_eq!(captured.name().local, "value");
///
/// let context = Context::new(Limits::default());
/// assert!(captured.decode_with_context::<bool>(&context).is_err());
/// assert_eq!(captured.decode_with_context::<u32>(&context)?, 42);
/// assert_eq!(captured.decode_with_context::<String>(&context)?, "42");
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Debug)]
pub struct BufferedElement {
    events: Vec<XmlEvent<'static>>,
    names: Box<Interner>,
    bytes: usize,
}

impl PartialEq for BufferedElement {
    fn eq(&self, other: &Self) -> bool {
        self.events().eq(other.events())
    }
}
impl Eq for BufferedElement {}
impl hash::Hash for BufferedElement {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.events.len().hash(state);
        for event in self.events() {
            event.hash(state);
        }
    }
}

impl BufferedElement {
    fn empty(context: &Context) -> Result<Self, Error> {
        let bytes = mem::size_of::<Interner>();
        context.limits().check(Limit::BufferedBytes, bytes)?;
        Ok(Self {
            events: Vec::new(),
            names: Box::new(Interner::new()),
            bytes,
        })
    }

    /// Returns the name of the captured element.
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "every completed buffer starts with the start tag of its captured element"
    )]
    pub fn name(&self) -> XmlName<'_> {
        let (name, expanded, _) =
            events::start_tag(&self.events[0]).expect("a completed buffer starts with an element");
        xml_name(name, expanded, &self.names)
    }
    /// Returns the captured events, with their resolved names.
    pub fn events(&self) -> impl ExactSizeIterator<Item = crate::model::XmlEvent<'_, 'static>> {
        self.events
            .iter()
            .map(|event| crate::model::XmlEvent::borrow_raw(event, &self.names))
    }
    pub(super) fn raw_events(&self) -> &[XmlEvent<'static>] {
        &self.events
    }
    /// The private captured name table.
    #[must_use]
    pub(crate) const fn interner(&self) -> &Interner {
        &self.names
    }
    /// Returns the number of bytes that count against the buffer limit.
    ///
    /// This is not the memory that the allocator uses.
    #[must_use]
    pub const fn buffered_bytes(&self) -> usize {
        self.bytes
    }

    /// Maps the captured element to `T`, sharing the cumulative work budgets of `context`.
    ///
    /// Each call starts with new mapping state. Failed attempts still consume work budget.
    /// The call uses the limits and the current depth of `context`.
    /// It does not accept seeds that update an existing value.
    ///
    /// # Errors
    ///
    /// Returns the mapping error of `T`, including a limit error.
    pub fn decode_with_context<T: FromXmlEvents>(&self, context: &Context) -> Result<T, Error> {
        context.limits().check(Limit::BufferedBytes, self.bytes)?;
        let mut replay = context.replay_context();
        let mut state = T::element_state();
        let mut value = None;
        for (index, event) in self.events.iter().enumerate() {
            replay.replay_event()?;
            replay.observe(event)?;
            value = state.push(event, &self.names, &mut replay)?;
            if value.is_some() && index + 1 != self.events.len() {
                return Err(Error::mapping("mapping completed at an invalid depth"));
            }
        }
        value.ok_or_else(|| Error::mapping("incomplete buffered mapping"))
    }

    fn push(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        context: &Context,
    ) -> Result<(), Error> {
        context.replay_event()?;
        validate_misc(event)?;
        let cost = event_cost(event, names)?;
        let bytes = self
            .bytes
            .checked_add(cost)
            .ok_or_else(|| Error::LimitExceeded {
                limit: Limit::BufferedBytes,
                maximum: context.limits().buffered_bytes(),
            })?;
        context.limits().check(Limit::BufferedBytes, bytes)?;
        validate_captured_data(event, names)?;
        let event = copy_event(event, names, &mut self.names)?;
        self.events.push(event);
        self.bytes = bytes;
        Ok(())
    }
}

/// Up to this many entries, a quadratic scan finds duplicates without allocating a set.
const LINEAR_DUPLICATE_SCAN: usize = 32;

/// Whether every character of `value` is a legal XML 1.0 character.
///
/// The word scanner passes the legal ASCII prefix; only the rest is decoded and range-checked.
fn is_xml_10_text(value: &str) -> bool {
    let ascii = crate::chars::version_agnostic_legal_ascii_run(value.as_bytes());
    value[ascii..].chars().all(crate::chars::is_xml_char_10)
}

fn validate_captured_data(event: &XmlEvent<'_>, names: &Interner) -> Result<(), Error> {
    let text = |value: &str| {
        if is_xml_10_text(value) {
            Ok(())
        } else {
            Err(Error::mapping(
                "content contains an XML-forbidden character",
            ))
        }
    };
    match event {
        XmlEvent::StartElement {
            name,
            expanded,
            attributes,
            namespaces,
            ..
        } => {
            if name.local != expanded.local {
                return Err(Error::mapping("inconsistent captured element name"));
            }
            super::derive_support::events::validate_name(xml_name(*name, *expanded, names))?;
            let mut seen_attributes = HashSet::new();
            for (index, attr) in attributes.iter().enumerate() {
                let key = (attr.expanded.namespace, attr.expanded.local);
                let duplicate = if
                // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Both branches detect the same expanded-name duplicates; this only changes scan versus set selection, not explicit buffer charges.")]
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The set detects exactly the same expanded-name duplicates as the linear scan, with unchanged explicit buffer charges.")]
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The linear scan detects exactly the same expanded-name duplicates as the set, with unchanged explicit buffer charges.")]
                // #[gamma::skip(relational.le_to_ge, tag = "equivalent", reason = "Moving the scan/set crossover changes only the duplicate-detection algorithm, not accepted attributes or explicit buffer charges.")]
                // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Either duplicate-detection algorithm is correct at the crossover, with identical explicit buffer charges.")]
                attributes.len() <= LINEAR_DUPLICATE_SCAN {
                    attributes[..index]
                        .iter()
                        .any(|earlier| (earlier.expanded.namespace, earlier.expanded.local) == key)
                } else {
                    !seen_attributes.insert(key)
                };
                if duplicate {
                    return Err(Error::mapping("duplicate captured attribute"));
                }
                if attr.name.local != attr.expanded.local {
                    return Err(Error::mapping("inconsistent captured attribute name"));
                }
                if attr.name.prefix.is_none() && names.resolve(attr.name.local) == "xmlns" {
                    return Err(Error::mapping(
                        "namespace declarations cannot be captured as ordinary attributes",
                    ));
                }
                super::derive_support::events::validate_name(xml_name(
                    attr.name,
                    attr.expanded,
                    names,
                ))?;
                text(attr.value.as_str())?;
            }
            let mut seen_namespaces = HashSet::new();
            for (index, namespace) in namespaces.iter().enumerate() {
                let duplicate = if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The set and linear scan detect the same duplicate namespace prefixes without changing explicit buffer charges.")]
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The linear scan and set detect the same duplicate namespace prefixes without changing explicit buffer charges.")]
                // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Both branches detect identical namespace-prefix duplicates; only the algorithm crossover changes.")]
                // #[gamma::skip(relational.le_to_ge, tag = "equivalent", reason = "Both namespace-prefix duplicate algorithms are correct for every length; the crossover only affects work.")]
                // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Both namespace-prefix duplicate algorithms agree at the crossover boundary.")]
                namespaces.len() <= LINEAR_DUPLICATE_SCAN {
                    namespaces[..index]
                        .iter()
                        .any(|earlier| earlier.prefix == namespace.prefix)
                } else {
                    !seen_namespaces.insert(namespace.prefix)
                };
                if duplicate {
                    return Err(Error::mapping("duplicate captured namespace binding"));
                }
                let uri = names.resolve(namespace.uri);
                text(uri)?;
                super::derive_support::events::validate_name(XmlName {
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Both underscore and xyzzy are valid unreserved NCNames; this placeholder only validates the namespace binding.")]
                    local: "_",
                    namespace: (!uri.is_empty()).then_some(uri),
                    prefix: namespace.prefix.map(|prefix| names.resolve(prefix)),
                })?;
            }
        }
        XmlEvent::Text(value) => text(value.as_str())?,
        _ => {}
    }
    Ok(())
}

pub(super) fn validate_misc(event: &XmlEvent<'_>) -> Result<(), Error> {
    let value = match event {
        XmlEvent::CData(value) => {
            if value.as_str().contains("]]>") {
                return Err(Error::mapping("CDATA contains its closing delimiter"));
            }
            value.as_str()
        }
        XmlEvent::Comment(value) => {
            if value.as_str().contains("--") || value.as_str().ends_with('-') {
                return Err(Error::mapping("invalid XML comment"));
            }
            value.as_str()
        }
        XmlEvent::ProcessingInstruction { target, data } => {
            if !crate::chars::is_ncname(target.as_str())
                || target.as_str().eq_ignore_ascii_case("xml")
                || data.as_str().contains("?>")
            {
                return Err(Error::mapping("invalid processing instruction"));
            }
            if data.as_str().starts_with(
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The character-array pattern tests membership in this whitespace set, so its order is immaterial.")]
                [' ', '\t', '\r', '\n'],
            ) {
                return Err(Error::mapping(
                    "leading processing-instruction whitespace cannot be preserved in XML",
                ));
            }
            data.as_str()
        }
        _ => return Ok(()),
    };
    if !is_xml_10_text(value) {
        return Err(Error::mapping(
            "content contains an XML-forbidden character",
        ));
    }
    if value.contains('\r') {
        return Err(Error::mapping(
            "carriage returns in miscellaneous content cannot be preserved in XML",
        ));
    }
    Ok(())
}

pub(super) fn xml_name(name: QName, expanded: ExpandedName, names: &Interner) -> XmlName<'_> {
    XmlName {
        local: names.resolve(expanded.local),
        namespace: expanded.namespace.map(|atom| names.resolve(atom)),
        prefix: name.prefix.map(|atom| names.resolve(atom)),
    }
}

fn name_cost(name: QName, expanded: ExpandedName, names: &Interner) -> usize {
    names
        .resolve(expanded.local)
        .len()
        .saturating_add(name.prefix.map_or(0, |atom| names.resolve(atom).len()))
        .saturating_add(
            expanded
                .namespace
                .map_or(0, |atom| names.resolve(atom).len()),
        )
}

fn event_cost(event: &XmlEvent<'_>, names: &Interner) -> Result<usize, Error> {
    let mut bytes = mem::size_of::<XmlEvent<'static>>();
    match event {
        XmlEvent::StartElement {
            name,
            expanded,
            attributes,
            namespaces,
            ..
        } => {
            bytes = bytes.saturating_add(name_cost(*name, *expanded, names));
            for attr in attributes {
                bytes = bytes
                    .saturating_add(mem::size_of::<Attribute<'static>>())
                    .saturating_add(name_cost(attr.name, attr.expanded, names))
                    .saturating_add(attr.value.as_str().len());
            }
            for ns in namespaces {
                bytes = bytes
                    .saturating_add(mem::size_of::<NamespaceBinding>())
                    .saturating_add(names.resolve(ns.uri).len())
                    .saturating_add(ns.prefix.map_or(0, |atom| names.resolve(atom).len()));
            }
        }
        XmlEvent::EndElement { name, expanded } => {
            bytes = bytes.saturating_add(name_cost(*name, *expanded, names));
        }
        XmlEvent::Text(text) | XmlEvent::CData(text) | XmlEvent::Comment(text) => {
            bytes = bytes.saturating_add(text.as_str().len());
        }
        XmlEvent::ProcessingInstruction { target, data } => {
            bytes = bytes
                .saturating_add(target.as_str().len())
                .saturating_add(data.as_str().len());
        }
        _ => return Err(Error::mapping("buffer requires expanded element content")),
    }
    Ok(bytes)
}

#[cfg(test)]
mod campaign_accounting {
    use super::*;
    use crate::serialization::Limits;
    use alloc::vec;

    #[test]
    fn campaign_event_cost_includes_attribute_storage_expanded_names_and_misc_text() {
        let mut names = Interner::new();
        let start = events::start(
            XmlName::new("root"),
            vec![(
                XmlName {
                    local: "id",
                    namespace: Some("urn:a"),
                    prefix: Some("p"),
                },
                String::from("xyz"),
            )],
            &mut names,
        )
        .expect("namespaced attribute");
        let XmlEvent::StartElement { namespaces, .. } = &start else {
            unreachable!()
        };
        assert_eq!(namespaces.len(), 2);
        let expected = mem::size_of::<XmlEvent<'static>>()
            + 4
            + mem::size_of::<Attribute<'static>>()
            + 2
            + 5
            + 1
            + 3
            + 2 * mem::size_of::<NamespaceBinding>()
            + 5
            + 1;
        assert_eq!(event_cost(&start, &names).expect("start cost"), expected);
        assert_eq!(
            name_cost(
                QName::local(names.intern("abc")),
                ExpandedName::no_namespace(names.intern("abc")),
                &names
            ),
            3
        );
        let base = mem::size_of::<XmlEvent<'static>>();
        for event in [
            XmlEvent::Text("é".into()),
            XmlEvent::CData("é".into()),
            XmlEvent::Comment("é".into()),
            XmlEvent::ProcessingInstruction {
                target: "t".into(),
                data: "d".into(),
            },
        ] {
            assert_eq!(event_cost(&event, &names).expect("misc cost"), base + 2);
        }
    }

    #[test]
    fn campaign_replay_checks_the_buffers_existing_bytes_against_the_new_limit() {
        let value = BufferedElement::from_xml_str("<v>text</v>").expect("buffer");
        let exact = Context::new(Limits::default().with_buffered_bytes(value.buffered_bytes()));
        assert_eq!(
            value
                .decode_with_context::<String>(&exact)
                .expect("exact budget"),
            "text"
        );
        let smaller =
            Context::new(Limits::default().with_buffered_bytes(value.buffered_bytes() - 1));
        assert!(matches!(
            value.decode_with_context::<String>(&smaller),
            Err(Error::LimitExceeded {
                limit: Limit::BufferedBytes,
                ..
            })
        ));
    }

    #[test]
    fn campaign_copy_event_propagates_capacity_errors_at_each_name_component() {
        let mut from = Interner::new();
        let root = from.intern("root");
        let attr = from.intern("attribute");
        let prefix = from.intern("p");
        let uri = from.intern("urn:p");
        let base = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            attributes: vec![],
            namespaces: vec![],
            empty: false,
        };
        for component in 0..4 {
            let mut to = Interner::new();
            if component != 3 {
                to.intern("root");
            }
            if component == 2 {
                to.intern("p");
            }
            to.set_capacity_limits(to.len(), usize::MAX);
            let mut event = base.clone();
            if let XmlEvent::StartElement {
                attributes,
                namespaces,
                ..
            } = &mut event
            {
                if component == 0 {
                    attributes.push(Attribute {
                        name: QName::local(attr),
                        expanded: ExpandedName::no_namespace(attr),
                        value: "value".into(),
                    });
                } else if component != 3 {
                    namespaces.push(NamespaceBinding {
                        prefix: Some(prefix),
                        uri,
                    });
                }
            }
            if component == 3 {
                event = XmlEvent::EndElement {
                    name: QName::local(root),
                    expanded: ExpandedName::no_namespace(root),
                };
            }
            copy_event(&event, &from, &mut to)
                .expect_err("name component exceeds target interner capacity");
        }
        let context = Context::new(Limits::default());
        let mut buffer = BufferedElement::empty(&context).expect("buffer");
        buffer
            .names
            .set_capacity_limits(buffer.names.len(), usize::MAX);
        buffer
            .push(&base, &from, &context)
            .expect_err("buffer copy capacity");
    }

    #[test]
    fn campaign_buffer_state_propagates_mismatched_closing_names() {
        use crate::serialization::element_state::NativeState as _;
        let mut names = Interner::new();
        let root = events::start(XmlName::new("root"), vec![], &mut names).expect("start");
        let end = events::end(XmlName::new("wrong"), &mut names).expect("wrong end");
        let mut context = Context::new(Limits::default());
        let mut state = BufferedElement::element_state();
        state
            .push(&root, &names, &mut context)
            .expect("start accepted");
        state
            .push(&end, &names, &mut context)
            .expect_err("mismatched close");
    }
}

fn copy_atom(
    atom: Option<crate::Atom>,
    from: &Interner,
    to: &mut Interner,
) -> Result<Option<crate::Atom>, Error> {
    atom.map(|atom| to.try_intern(from.resolve(atom)))
        .transpose()
        .map_err(Error::from)
}

#[cfg(test)]
mod dec10_regressions {
    use super::*;
    use alloc::string::ToString as _;

    #[test]
    fn zero_campaign_copy_name_propagates_prefix_and_namespace_admission_errors() {
        let mut from = Interner::new();
        let local = from.intern("root");
        let prefix = from.intern("p");
        let namespace = from.intern("urn:payload");
        for admit_prefix in [false, true] {
            let mut to = Interner::new();
            to.intern("root");
            if admit_prefix {
                to.intern("p");
            }
            to.set_capacity_limits(to.len(), usize::MAX);
            let error = copy_name(
                QName::prefixed(prefix, local),
                ExpandedName::new(Some(namespace), local),
                &from,
                &mut to,
            )
            .expect_err("the requested name component cannot be admitted");
            assert!(matches!(error, Error::Parse(error) if error.is_capacity_exceeded()));
            assert_eq!(to.get("p").is_some(), admit_prefix);
            assert!(to.get("urn:payload").is_none());
        }
    }

    #[test]
    fn dec10_buffer_cost_rejects_nonexpanded_and_document_events() {
        let names = Interner::new();
        for event in [
            XmlEvent::StartDocument { declaration: None },
            XmlEvent::EndDocument,
            XmlEvent::EntityReference("unexpanded".into()),
        ] {
            assert_eq!(
                event_cost(&event, &names)
                    .expect_err("not expanded element content")
                    .to_string(),
                "buffer requires expanded element content"
            );
        }
    }
}

fn copy_name(
    name: QName,
    expanded: ExpandedName,
    from: &Interner,
    to: &mut Interner,
) -> Result<(QName, ExpandedName), Error> {
    let local = to.try_intern(from.resolve(expanded.local))?;
    let prefix = copy_atom(name.prefix, from, to)?;
    let namespace = copy_atom(expanded.namespace, from, to)?;
    Ok((QName { prefix, local }, ExpandedName::new(namespace, local)))
}

fn copy_event(
    event: &XmlEvent<'_>,
    from: &Interner,
    to: &mut Interner,
) -> Result<XmlEvent<'static>, Error> {
    Ok(match event {
        XmlEvent::StartElement {
            name,
            expanded,
            attributes,
            namespaces,
            empty,
        } => {
            let (name, expanded) = copy_name(*name, *expanded, from, to)?;
            let mut copied_attributes = Vec::with_capacity(attributes.len());
            for attr in attributes {
                let (name, expanded) = copy_name(attr.name, attr.expanded, from, to)?;
                copied_attributes.push(Attribute {
                    name,
                    expanded,
                    value: XmlText::from(String::from(attr.value.as_str())),
                });
            }
            let mut copied_namespaces = Vec::with_capacity(namespaces.len());
            for ns in namespaces {
                let prefix = copy_atom(ns.prefix, from, to)?;
                let uri = to.try_intern(from.resolve(ns.uri))?;
                copied_namespaces.push(NamespaceBinding { prefix, uri });
            }
            XmlEvent::StartElement {
                name,
                expanded,
                attributes: copied_attributes,
                namespaces: copied_namespaces,
                empty: *empty,
            }
        }
        XmlEvent::EndElement { name, expanded } => {
            let (name, expanded) = copy_name(*name, *expanded, from, to)?;
            XmlEvent::EndElement { name, expanded }
        }
        XmlEvent::Text(text) => XmlEvent::Text(XmlText::from(String::from(text.as_str()))),
        XmlEvent::CData(text) => XmlEvent::CData(XmlText::from(String::from(text.as_str()))),
        XmlEvent::Comment(text) => XmlEvent::Comment(XmlText::from(String::from(text.as_str()))),
        XmlEvent::ProcessingInstruction { target, data } => XmlEvent::ProcessingInstruction {
            target: XmlText::from(String::from(target.as_str())),
            data: XmlText::from(String::from(data.as_str())),
        },
        _ => return Err(Error::mapping("buffer requires expanded element content")),
    })
}

impl FromXmlEvents for BufferedElement {
    fn element_state() -> impl ElementState<Self> {
        let mut buffer: Option<Self> = None;
        let mut framing = crate::stream::Framing::new(false);
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            framing.push(event, names)?;
            let current = match buffer.as_mut() {
                Some(current) => current,
                None => buffer.insert(Self::empty(context)?),
            };
            current.push(event, names, context)?;
            if framing.complete() {
                Ok(buffer.take())
            } else {
                Ok(None)
            }
        }
    }
}

fn intern_optional(
    names: &mut Interner,
    value: Option<&str>,
) -> Result<Option<crate::Atom>, Error> {
    value
        .map(|value| names.try_intern(value))
        .transpose()
        .map_err(Error::from)
}

impl ToXmlEvents for BufferedElement {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut index = 0;
        move |names: &mut Interner, _: &mut String, context: &mut Context| {
            let Some(event) = self.events.get(index) else {
                return Ok(None);
            };
            context.limits().check(Limit::BufferedBytes, self.bytes)?;
            if let Some((_, _, attributes)) = events::start_tag(event) {
                context
                    .limits()
                    .check(Limit::Depth, context.depth().saturating_add(1))?;
                for attr in attributes {
                    context
                        .limits()
                        .check(Limit::ScalarBytes, attr.value.as_str().len())?;
                }
            }
            let mut event = copy_event(event, &self.names, names)?;
            if index == 0 {
                events::validate_name(name)?;
            } else if index + 1 == self.events.len() {
                event = events::end(name, names)?;
            }
            if let Some(tag) = events::start_tag_mut(&mut event) {
                if index == 0 {
                    let local = names.try_intern(name.local)?;
                    let prefix = intern_optional(names, name.prefix)?;
                    let namespace = intern_optional(names, name.namespace)?;
                    *tag.name = QName { prefix, local };
                    *tag.expanded = ExpandedName::new(namespace, local);
                    tag.namespaces.retain(|binding| binding.prefix != prefix);
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The following bind call inserts this same root prefix/URI at the same final position when the explicit push is omitted.")]
                    tag.namespaces.push(NamespaceBinding {
                        prefix,
                        uri: namespace.unwrap_or(
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The empty string is a built-in atom in every Interner and try_intern cannot fail for it.")]
                            names.try_intern("")?,
                        ),
                    });
                }
                let mut bound: Option<HashMap<Option<crate::Atom>, crate::Atom>> = (
                    // #[gamma::skip(relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "Linear scan and HashMap check identical prefix-conflict rules in bind(); LINEAR_DUPLICATE_SCAN is purely an asymptotic threshold.")]
                    tag.namespaces.len().saturating_add(tag.attributes.len())
                        > LINEAR_DUPLICATE_SCAN
                )
                    .then(|| {
                        tag.namespaces
                            .iter()
                            .map(|binding| (binding.prefix, binding.uri))
                            .collect()
                    });
                bind(
                    tag.namespaces,
                    bound.as_mut(),
                    tag.name.prefix,
                    tag.expanded.namespace.unwrap_or(
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The empty string is a built-in atom in every Interner and does not consume name or byte capacity.")]
                        names.try_intern("")?,
                    ),
                )?;
                let mut suffix = 1usize;
                for attr in tag.attributes.iter_mut() {
                    if let Some(uri) = attr.expanded.namespace {
                        if attr.name.prefix.is_none() {
                            loop {
                                let candidate = names.try_intern(format!("ns{suffix}"))?;
                                // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                                suffix += 1;
                                let occupied = match &bound {
                                    // #[gamma::skip(option.some_to_none, tag = "outofmem", reason = "written by cargo gamma suppress 2026-12-21")]
                                    Some(map) => map.contains_key(&Some(candidate)),
                                    None => tag
                                        .namespaces
                                        .iter()
                                        .any(|binding| binding.prefix == Some(candidate)),
                                };
                                if !occupied {
                                    attr.name.prefix = Some(candidate);
                                    break;
                                }
                            }
                        }
                        bind(tag.namespaces, bound.as_mut(), attr.name.prefix, uri)?;
                    }
                }
            }
            index += 1;
            Ok(Some(event))
        }
    }
}

fn bind(
    bindings: &mut Vec<NamespaceBinding>,
    bound: Option<&mut HashMap<Option<crate::Atom>, crate::Atom>>,
    prefix: Option<crate::Atom>,
    uri: crate::Atom,
) -> Result<(), Error> {
    if let Some(map) = bound {
        if let Some(&existing) = map.get(&prefix) {
            if existing != uri {
                return Err(Error::mapping("conflicting captured namespace prefix"));
            }
        } else {
            map.insert(prefix, uri);
            bindings.push(NamespaceBinding { prefix, uri });
        }
    } else if let Some(binding) = bindings.iter().find(|binding| binding.prefix == prefix) {
        if binding.uri != uri {
            return Err(Error::mapping("conflicting captured namespace prefix"));
        }
    } else {
        bindings.push(NamespaceBinding { prefix, uri });
    }
    Ok(())
}

#[cfg(feature = "dom")]
mod element {
    use super::*;
    use crate::dom::{ElementRef, Navigator, NodeRef, NodeSource};
    use crate::serialization::FromXmlElement;
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::{ElementMut, NodeMut},
        crate::serialization::ToXmlElement,
    };

    pub(super) fn node_event<'a, S: Navigator + ?Sized>(
        node: NodeRef<'a, S>,
        is_root: bool,
        close: bool,
        context: &Context,
        bytes: usize,
    ) -> Result<XmlEvent<'a>, Error> {
        if let Some(elem) = node.as_element() {
            if close {
                return Ok(XmlEvent::EndElement {
                    name: elem.raw_qname(),
                    expanded: elem.raw_expanded_name(),
                });
            }
            let names = node.document().interner();
            let mut charge = bytes
                .saturating_add(mem::size_of::<XmlEvent<'static>>())
                .saturating_add(name_cost(elem.raw_qname(), elem.raw_expanded_name(), names));
            let mut attributes = Vec::new();
            for attr in elem.attributes() {
                let value = attr.as_node().string_value();
                charge = charge
                    .saturating_add(mem::size_of::<Attribute<'static>>())
                    .saturating_add(name_cost(attr.raw_qname(), attr.raw_expanded_name(), names))
                    .saturating_add(value.len());
                context.limits().check(Limit::BufferedBytes, charge)?;
                attributes.push(Attribute {
                    name: attr.raw_qname(),
                    expanded: attr.raw_expanded_name(),
                    value: XmlText::from(value),
                });
            }
            let mut namespaces = Vec::new();
            for namespace in elem.namespaces() {
                let (prefix, uri) = namespace
                    .as_node()
                    .raw_namespace_binding()
                    .expect("a namespace reference exists only for a node with a binding");
                charge = charge
                    .saturating_add(mem::size_of::<NamespaceBinding>())
                    .saturating_add(names.resolve(uri).len())
                    .saturating_add(prefix.map_or(0, |atom| names.resolve(atom).len()));
                context.limits().check(Limit::BufferedBytes, charge)?;
                namespaces.push(NamespaceBinding { prefix, uri });
            }
            if is_root {
                let declared: Option<HashSet<Option<crate::Atom>>> = (
                    // #[gamma::skip(relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "HashSet and linear Vec scan compute the exact same already_declared predicate for inherited namespaces.")]
                    namespaces.len() > LINEAR_DUPLICATE_SCAN
                )
                    .then(|| namespaces.iter().map(|binding| binding.prefix).collect());
                for namespace in elem.namespaces_in_scope() {
                    let (prefix, uri) = namespace
                        .as_node()
                        .raw_namespace_binding()
                        .expect("a namespace reference exists only for a node with a binding");
                    if prefix == Some(crate::Atom::XML) {
                        continue;
                    }
                    let already_declared = match &declared {
                        Some(set) => set.contains(&prefix),
                        None => namespaces.iter().any(|binding| binding.prefix == prefix),
                    };
                    if already_declared {
                        continue;
                    }
                    charge = charge
                        .saturating_add(mem::size_of::<NamespaceBinding>())
                        .saturating_add(names.resolve(uri).len())
                        .saturating_add(prefix.map_or(0, |atom| names.resolve(atom).len()));
                    context.limits().check(Limit::BufferedBytes, charge)?;
                    namespaces.push(NamespaceBinding { prefix, uri });
                }
            }
            return Ok(XmlEvent::StartElement {
                name: elem.raw_qname(),
                expanded: elem.raw_expanded_name(),
                attributes,
                namespaces,
                empty: false,
            });
        }
        if let Some(pi) = node.as_processing_instruction() {
            return Ok(XmlEvent::ProcessingInstruction {
                target: XmlText::from(pi.target()),
                data: XmlText::from(pi.data()),
            });
        }
        Ok(match node.kind() {
            crate::NodeKind::Text => XmlEvent::Text(XmlText::from(node.string_value())),
            crate::NodeKind::CData => XmlEvent::CData(XmlText::from(node.string_value())),
            crate::NodeKind::Comment => XmlEvent::Comment(XmlText::from(node.string_value())),
            _ => return Err(Error::mapping("unsupported captured XML node")),
        })
    }

    impl FromXmlElement for BufferedElement {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            let initial = context.depth();
            let result = (|| {
                context
                    .limits()
                    .check(Limit::Depth, context.depth().saturating_add(1))?;
                let mut buffer = Self::empty(context)?;
                let mut framing = crate::stream::Framing::new(false);
                let root = elem.as_node();
                let mut current = root;
                let mut close = false;
                loop {
                    if !close && current.as_element().is_some() {
                        context
                            .limits()
                            .check(Limit::Depth, context.depth().saturating_add(1))?;
                    }
                    let event = node_event(current, current == root, close, context, buffer.bytes)?;
                    context.observe(&event)?;
                    framing.push(&event, root.document().interner())?;
                    buffer.push(&event, root.document().interner(), context)?;
                    if !close && current.as_element().is_some() {
                        if let Some(child) = current.first_child() {
                            current = child;
                        } else {
                            close = true;
                        }
                    } else {
                        if current == root {
                            break;
                        }
                        if let Some(sibling) = current.next_sibling() {
                            current = sibling;
                            close =
                                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Dec13 02e994c2b38f: The default value of bool is exactly false.")]
                                false;
                        } else {
                            let Some(parent) = current.parent() else {
                                return Err(Error::mapping("captured node has no parent"));
                            };
                            current = parent;
                            close = true;
                        }
                    }
                }
                Ok(buffer)
            })();
            while
            // #[gamma::skip(relational.gt_to_ge, tag = "timeout", reason = "Dec13 1ba1eca22eb3: Depth cleanup must decrease depth and stop at the initial depth; otherwise leave_element repeats forever.")]
            context.depth() > initial {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Dec13 23cec8836541: Depth cleanup must decrease depth and stop at the initial depth; otherwise leave_element repeats forever.")]
                context.leave_element();
            }
            result
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl ToXmlElement for BufferedElement {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            let initial = context.depth();
            let result = (|| {
                let parent = parent;
                let (doc, target) = parent.reborrow().into_parts();
                let mut source = self.element_source(name);
                let mut names = Interner::new();
                let mut text = String::new();
                {
                    let mut sink = doc.append_sink(target);
                    while let Some(event) = source.next(&mut names, &mut text, context)? {
                        context.observe(&event)?;
                        match &event {
                            XmlEvent::Text(value) => {
                                sink.append_character_data_verbatim(value.as_str(), false)?;
                            }
                            XmlEvent::CData(value) => {
                                sink.append_character_data_verbatim(value.as_str(), true)?;
                            }
                            _ => crate::sink::forward_event(&event, &names, &mut sink)?,
                        }
                    }
                }
                let root =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 b0c940e69036: target is the live native parent handle borrowed from this same document, so edit cannot reject its provenance.")]
                    doc.edit(target)?
                    .last_child()
                    .and_then(|node| node.as_ref().as_element().map(ElementRef::handle))
                    .expect("the sink appends the captured root element as the last child");
                doc.edit_element(root).map_err(Error::from)
            })();
            while
            // #[gamma::skip(relational.gt_to_ge, tag = "timeout", reason = "Dec13 6b52efa376e2: Depth cleanup must decrease depth and stop at the initial depth; otherwise leave_element repeats forever.")]
            context.depth() > initial {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Dec13 a669350edde8: Depth cleanup must decrease depth and stop at the initial depth; otherwise leave_element repeats forever.")]
                context.leave_element();
            }
            result
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            let initial = context.depth();
            let result = (|| {
                let mut source = self.element_source(name);
                let mut names = Interner::new();
                let mut text = String::new();
                while let Some(event) = source.next(&mut names, &mut text, context)? {
                    context.observe(&event)?;
                    write_event(&event, &names, out, context)?;
                }
                Ok(())
            })();
            while
            // #[gamma::skip(relational.gt_to_ge, tag = "timeout", reason = "Dec13 58483e1c8a34: Depth cleanup must decrease depth and stop at the initial depth; otherwise leave_element repeats forever.")]
            context.depth() > initial {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Dec13 345ef85bf3c8: Depth cleanup must decrease depth and stop at the initial depth; otherwise leave_element repeats forever.")]
                context.leave_element();
            }
            result
        }
    }

    #[cfg(feature = "readwrite-dom")]
    pub(in crate::serialization) fn write_event(
        event: &XmlEvent<'_>,
        names: &Interner,
        out: &mut String,
        context: &Context,
    ) -> Result<(), Error> {
        match event {
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                ..
            } => {
                let root = xml_name(*name, *expanded, names);
                super::super::scalar::write_open_start(root, out, context)?;
                for ns in namespaces {
                    if ns.prefix == name.prefix {
                        continue;
                    }
                    out.push_str(" xmlns");
                    if let Some(prefix) = ns.prefix {
                        out.push(':');
                        out.push_str(names.resolve(prefix));
                    }
                    out.push_str("=\"");
                    context.write_attribute(&names.resolve(ns.uri), out)?;
                    out.push('"');
                }
                for attr in attributes {
                    out.push(' ');
                    crate::dom::derive_support::write_name(
                        names.resolve(attr.name.local),
                        attr.name.prefix.map(|atom| names.resolve(atom)),
                        out,
                    );
                    out.push_str("=\"");
                    context.write_attribute(&attr.value.as_str(), out)?;
                    out.push('"');
                }
                out.push('>');
            }
            XmlEvent::EndElement { name, expanded } => {
                super::super::scalar::write_close(xml_name(*name, *expanded, names), out);
            }
            XmlEvent::Text(value) => context.write_text(&value.as_str(), out)?,
            XmlEvent::CData(value) => {
                out.push_str("<![CDATA[");
                out.push_str(value.as_str());
                out.push_str("]]>");
            }
            XmlEvent::Comment(value) => {
                out.push_str("<!--");
                out.push_str(value.as_str());
                out.push_str("-->");
            }
            XmlEvent::ProcessingInstruction { target, data } => {
                out.push_str("<?");
                out.push_str(target.as_str());
                if !data.is_empty() {
                    out.push(' ');
                    out.push_str(data.as_str());
                }
                out.push_str("?>");
            }
            _ => return Err(Error::mapping("unsupported buffered output")),
        }

        Ok(())
    }
}

use super::element_state::NativeState as _;
#[cfg(feature = "readwrite-dom")]
use super::event_source::NativeSource as _;
#[cfg(feature = "readwrite-dom")]
pub(super) use element::write_event;

#[cfg(test)]
mod tests {
    use alloc::{
        string::{String, ToString},
        vec::Vec,
    };

    use super::{
        BufferedElement, Context, Error, Interner, Limit, NamespaceBinding, XmlEvent, events,
    };
    use crate::XmlName;
    use crate::serialization::Limits;
    use crate::serialization::event_source::NativeSource as _;
    use crate::serialization::{FromXmlEvents, ToXmlEvents};
    use crate::{Attribute, ExpandedName, QName};
    use alloc::format;
    use alloc::vec;
    use core::mem;

    #[test]
    fn replay_root_rewrites_and_generated_attribute_prefixes_propagate_name_capacity() {
        let mut buffer = BufferedElement::from_xml_str("<v a='x'/>").expect("buffer");
        let uri = buffer.names.intern("urn:a");
        if let XmlEvent::StartElement { attributes, .. } = &mut buffer.events[0] {
            attributes[0].expanded.namespace = Some(uri);
        }
        for (output, room) in [
            (XmlName::new("renamed"), 0),
            (
                XmlName {
                    local: "v",
                    prefix: Some("p"),
                    namespace: Some("urn:r"),
                },
                0,
            ),
            (
                XmlName {
                    local: "v",
                    prefix: Some("p"),
                    namespace: Some("urn:r"),
                },
                1,
            ),
            (XmlName::new("v"), 0),
        ] {
            let mut names = Interner::new();
            for name in ["v", "a", "urn:a"] {
                names.intern(name);
            }
            names.set_capacity_limits(names.len() + room, usize::MAX);
            let result = buffer.element_source(output).next(
                &mut names,
                &mut String::new(),
                &mut Context::new(Limits::default()),
            );
            assert!(matches!(result, Err(Error::Parse(error)) if error.is_capacity_exceeded()));
        }
        let mut names = Interner::new();
        let mut event = events::start(XmlName::new("v"), Vec::new(), &mut names).expect("root");
        if let XmlEvent::StartElement { namespaces, .. } = &mut event {
            namespaces.push(NamespaceBinding {
                prefix: Some(names.intern("p")),
                uri: names.intern("urn:\0"),
            });
        }
        assert!(super::validate_captured_data(&event, &names).is_err());

        // Closing-event rewrite must propagate Interner capacity errors from events::end.
        let mut source = buffer.element_source(XmlName::new("renamed"));
        let mut start_names = Interner::new();
        let mut text = String::new();
        let mut ctx = Context::new(Limits::default());
        assert!(
            source
                .next(&mut start_names, &mut text, &mut ctx)
                .expect("start event")
                .is_some()
        );
        let mut capped_end_names = Interner::new();
        for n in ["v", "a", "urn:a"] {
            capped_end_names.intern(n);
        }
        capped_end_names.set_capacity_limits(capped_end_names.len(), usize::MAX);
        let end_result = source.next(&mut capped_end_names, &mut text, &mut ctx);
        assert!(matches!(
            end_result,
            Err(Error::Parse(error)) if error.is_capacity_exceeded()
        ));
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn explicit_xml_namespace_does_not_truncate_inherited_namespaces() {
        let doc = crate::dom::Document::parse_str(
            r#"<root xmlns:a="urn:a"><child xmlns:xml="http://www.w3.org/XML/1998/namespace"/></root>"#,
        )
        .expect("parse");
        let child = doc
            .document_element()
            .expect("root")
            .as_node()
            .child_elements()
            .next()
            .expect("child");
        let captured =
            <BufferedElement as crate::serialization::FromXmlElement>::from_xml_element(child)
                .expect("capture");
        assert!(
            matches!(
                &captured.events[0],
                XmlEvent::StartElement { namespaces, .. }
                    if namespaces.iter().any(|binding| {
                        binding.prefix.map(|p| captured.names.resolve(p)) == Some("a")
                            && captured.names.resolve(binding.uri) == "urn:a"
                    })
            ),
            "inherited xmlns:a must be preserved even when child explicitly declares xmlns:xml"
        );
    }

    #[test]
    fn closing_event_buffer_charge_includes_its_complete_name() {
        let mut names = Interner::new();
        let name = XmlName {
            local: "leaf",
            prefix: Some("prefix"),
            namespace: Some("urn:name"),
        };
        let event = events::end(name, &mut names).expect("valid name");
        assert_eq!(
            super::event_cost(&event, &names).expect("end event cost"),
            mem::size_of::<XmlEvent<'static>>() + "leaf".len() + "prefix".len() + "urn:name".len()
        );
        let XmlEvent::EndElement { name, expanded } = event else {
            unreachable!("events::end emits an end element")
        };
        let start = XmlEvent::StartElement {
            name,
            expanded,
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        assert_eq!(
            super::event_cost(&start, &names).expect("start event cost"),
            mem::size_of::<XmlEvent<'static>>() + "leaf".len() + "prefix".len() + "urn:name".len()
        );
    }

    #[test]
    fn captured_prefixed_xmlns_is_an_ordinary_attribute_not_a_declaration() {
        let mut names = Interner::new();
        let mut event = events::start(
            XmlName::new("v"),
            vec![(
                XmlName {
                    local: "xmlns",
                    prefix: Some("p"),
                    namespace: Some("urn:p"),
                },
                String::from("value"),
            )],
            &mut names,
        )
        .expect("valid attribute");
        super::validate_captured_data(&event, &names).expect("ordinary prefixed xmlns");
        if let XmlEvent::StartElement { attributes, .. } = &mut event {
            attributes[0].name.prefix = None;
            attributes[0].expanded.namespace = None;
        }
        assert_eq!(
            super::validate_captured_data(&event, &names)
                .expect_err("unprefixed xmlns")
                .to_string(),
            "namespace declarations cannot be captured as ordinary attributes"
        );
    }

    #[test]
    fn malformed_miscellaneous_content_retains_exact_rejection_causes() {
        let instruction =
            |target: &'static str, data: &'static str| XmlEvent::ProcessingInstruction {
                target: target.into(),
                data: data.into(),
            };
        for (event, message) in [
            (
                XmlEvent::CData("bad]]>".into()),
                "CDATA contains its closing delimiter",
            ),
            (
                instruction("xml", "value"),
                "invalid processing instruction",
            ),
            (
                instruction("bad:name", "value"),
                "invalid processing instruction",
            ),
            (
                instruction("pi", "value?>"),
                "invalid processing instruction",
            ),
            (
                instruction("pi", " value"),
                "leading processing-instruction whitespace cannot be preserved in XML",
            ),
            (
                instruction("pi", "\rvalue"),
                "leading processing-instruction whitespace cannot be preserved in XML",
            ),
            (
                instruction("pi", "\0"),
                "content contains an XML-forbidden character",
            ),
            (
                XmlEvent::CData("value\0".into()),
                "content contains an XML-forbidden character",
            ),
            (
                XmlEvent::Comment("value\0".into()),
                "content contains an XML-forbidden character",
            ),
            (
                XmlEvent::CData("value\r".into()),
                "carriage returns in miscellaneous content cannot be preserved in XML",
            ),
            (
                XmlEvent::Comment("value\r".into()),
                "carriage returns in miscellaneous content cannot be preserved in XML",
            ),
            (
                instruction("pi", "value\r"),
                "carriage returns in miscellaneous content cannot be preserved in XML",
            ),
        ] {
            assert_eq!(
                super::validate_misc(&event)
                    .expect_err("invalid miscellaneous content")
                    .to_string(),
                message
            );
        }
        assert_eq!(
            super::validate_captured_data(&XmlEvent::Text("value\0".into()), &Interner::new())
                .expect_err("invalid text")
                .to_string(),
            "content contains an XML-forbidden character"
        );
    }

    #[test]
    fn output_sources_report_real_buffer_scalar_name_and_depth_admission_failures() {
        let buffer = BufferedElement::from_xml_str("<v a='123'/>").expect("buffer");
        for (limits, expected) in [
            (
                Limits::default().with_buffered_bytes(buffer.buffered_bytes() - 1),
                Limit::BufferedBytes,
            ),
            (Limits::default().with_scalar_bytes(2), Limit::ScalarBytes),
            (Limits::default().with_depth(0), Limit::Depth),
        ] {
            let mut source = buffer.element_source(XmlName::new("v"));
            let error = source
                .next(
                    &mut Interner::new(),
                    &mut String::new(),
                    &mut Context::new(limits),
                )
                .expect_err("admission");
            assert!(
                matches!(error.cause(), Error::LimitExceeded { limit, .. } if *limit == expected)
            );
        }
        let mut source = buffer.element_source(XmlName::new("v"));
        assert!(matches!(
            source.next(
                &mut Interner::new(),
                &mut String::new(),
                &mut Context::new(Limits::default().with_depth(1))
            ),
            Ok(Some(XmlEvent::StartElement { .. }))
        ));
        let mut names = Interner::new();
        names.set_name_limits(0, usize::MAX);
        let mut source = buffer.element_source(XmlName::new("v"));
        assert_eq!(
            source
                .next(
                    &mut names,
                    &mut String::new(),
                    &mut Context::new(Limits::default())
                )
                .expect_err("name admission")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
        let mut source = buffer.element_source(XmlName::new("invalid name"));
        let _error = source
            .next(
                &mut Interner::new(),
                &mut String::new(),
                &mut Context::new(Limits::default()),
            )
            .expect_err("invalid element name");
    }

    #[cfg(feature = "readwrite-dom")]
    fn output_header(
        names: &mut Interner,
        root_namespace: Option<(&str, &str)>,
        extra_namespace: Option<(&str, &str)>,
        attribute: Option<&str>,
    ) -> XmlEvent<'static> {
        let local = names.intern("r");
        let (prefix, namespace) = root_namespace.map_or((None, None), |(prefix, uri)| {
            (Some(names.intern(prefix)), Some(names.intern(uri)))
        });
        let mut namespaces = Vec::new();
        if let (Some(prefix), Some(uri)) = (prefix, namespace) {
            namespaces.push(NamespaceBinding {
                prefix: Some(prefix),
                uri,
            });
        }
        if let Some((prefix, uri)) = extra_namespace {
            namespaces.push(NamespaceBinding {
                prefix: Some(names.intern(prefix)),
                uri: names.intern(uri),
            });
        }
        let attributes = attribute
            .into_iter()
            .map(|value| {
                let local = names.intern("a");
                Attribute {
                    name: QName::local(local),
                    expanded: ExpandedName::no_namespace(local),
                    value: String::from(value).into(),
                }
            })
            .collect();
        XmlEvent::StartElement {
            name: QName { prefix, local },
            expanded: ExpandedName::new(namespace, local),
            attributes,
            namespaces,
            empty: false,
        }
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn buffered_xml_writes_propagate_each_scalar_admission_error() {
        let mut names = Interner::new();
        for (event, maximum) in [
            (
                output_header(&mut names, Some(("p", "urn:p")), None, None),
                4,
            ),
            (
                output_header(&mut names, None, Some(("q", "urn:q")), None),
                4,
            ),
            (output_header(&mut names, None, None, Some("123")), 2),
            (XmlEvent::Text("123".into()), 2),
        ] {
            let error = super::write_event(
                &event,
                &names,
                &mut String::new(),
                &Context::new(Limits::default().with_scalar_bytes(maximum)),
            )
            .expect_err("scalar admission");
            assert!(
                matches!(error.cause(), Error::LimitExceeded { limit: Limit::ScalarBytes, maximum: actual } if *actual == maximum)
            );
        }
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn skipping_the_root_binding_does_not_skip_later_namespace_declarations() {
        let mut names = Interner::new();
        let event = output_header(&mut names, Some(("p", "urn:p")), Some(("q", "urn:q")), None);
        let mut output = String::new();
        super::write_event(
            &event,
            &names,
            &mut output,
            &Context::new(Limits::default()),
        )
        .expect("header");
        assert_eq!(output, "<p:r xmlns:p=\"urn:p\" xmlns:q=\"urn:q\">");
    }

    #[test]
    fn buffer_charge_overflow_does_not_append_or_wrap_the_budget() -> Result<(), Error> {
        let context = Context::new(Limits::default().with_buffered_bytes(usize::MAX));
        let mut names = Interner::new();
        let mut buffer = BufferedElement::empty(&context)?;
        let root = crate::serialization::derive_support::events::start(
            crate::XmlName::new("v"),
            vec![],
            &mut names,
        )?;
        buffer.push(&root, &names, &context)?;
        let events = buffer.events.len();
        // The charge includes repeated names; test its boundary without huge allocations.
        buffer.bytes = usize::MAX - 1;
        assert!(matches!(
            buffer.push(&XmlEvent::Text("x".into()), &names, &context),
            Err(Error::LimitExceeded {
                limit: Limit::BufferedBytes,
                maximum: usize::MAX
            }),
        ));
        assert_eq!(buffer.bytes, usize::MAX - 1);
        assert_eq!(buffer.events.len(), events);
        assert_eq!(buffer.name().local, "v");
        Ok(())
    }

    #[test]
    fn duplicates_are_found_on_both_sides_of_the_linear_scan_limit() -> Result<(), Error> {
        let context = Context::new(Limits::default());
        for count in [2, 32, 33, 40] {
            let mut names = Interner::new();
            let locals: Vec<String> = (0..count).map(|i| format!("a{i}")).collect();
            let attributes = locals
                .iter()
                .map(|local| (crate::XmlName::new(local), String::from("v")))
                .collect();
            let start = crate::serialization::derive_support::events::start(
                crate::XmlName::new("v"),
                attributes,
                &mut names,
            )?;
            let XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                ..
            } = &start
            else {
                unreachable!("start builds a start tag")
            };
            let namespaces: Vec<_> = (0..count)
                .map(|i| NamespaceBinding {
                    prefix: Some(names.intern(format!("p{i}"))),
                    uri: names.intern("urn:x"),
                })
                .collect();
            let event = |attributes: Vec<_>, namespaces: Vec<_>| XmlEvent::StartElement {
                name: *name,
                expanded: *expanded,
                attributes,
                namespaces,
                empty: true,
            };
            let mut repeated_attribute = attributes.clone();
            repeated_attribute[count - 1].expanded = repeated_attribute[0].expanded;
            repeated_attribute[count - 1].name = repeated_attribute[0].name;
            let mut repeated_binding = namespaces.clone();
            repeated_binding[count - 1].prefix = repeated_binding[0].prefix;
            let push = |event: &XmlEvent<'_>| {
                BufferedElement::empty(&context)?.push(event, &names, &context)
            };
            push(&event(attributes.clone(), namespaces.clone()))?;
            for (event, message) in [
                (
                    event(repeated_attribute, namespaces),
                    "duplicate captured attribute",
                ),
                (
                    event(attributes.clone(), repeated_binding),
                    "duplicate captured namespace binding",
                ),
            ] {
                let result = push(&event);
                assert!(
                    result
                        .as_ref()
                        .is_err_and(|error| error.to_string().contains(message)),
                    "{count}: {result:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn text_check_decodes_the_characters_after_the_plain_prefix() {
        let plain = "a".repeat(100);
        for (tail, legal) in [
            ("", true),
            ("\u{7F}\u{A9}\u{FFFD}\u{10000}", true),
            ("\u{1}", false),
            ("\u{A9}\u{FFFE}", false),
            ("\u{A9}x\u{FFFF}", false),
        ] {
            for prefix in ["", "ab", plain.as_str()] {
                let value = format!("{prefix}{tail}");
                assert_eq!(super::is_xml_10_text(&value), legal, "{value:?}");
            }
        }
    }

    #[test]
    fn captured_names_must_agree_with_their_expanded_names() -> Result<(), Error> {
        let context = Context::new(Limits::default());
        let mut names = Interner::new();
        let start = events::start(
            crate::XmlName::new("v"),
            vec![(crate::XmlName::new("a"), String::from("1"))],
            &mut names,
        )?;
        let other = names.intern("w");
        let mut element = start.clone();
        events::start_tag_mut(&mut element)
            .expect("start builds a start tag")
            .name
            .local = other;
        let mut attribute = start;
        events::start_tag_mut(&mut attribute)
            .expect("start builds a start tag")
            .attributes[0]
            .name
            .local = other;
        for (event, message) in [
            (element, "inconsistent captured element name"),
            (attribute, "inconsistent captured attribute name"),
        ] {
            let mut buffer = BufferedElement::empty(&context)?;
            let result = buffer.push(&event, &names, &context);
            assert!(
                result
                    .as_ref()
                    .is_err_and(|error| error.to_string() == message),
                "{result:?}"
            );
            assert_eq!(buffer.events, []);
        }
        Ok(())
    }

    #[test]
    fn copying_a_document_event_is_rejected() {
        let result = super::copy_event(
            &XmlEvent::EndDocument,
            &Interner::new(),
            &mut Interner::new(),
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string() == "buffer requires expanded element content"),
            "{result:?}"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn writing_a_document_event_is_rejected() {
        let mut out = String::new();
        let result = super::write_event(
            &XmlEvent::EndDocument,
            &Interner::new(),
            &mut out,
            &Context::new(Limits::default()),
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string() == "unsupported buffered output"),
            "{result:?}"
        );
        assert_eq!(out, "");
    }

    #[test]
    #[expect(clippy::panic, reason = "asserts the first generated event kind")]
    fn synthesizing_many_unprefixed_attribute_namespaces_scales_and_skips_occupied_prefixes()
    -> Result<(), Error> {
        let count = 512usize;
        let limits = Limits::default().with_buffered_bytes(1024 * 1024);
        let context = Context::new(limits);
        let mut names = Interner::new();
        let root_local = names.intern("r");
        let existing_prefix = names.intern("ns1");
        let existing_uri = names.intern("urn:occupied");
        let mut attributes = Vec::with_capacity(count);
        for i in 0..count {
            let local = names.intern(format!("a{i}"));
            let uri = names.intern(format!("urn:attr:{i}"));
            attributes.push(Attribute {
                name: QName::local(local),
                expanded: ExpandedName::new(Some(uri), local),
                value: String::from("1").into(),
            });
        }
        let start = XmlEvent::StartElement {
            name: QName::local(root_local),
            expanded: ExpandedName::no_namespace(root_local),
            attributes,
            namespaces: vec![NamespaceBinding {
                prefix: Some(existing_prefix),
                uri: existing_uri,
            }],
            empty: false,
        };
        let end = XmlEvent::EndElement {
            name: QName::local(root_local),
            expanded: ExpandedName::no_namespace(root_local),
        };
        let mut buffer = BufferedElement::empty(&context)?;
        buffer.push(&start, &names, &context)?;
        buffer.push(&end, &names, &context)?;

        let mut out_names = Interner::new();
        let mut out_text = String::new();
        let mut out_context = Context::new(limits);
        let mut source = buffer.element_source(crate::XmlName::new("r"));
        let Some(XmlEvent::StartElement {
            attributes: emitted_attrs,
            namespaces: emitted_ns,
            ..
        }) = source.next(&mut out_names, &mut out_text, &mut out_context)?
        else {
            panic!("expected start element");
        };
        assert_eq!(emitted_attrs.len(), count);
        assert!(
            emitted_attrs.iter().enumerate().all(|(i, attr)| attr
                .name
                .prefix
                .map(|p| out_names.resolve(p))
                == Some(format!("ns{}", i + 2).as_str())),
            "expected sequential non-colliding ns2..ns{} prefixes",
            count + 1
        );
        assert!(
            emitted_ns
                .iter()
                .any(|b| b.prefix.map(|p| out_names.resolve(p)) == Some("ns1")
                    && out_names.resolve(b.uri) == "urn:occupied")
        );
        Ok(())
    }

    #[test]
    fn hash_includes_length_and_event_sequence() {
        use core::hash::{Hash, Hasher};

        struct FnvHasher(u64);

        impl FnvHasher {
            const fn new() -> Self {
                Self(0xcbf2_9ce4_8422_2325)
            }
        }

        impl Hasher for FnvHasher {
            fn finish(&self) -> u64 {
                self.0
            }

            fn write(&mut self, bytes: &[u8]) {
                for &byte in bytes {
                    self.0 ^= u64::from(byte);
                    self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
                }
            }
        }

        let hash_of = |element: &BufferedElement| {
            let mut hasher = FnvHasher::new();
            element.hash(&mut hasher);
            hasher.finish()
        };

        let a = BufferedElement::from_xml_str("<a/>").expect("a");
        let b = BufferedElement::from_xml_str("<b/>").expect("b");
        assert_ne!(hash_of(&a), hash_of(&b));

        let mut expected = FnvHasher::new();
        a.events().count().hash(&mut expected);
        for event in a.events() {
            event.hash(&mut expected);
        }
        assert_eq!(hash_of(&a), expected.finish());
    }

    #[test]
    fn native_source_end_element_propagates_name_limit_failure() {
        use crate::serialization::event_source::NativeSource as _;

        let element = BufferedElement::from_xml_str("<v/>").expect("element");
        let mut source = element.element_source(crate::XmlName::new("v"));
        let mut names = Interner::new();
        let mut text = String::new();
        let mut context = Context::new(Limits::default());
        assert!(matches!(
            source.next(&mut names, &mut text, &mut context),
            Ok(Some(XmlEvent::StartElement { .. }))
        ));

        let mut restricted = Interner::new();
        restricted.set_name_limits(0, usize::MAX);
        let err = source
            .next(&mut restricted, &mut text, &mut context)
            .expect_err("end element interning must obey name limits");
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
    }

    #[test]
    fn bind_with_hash_map_records_entries_and_detects_conflicts() {
        let mut names = Interner::new();
        let p = names.intern("p");
        let u1 = names.intern("urn:one");
        let u2 = names.intern("urn:two");
        let mut bindings = Vec::new();
        let mut map = super::HashMap::new();

        super::bind(&mut bindings, Some(&mut map), Some(p), u1).expect("first bind");
        assert_eq!(map.get(&Some(p)), Some(&u1));
        assert_eq!(
            bindings,
            vec![NamespaceBinding {
                prefix: Some(p),
                uri: u1,
            }]
        );

        let err = super::bind(&mut bindings, Some(&mut map), Some(p), u2)
            .expect_err("conflicting URI for same prefix in hash map");
        assert_eq!(err.to_string(), "conflicting captured namespace prefix");
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn dom_root_capture_inherits_all_non_xml_undeclared_namespaces_and_charges_exact_budget() {
        use crate::dom::ReadOnlyDocument;
        use crate::serialization::FromXmlElement as _;

        // Exercise both prefix overrides so inherited namespace loop must continue past both
        // xml: and already-declared prefixes regardless of iteration order.
        for (xml, expected) in [
            (
                "<outer xmlns:a='urn:a' xmlns:b='urn:b'><inner xmlns:a='urn:a2'/></outer>",
                [("a", "urn:a2"), ("b", "urn:b")],
            ),
            (
                "<outer xmlns:a='urn:a' xmlns:b='urn:b'><inner xmlns:b='urn:b2'/></outer>",
                [("a", "urn:a"), ("b", "urn:b2")],
            ),
        ] {
            let doc =
                ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                    .expect("doc");
            let inner = doc
                .document_element()
                .expect("outer")
                .as_node()
                .children()
                .find_map(crate::dom::NodeRef::as_element)
                .expect("inner");
            let captured = BufferedElement::from_xml_element_with_context(
                inner,
                &mut Context::new(Limits::default()),
            )
            .expect("capture inner");
            let first = captured.events().next().expect("start event");
            let mut pairs: Vec<(Option<&str>, &str)> = match first.kind() {
                crate::model::EventKind::StartElement { namespaces, .. } => {
                    namespaces.iter().map(|ns| (ns.prefix, ns.uri)).collect()
                }
                _ => Vec::new(),
            };
            pairs.sort_unstable();
            let want: Vec<(Option<&str>, &str)> =
                expected.iter().map(|&(p, u)| (Some(p), u)).collect();
            assert_eq!(pairs, want);
        }

        // Exact pre-allocation budget check inside element::node_event for an inherited default namespace.
        let doc = ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<outer xmlns='urn:def'><inner/></outer>",
        ))
        .expect("doc");
        let inner = doc
            .document_element()
            .expect("outer")
            .as_node()
            .children()
            .find_map(crate::dom::NodeRef::as_element)
            .expect("inner");
        let exact = mem::size_of::<XmlEvent<'static>>()
            + "inner".len()
            + "urn:def".len()
            + mem::size_of::<NamespaceBinding>()
            + "urn:def".len();
        super::element::node_event(
            inner.as_node(),
            true,
            false,
            &Context::new(Limits::default().with_buffered_bytes(exact)),
            0,
        )
        .expect("exact inherited default namespace budget must succeed");
        let err = super::element::node_event(
            inner.as_node(),
            true,
            false,
            &Context::new(Limits::default().with_buffered_bytes(exact - 1)),
            0,
        )
        .expect_err("one byte under inherited default namespace budget must fail");
        assert!(matches!(
            err,
            Error::LimitExceeded {
                limit: Limit::BufferedBytes,
                ..
            }
        ));
    }
}
