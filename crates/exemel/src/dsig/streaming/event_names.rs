//! Translate only event names, retaining no event text in the session's interner.

use super::event_name_cache::EventNameCache;
use super::profile::{MAX_CONTEXT, MAX_IDS};
use crate::dsig::model::err;
use crate::model::{EventKind, XmlName};
use crate::{
    Atom, Attribute, ExpandedName, Interner, NamespaceBinding, QName, Result, XmlEvent, XmlText,
};
use alloc::vec::Vec;
use core::mem;

const MAX_EVENT_ATTRIBUTES: usize = 4096;

pub(super) enum TranslatedEvent<'a> {
    Borrowed(&'a XmlEvent<'a>),
    Owned(XmlEvent<'a>),
}

impl<'a> TranslatedEvent<'a> {
    pub(super) fn as_raw(&self) -> &XmlEvent<'_> {
        match self {
            Self::Borrowed(event) => event,
            Self::Owned(event) => event,
        }
    }

    pub(super) fn into_owned(self) -> Option<XmlEvent<'a>> {
        match self {
            Self::Borrowed(_) => None,
            Self::Owned(event) => Some(event),
        }
    }
}

fn intern_checked(text: &str, destination: &mut Interner, bytes: &mut usize) -> Result<Atom> {
    if let Some(existing) = destination.get(text) {
        return Ok(existing);
    }
    // #[gamma::skip(expr.increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    let next_bytes = bytes.saturating_add(text.len());
    if next_bytes > MAX_CONTEXT || destination.len() >= MAX_IDS {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming signature interned-name metadata limit exceeded"));
    }
    *bytes = next_bytes;
    Ok(destination.intern(text))
}

/// Translate a public [`crate::model::XmlEvent`] directly into the session's interner while
/// enforcing per-event attribute/namespace and interned-name ceilings before interning any name.
pub(super) fn translate_public<'a>(
    event: &'a crate::model::XmlEvent<'_, '_>,
    destination: &mut Interner,
    bytes: &mut usize,
    cache: &mut EventNameCache,
    namespace_scratch: &mut Vec<NamespaceBinding>,
) -> Result<TranslatedEvent<'a>> {
    if let Some((raw, source)) = event.lending_raw_parts() {
        return Ok(
            match translate_cached(raw, source, destination, bytes, cache, namespace_scratch)? {
                Some(owned) => TranslatedEvent::Owned(owned),
                None => TranslatedEvent::Borrowed(raw),
            },
        );
    }
    let intern_name = |name: XmlName<'_>,
                       destination: &mut Interner,
                       bytes: &mut usize|
     -> Result<(QName, ExpandedName)> {
        let local = intern_checked(name.local, destination, bytes)?;
        let prefix = name
            .prefix
            .map(|value| intern_checked(value, destination, bytes))
            .transpose()?;
        let namespace = name
            .namespace
            .map(|value| intern_checked(value, destination, bytes))
            .transpose()?;
        Ok((QName { prefix, local }, ExpandedName::new(namespace, local)))
    };
    let owned = match event.kind() {
        EventKind::StartDocument { declaration } => XmlEvent::StartDocument {
            declaration: declaration.cloned(),
        },
        EventKind::StartElement {
            name,
            attributes,
            namespaces,
            empty,
        } => {
            if attributes.len() > MAX_EVENT_ATTRIBUTES || namespaces.len() > MAX_EVENT_ATTRIBUTES {
                return Err(
                    crate::Error::resource_limit(crate::Position::START).with_context(
                        "streaming signature attribute or namespace count limit exceeded",
                    ),
                );
            }
            let (name, expanded) = intern_name(name, destination, bytes)?;
            let mut translated_attrs = Vec::with_capacity(attributes.len());
            for attribute in attributes {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                let (attr_name, attr_expanded) = intern_name(attribute.name, destination, bytes)?;
                translated_attrs.push(Attribute {
                    name: attr_name,
                    expanded: attr_expanded,
                    value: XmlText::from(attribute.value),
                });
            }
            let mut translated_ns = mem::take(namespace_scratch);
            translated_ns.clear();
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "translated_ns.push grows as needed; reservation cannot affect translated bindings")]
            translated_ns.reserve(namespaces.len());
            for binding in namespaces {
                let prefix = binding
                    .prefix
                    .map(|value| intern_checked(value, destination, bytes))
                    .transpose()?;
                let uri = intern_checked(binding.uri, destination, bytes)?;
                translated_ns.push(NamespaceBinding { prefix, uri });
            }
            XmlEvent::StartElement {
                name,
                expanded,
                attributes: translated_attrs,
                namespaces: translated_ns,
                empty,
            }
        }
        EventKind::EndElement { name } => {
            let (name, expanded) = intern_name(name, destination, bytes)?;
            XmlEvent::EndElement { name, expanded }
        }
        EventKind::Text(value) => XmlEvent::Text(XmlText::from(value)),
        EventKind::EntityReference(value) => XmlEvent::EntityReference(XmlText::from(value)),
        EventKind::CData(value) => XmlEvent::CData(XmlText::from(value)),
        EventKind::Comment(value) => XmlEvent::Comment(XmlText::from(value)),
        EventKind::ProcessingInstruction { target, data } => XmlEvent::ProcessingInstruction {
            target: XmlText::from(target),
            data: XmlText::from(data),
        },
        EventKind::Doctype(info) => XmlEvent::Doctype(info),
        EventKind::EndDocument => XmlEvent::EndDocument,
    };
    Ok(TranslatedEvent::Owned(owned))
}

pub(super) fn translate_cached<'a>(
    event: &'a XmlEvent<'_>,
    source: &Interner,
    destination: &mut Interner,
    bytes: &mut usize,
    cache: &mut EventNameCache,
    namespace_scratch: &mut Vec<NamespaceBinding>,
) -> Result<Option<XmlEvent<'a>>> {
    cache.begin(source, destination);
    let mut atom = |value: Atom| -> Result<Atom> {
        if value.index() as usize >= source.len() {
            return Err(err("event atom does not belong to its supplied interner"));
        }
        if let Some(existing) = cache.get(value) {
            return Ok(existing);
        }
        let text = source.resolve(value);
        let translated = intern_checked(text, destination, bytes)?;
        cache.insert(value, translated);
        Ok(translated)
    };
    Ok(match event {
        XmlEvent::StartElement {
            name,
            expanded: full,
            attributes,
            namespaces,
            empty,
        } => {
            if attributes.len() > MAX_EVENT_ATTRIBUTES || namespaces.len() > MAX_EVENT_ATTRIBUTES {
                return Err(
                    crate::Error::resource_limit(crate::Position::START).with_context(
                        "streaming signature attribute or namespace count limit exceeded",
                    ),
                );
            }
            Some(XmlEvent::StartElement {
                name: qname(*name, &mut atom)?,
                expanded: expanded(*full, &mut atom)?,
                attributes: attributes
                    .iter()
                    .map(|a| {
                        Ok(Attribute {
                            name: qname(a.name, &mut atom)?,
                            expanded: expanded(a.expanded, &mut atom)?,
                            value: a.value.as_str().into(),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?,
                namespaces: {
                    let mut translated = mem::take(namespace_scratch);
                    translated.clear();
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "translated.push grows as needed; reservation cannot affect translated bindings")]
                    translated.reserve(namespaces.len());
                    for n in namespaces {
                        translated.push(NamespaceBinding {
                            prefix: n.prefix.map(&mut atom).transpose()?,
                            uri: atom(n.uri)?,
                        });
                    }
                    translated
                },
                empty: *empty,
            })
        }

        XmlEvent::EndElement {
            name,
            expanded: full,
        } => Some(XmlEvent::EndElement {
            name: qname(*name, &mut atom)?,
            expanded: expanded(*full, &mut atom)?,
        }),
        _ => None,
    })
}

#[cfg(test)]
fn translate<'a>(
    event: &'a XmlEvent<'_>,
    source: &Interner,
    destination: &mut Interner,
    bytes: &mut usize,
) -> Result<Option<XmlEvent<'a>>> {
    translate_cached(
        event,
        source,
        destination,
        bytes,
        &mut EventNameCache::default(),
        &mut Vec::new(),
    )
}

fn qname(name: QName, atom: &mut impl FnMut(Atom) -> Result<Atom>) -> Result<QName> {
    Ok(QName {
        prefix: name.prefix.map(&mut *atom).transpose()?,
        local: atom(name.local)?,
    })
}

fn expanded(
    name: ExpandedName,
    atom: &mut impl FnMut(Atom) -> Result<Atom>,
) -> Result<ExpandedName> {
    Ok(ExpandedName {
        namespace: name.namespace.map(&mut *atom).transpose()?,
        local: atom(name.local)?,
    })
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use alloc::format;
    use alloc::vec;

    #[test]
    fn a_foreign_prefix_atom_is_rejected_before_translating_an_otherwise_valid_end_tag() {
        let mut source = Interner::new();
        let local = source.intern("root");
        let mut foreign = Interner::new();
        foreign.intern("a");
        foreign.intern("b");
        let prefix = foreign.intern("foreign-prefix");
        let event = XmlEvent::EndElement {
            name: QName {
                prefix: Some(prefix),
                local,
            },
            expanded: ExpandedName::no_namespace(local),
        };
        let error = translate(&event, &source, &mut Interner::new(), &mut 0)
            .expect_err("the prefix must belong to this event's name table");
        assert_eq!(
            error.context(),
            Some("event atom does not belong to its supplied interner")
        );
    }

    #[test]
    fn first_translation_caches_prefixes_and_namespaces_before_their_second_use() {
        let mut source = Interner::new();
        let prefix = source.intern("p");
        let uri = source.intern("urn:new");
        let local = source.intern("new");
        let event = XmlEvent::EndElement {
            name: QName {
                prefix: Some(prefix),
                local,
            },
            expanded: ExpandedName::new(Some(uri), local),
        };
        let mut destination = Interner::new();
        let mut cache = EventNameCache::default();
        let mut bytes = 0;
        translate_cached(
            &event,
            &source,
            &mut destination,
            &mut bytes,
            &mut cache,
            &mut Vec::new(),
        )
        .expect("translated names")
        .expect("end element");
        for atom in [prefix, uri, local] {
            let cached = cache.get(atom).expect("translation cached immediately");
            assert_eq!(destination.resolve(cached), source.resolve(atom));
        }
        assert_eq!(bytes, "purn:newnew".len());
    }

    #[test]
    fn translated_names_cache_both_existing_and_new_atoms() {
        let mut source = Interner::new();
        let mut destination = Interner::new();
        let existing = source.intern("existing");
        let new = source.intern("new");
        destination.intern("existing");
        let mut cache = EventNameCache::default();
        let mut bytes = 0;
        for atom in [existing, new] {
            let event = XmlEvent::EndElement {
                name: QName::local(atom),
                expanded: ExpandedName::new(None, atom),
            };
            let translated = translate_cached(
                &event,
                &source,
                &mut destination,
                &mut bytes,
                &mut cache,
                &mut Vec::new(),
            )
            .unwrap()
            .unwrap();
            let XmlEvent::EndElement { name, .. } = translated else {
                unreachable!()
            };
            assert_eq!(cache.get(atom), Some(name.local));
            assert_eq!(destination.resolve(name.local), source.resolve(atom));
        }
        assert_eq!(bytes, "new".len());
    }

    #[test]
    fn every_translated_start_name_reports_foreign_atoms_without_panicking() {
        let source = Interner::new();
        let mut foreign_names = Interner::new();
        let foreign = foreign_names.intern("foreign");
        assert!(foreign.index() as usize >= source.len());
        for slot in 0..6 {
            let event = XmlEvent::StartElement {
                name: QName {
                    prefix: None,
                    local: if slot == 0 { foreign } else { Atom::XML },
                },
                expanded: ExpandedName::new(None, if slot == 1 { foreign } else { Atom::XML }),
                attributes: vec![Attribute {
                    name: QName::local(Atom::XML),
                    expanded: ExpandedName::new((slot == 2).then_some(foreign), Atom::XML),
                    value: "".into(),
                }],
                namespaces: vec![NamespaceBinding {
                    prefix: (slot == 3).then_some(foreign),
                    uri: if slot == 4 { foreign } else { Atom::EMPTY },
                }],
                empty: true,
            };
            let event = if slot == 5 {
                XmlEvent::EndElement {
                    name: QName::local(Atom::XML),
                    expanded: ExpandedName::new(Some(foreign), Atom::XML),
                }
            } else {
                event
            };
            let error = translate(&event, &source, &mut Interner::new(), &mut 0).unwrap_err();
            assert_eq!(
                error.context(),
                Some("event atom does not belong to its supplied interner")
            );
        }
    }

    fn event(source: &mut Interner, text: &str) -> XmlEvent<'static> {
        let name = source.intern(text);
        XmlEvent::EndElement {
            name: QName::local(name),
            expanded: ExpandedName::new(None, name),
        }
    }

    #[test]
    fn translation_cache_tracks_source_and_destination_identity() {
        let mut first = Interner::new();
        let original = event(&mut first, "original");
        let mut second = Interner::new();
        let replacement = event(&mut second, "replacement");
        assert_eq!(first.len(), second.len());
        let mut destination = Interner::new();
        let mut cache = EventNameCache::default();
        let mut scratch = Vec::new();
        let mut bytes = 0;
        for (event, source, expected) in [
            (&original, &first, "original"),
            (&replacement, &second, "replacement"),
            (&original, &first, "original"),
        ] {
            let translated = translate_cached(
                event,
                source,
                &mut destination,
                &mut bytes,
                &mut cache,
                &mut scratch,
            )
            .unwrap()
            .unwrap();
            let XmlEvent::EndElement { name, .. } = translated else {
                unreachable!()
            };
            assert_eq!(destination.resolve(name.local), expected);
        }
        assert_eq!(bytes, "originalreplacement".len());
        let mut destination = Interner::new();
        bytes = 0;
        let translated = translate_cached(
            &original,
            &first,
            &mut destination,
            &mut bytes,
            &mut cache,
            &mut scratch,
        )
        .unwrap()
        .unwrap();
        let XmlEvent::EndElement { name, .. } = translated else {
            unreachable!()
        };
        assert_eq!(destination.resolve(name.local), "original");
        assert_eq!(bytes, "original".len());
    }

    #[test]
    fn source_atom_bounds_are_checked_before_a_translation_cache_hit() {
        let source = Interner::new();
        let mut other = Interner::new();
        for value in ["one", "two", "three"] {
            other.intern(value);
        }
        let event = event(&mut other, "foreign");
        let XmlEvent::EndElement { name, .. } = &event else {
            unreachable!()
        };
        assert!(name.local.index() as usize >= source.len());
        let mut destination = Interner::new();
        let mut cache = EventNameCache::default();
        cache.begin(&source, &destination);
        cache.insert(name.local, Atom::XML);
        let mut bytes = 0;
        let error = translate_cached(
            &event,
            &source,
            &mut destination,
            &mut bytes,
            &mut cache,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some("event atom does not belong to its supplied interner")
        );
        assert_eq!(bytes, 0);
        assert_eq!(destination.len(), Interner::new().len());
    }

    #[test]
    fn foreign_attribute_names_reject_the_start_element() {
        let source = Interner::new();
        let mut other = Interner::new();
        for value in ["one", "two", "three"] {
            other.intern(value);
        }
        let foreign = other.intern("foreign");
        assert!(foreign.index() as usize >= source.len());
        let event = XmlEvent::StartElement {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::new(None, Atom::XML),
            attributes: vec![Attribute {
                name: QName::local(foreign),
                expanded: ExpandedName::new(None, foreign),
                value: "value".into(),
            }],
            namespaces: Vec::new(),
            empty: true,
        };
        let mut destination = Interner::new();
        let mut bytes = 0;
        let error = translate(&event, &source, &mut destination, &mut bytes).unwrap_err();
        assert_eq!(
            error.context(),
            Some("event atom does not belong to its supplied interner")
        );
        assert_eq!(destination.len(), Interner::new().len());
    }

    #[test]
    fn mismatched_event_interners_fail_without_changing_destination_names() {
        let mut actual_source = Interner::new();
        let event = event(&mut actual_source, "foreign-name");
        let wrong_source = Interner::new();
        let mut destination = Interner::new();
        let before = destination.len();
        let mut bytes = 0;
        let error = translate(&event, &wrong_source, &mut destination, &mut bytes).unwrap_err();
        assert_eq!(
            error.context(),
            Some("event atom does not belong to its supplied interner")
        );
        assert_eq!(destination.len(), before);
        assert_eq!(bytes, 0);
        let translated = translate(&event, &actual_source, &mut destination, &mut bytes).unwrap();
        assert!(matches!(
            translated,
            Some(XmlEvent::EndElement { name, .. })
                if destination.resolve(name.local) == "foreign-name"
        ));
        assert_eq!(bytes, "foreign-name".len());
    }

    #[test]
    fn name_count_includes_builtin_atoms_and_checks_before_insertion() {
        let mut destination = Interner::new();
        let builtins = destination.len();
        assert!(builtins > 0);
        let mut source = Interner::new();
        let mut bytes = 0;
        for index in builtins..65_536 {
            translate(
                &event(&mut source, &format!("n{index}")),
                &source,
                &mut destination,
                &mut bytes,
            )
            .unwrap();
        }
        assert_eq!(destination.len(), 65_536);
        let event = event(&mut source, "last");
        assert_eq!(
            translate(&event, &source, &mut destination, &mut bytes)
                .unwrap_err()
                .context(),
            Some("streaming signature interned-name metadata limit exceeded")
        );
        assert_eq!(destination.len(), 65_536);
        assert!(destination.get("last").is_none());
        // A repeated built-in name at capacity does not consume a new slot.
        let event = event_name_xml();
        translate(&event, &source, &mut destination, &mut bytes).unwrap();
    }

    fn event_name_xml() -> XmlEvent<'static> {
        XmlEvent::EndElement {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::new(None, Atom::XML),
        }
    }

    #[test]
    fn name_bytes_exact_one_over_and_reuse() {
        for extra in [0, 1] {
            let mut source = Interner::new();
            let mut destination = Interner::new();
            let mut bytes = 0;
            let text = "n".repeat(4 * 1024 * 1024 + extra);
            let event = event(&mut source, &text);
            let result = translate(&event, &source, &mut destination, &mut bytes);
            if extra == 0 {
                result.unwrap();
                assert_eq!(bytes, 4 * 1024 * 1024);
                translate(&event, &source, &mut destination, &mut bytes).unwrap();
                assert_eq!(bytes, 4 * 1024 * 1024);
            } else {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("streaming signature interned-name metadata limit exceeded")
                );
                assert!(destination.get(&text).is_none());
            }
        }
    }

    #[test]
    fn translated_event_into_owned_distinguishes_borrowed_and_owned() {
        let raw = XmlEvent::EndDocument;
        assert!(TranslatedEvent::Borrowed(&raw).into_owned().is_none());
        assert!(matches!(
            TranslatedEvent::Owned(XmlEvent::EndDocument).into_owned(),
            Some(XmlEvent::EndDocument)
        ));
    }

    #[test]
    fn translate_public_propagates_lending_and_owned_interning_errors() {
        use crate::stream::adapters::StringEventReader;

        let mut reader = StringEventReader::from_str("<overflow/>");
        let _start_doc = reader.next_event().unwrap().unwrap();
        let lending_start = reader.next_event().unwrap().unwrap();
        assert!(lending_start.lending_raw_parts().is_some());
        let mut destination = Interner::new();
        let mut bytes = MAX_CONTEXT;
        let mut cache = EventNameCache::default();
        let mut scratch = Vec::new();
        assert_eq!(
            translate_public(
                &lending_start,
                &mut destination,
                &mut bytes,
                &mut cache,
                &mut scratch,
            )
            .err()
            .unwrap()
            .context(),
            Some("streaming signature interned-name metadata limit exceeded")
        );

        let owned_start = crate::model::XmlEvent::start_element(XmlName::new("overflow_local"));
        assert_eq!(
            translate_public(
                &owned_start,
                &mut destination,
                &mut bytes,
                &mut cache,
                &mut scratch,
            )
            .err()
            .unwrap()
            .context(),
            Some("streaming signature interned-name metadata limit exceeded")
        );

        destination.intern("existing_el");
        let ns_bindings = [crate::model::NamespaceBinding {
            prefix: None,
            uri: "urn:overflow-uri",
        }];
        let owned_with_ns = crate::model::XmlEvent::start_element(XmlName::new("existing_el"))
            .with_namespaces(&ns_bindings)
            .unwrap();
        assert_eq!(
            translate_public(
                &owned_with_ns,
                &mut destination,
                &mut bytes,
                &mut cache,
                &mut scratch,
            )
            .err()
            .unwrap()
            .context(),
            Some("streaming signature interned-name metadata limit exceeded")
        );

        let owned_end = crate::model::XmlEvent::new(EventKind::EndElement {
            name: XmlName::new("overflow_end"),
        });
        assert_eq!(
            translate_public(
                &owned_end,
                &mut destination,
                &mut bytes,
                &mut cache,
                &mut scratch,
            )
            .err()
            .unwrap()
            .context(),
            Some("streaming signature interned-name metadata limit exceeded")
        );
    }

    #[test]
    fn translate_cached_enforces_exact_attribute_and_namespace_limits() {
        let source = Interner::new();
        let attr = Attribute {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::new(None, Atom::XML),
            value: "v".into(),
        };
        let ns = NamespaceBinding {
            prefix: None,
            uri: Atom::EMPTY,
        };

        let at_attr_limit = XmlEvent::StartElement {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::new(None, Atom::XML),
            attributes: vec![attr; MAX_EVENT_ATTRIBUTES],
            namespaces: Vec::new(),
            empty: true,
        };
        translate(&at_attr_limit, &source, &mut Interner::new(), &mut 0).unwrap();

        let at_ns_limit = XmlEvent::StartElement {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::new(None, Atom::XML),
            attributes: Vec::new(),
            namespaces: vec![ns; MAX_EVENT_ATTRIBUTES],
            empty: true,
        };
        translate(&at_ns_limit, &source, &mut Interner::new(), &mut 0).unwrap();

        let over_ns_limit = XmlEvent::StartElement {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::new(None, Atom::XML),
            attributes: Vec::new(),
            namespaces: vec![ns; MAX_EVENT_ATTRIBUTES + 1],
            empty: true,
        };
        assert_eq!(
            translate(&over_ns_limit, &source, &mut Interner::new(), &mut 0)
                .unwrap_err()
                .context(),
            Some("streaming signature attribute or namespace count limit exceeded")
        );
    }
}
