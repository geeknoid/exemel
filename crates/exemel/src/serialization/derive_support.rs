//! Implementation helpers used by generated XML mappings.

pub mod ordered {
    #[cfg(feature = "dom")]
    pub use super::super::ordered::dom;
    pub use super::super::ordered::{ITEM, check_item, length_error, source, state};
}
pub mod field_events {
    #[cfg(feature = "readwrite-dom")]
    pub use super::super::field_events::finish_header;
    pub use super::super::field_events::{Router, source};
    #[cfg(feature = "dom")]
    pub use super::super::field_events::{present_element, validate_dom_prefixes};
}
pub mod field_routing {
    #[cfg(feature = "readwrite-dom")]
    pub use super::super::field_routing::ToXmlElementFields;
    pub use super::super::field_routing::{
        FieldKind, FieldName, FromXmlEventsFields, ToXmlEventsFields, validate_capture,
        validate_static,
    };
    #[cfg(feature = "dom")]
    pub use super::super::field_routing::{FromXmlElementFields, validate_element};
}
pub mod enum_support {
    #[cfg(feature = "dom")]
    pub use super::super::enum_support::read_with_policy;
    pub use super::super::enum_support::{Either, discard, state_with_policy};
}
pub mod tagged {
    #[cfg(feature = "dom")]
    pub use super::super::tagged::dom;
    pub use super::super::tagged::{late_state, source, state};
}

pub use super::public_events as borrowed_events;

pub(crate) mod events {
    use alloc::{string::String, vec::Vec};
    use core::fmt;

    #[cfg(exemel_seeded_hash)]
    use ahash::{AHashMap as HashMap, AHashSet as HashSet};
    #[cfg(not(exemel_seeded_hash))]
    use alloc::collections::{BTreeMap as HashMap, BTreeSet as HashSet};

    use crate::serialization::{Context, Error};
    use crate::{
        Atom, Attribute, ExpandedName, Interner, NamespaceBinding, QName, XmlEvent, XmlName,
        XmlText,
    };
    use core::mem;

    const LINEAR_DUPLICATE_SCAN: usize = 32;

    pub(crate) use crate::reader::{attribute, matches_name};

    pub(crate) fn nil(event: &XmlEvent<'_>, names: &Interner) -> Result<bool, Error> {
        if let XmlEvent::StartElement { attributes, .. } = event {
            attribute(attributes, names, "nil", Some(super::super::option::XSI))
                .map_or(Ok(false), super::super::option::parse_nil)
        } else {
            Ok(false)
        }
    }

    pub(crate) fn reject_nil(event: &XmlEvent<'_>, names: &Interner) -> Result<(), Error> {
        if nil(event, names)? {
            Err(Error::mapping("null is not allowed for a required value"))
        } else {
            Ok(())
        }
    }

    /// The name and attributes of a start tag.
    pub(crate) fn start_tag<'e, 'a>(
        event: &'e XmlEvent<'a>,
    ) -> Option<(QName, ExpandedName, &'e [Attribute<'a>])> {
        match event {
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                ..
            } => Some((*name, *expanded, attributes)),
            _ => None,
        }
    }

    /// The parts of a start tag that a source rewrites.
    pub(crate) struct StartTagMut<'e, 'a> {
        pub(crate) name: &'e mut QName,
        pub(crate) expanded: &'e mut ExpandedName,
        pub(crate) attributes: &'e mut Vec<Attribute<'a>>,
        pub(crate) namespaces: &'e mut Vec<NamespaceBinding>,
    }

    pub(crate) fn start_tag_mut<'e, 'a>(
        event: &'e mut XmlEvent<'a>,
    ) -> Option<StartTagMut<'e, 'a>> {
        match event {
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                ..
            } => Some(StartTagMut {
                name,
                expanded,
                attributes,
                namespaces,
            }),
            _ => None,
        }
    }

    pub(crate) fn format(value: &impl fmt::Display, context: &Context) -> Result<String, Error> {
        let mut out = String::new();
        context.format(value, &mut out)?;
        Ok(out)
    }

    pub(crate) fn text(
        value: &impl fmt::Display,
        buffer: &mut String,
        context: &Context,
    ) -> Result<XmlEvent<'static>, Error> {
        context.format(value, buffer)?;
        Ok(XmlEvent::Text(XmlText::from(mem::take(buffer))))
    }

    pub(crate) fn start_parts(
        name: XmlName<'_>,
        attrs: Vec<(XmlName<'_>, String)>,
        names: &mut Interner,
    ) -> Result<
        (
            QName,
            ExpandedName,
            Vec<Attribute<'static>>,
            Vec<NamespaceBinding>,
        ),
        Error,
    > {
        let (lexical, expanded) = intern_name(name, names)?;
        let root_uri =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "intern_name on the preceding line already interned any Some namespace, and the empty fallback is the predefined Atom::EMPTY.")]
            names.try_intern(name.namespace.unwrap_or(""))?;
        let mut namespaces = Vec::new();
        namespaces.push(NamespaceBinding {
            prefix: lexical.prefix,
            uri: root_uri,
        });
        let use_hash =
            // #[gamma::skip(relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "The linear scan and hash table enforce identical duplicate-attribute and prefix-conflict semantics across every attribute count.")]
            attrs.len() > LINEAR_DUPLICATE_SCAN;
        let mut seen_attrs: Option<HashSet<ExpandedName>> = use_hash.then(HashSet::new);
        let mut seen_ns: Option<HashMap<Option<Atom>, Atom>> = use_hash.then(|| {
            let mut map = HashMap::new();
            map.insert(lexical.prefix, root_uri);
            map
        });
        let mut attributes: Vec<Attribute<'static>> = Vec::with_capacity(attrs.len());
        for (attr, value) in attrs {
            validate_attribute_name(attr)?;
            if !value.chars().all(crate::chars::is_xml_char_10) {
                return Err(Error::mapping("invalid XML attribute"));
            }
            if attr.namespace.is_some() && attr.prefix.is_none() {
                return Err(Error::mapping("namespaced attribute requires a prefix"));
            }
            let (lexical, expanded) = intern_name(attr, names)?;
            let duplicate = match &mut seen_attrs {
                Some(set) => !set.insert(expanded),
                None => attributes.iter().any(|attr| attr.expanded == expanded),
            };
            if duplicate {
                return Err(Error::mapping("duplicate attribute"));
            }
            if let Some(uri) = expanded.namespace {
                match &mut seen_ns {
                    Some(map) => {
                        if let Some(&existing) = map.get(&lexical.prefix) {
                            if existing != uri {
                                return Err(Error::mapping("conflicting namespace prefix"));
                            }
                        } else {
                            map.insert(lexical.prefix, uri);
                            namespaces.push(NamespaceBinding {
                                prefix: lexical.prefix,
                                uri,
                            });
                        }
                    }
                    None => {
                        if let Some(binding) = namespaces
                            .iter()
                            .find(|binding| binding.prefix == lexical.prefix)
                        {
                            if binding.uri != uri {
                                return Err(Error::mapping("conflicting namespace prefix"));
                            }
                        } else {
                            namespaces.push(NamespaceBinding {
                                prefix: lexical.prefix,
                                uri,
                            });
                        }
                    }
                }
            }
            attributes.push(Attribute {
                name: lexical,
                expanded,
                value: XmlText::from(value),
            });
        }
        Ok((lexical, expanded, attributes, namespaces))
    }

    pub(crate) fn start(
        name: XmlName<'_>,
        attrs: Vec<(XmlName<'_>, String)>,
        names: &mut Interner,
    ) -> Result<XmlEvent<'static>, Error> {
        let (name, expanded, attributes, namespaces) = start_parts(name, attrs, names)?;
        Ok(XmlEvent::StartElement {
            name,
            expanded,
            attributes,
            namespaces,
            empty: false,
        })
    }

    pub(crate) fn end(name: XmlName<'_>, names: &mut Interner) -> Result<XmlEvent<'static>, Error> {
        let (name, expanded) = intern_name(name, names)?;
        Ok(XmlEvent::EndElement { name, expanded })
    }

    pub(crate) fn intern_name(
        name: XmlName<'_>,
        names: &mut Interner,
    ) -> Result<(QName, ExpandedName), Error> {
        validate_name(name)?;
        let local = names.try_intern(name.local)?;
        let prefix = name
            .prefix
            .map(|prefix| names.try_intern(prefix))
            .transpose()?;
        Ok((
            QName { prefix, local },
            ExpandedName::new(
                name.namespace
                    .map(|uri| names.try_intern(uri))
                    .transpose()?,
                local,
            ),
        ))
    }

    pub(crate) fn validate_name(name: XmlName<'_>) -> Result<(), Error> {
        if !crate::chars::is_ncname(name.local)
            || name
                .prefix
                .is_some_and(|p| !crate::chars::is_ncname(p) || name.namespace.is_none())
            || name.namespace == Some("")
            || name.prefix == Some("xmlns")
            || name.namespace == Some(crate::XMLNS_NS_URI)
            || name
                .namespace
                .is_some_and(|uri| !uri.chars().all(crate::chars::is_xml_char_10))
            || ((name.prefix == Some("xml")) != (name.namespace == Some(crate::XML_NS_URI)))
        {
            return Err(Error::mapping("invalid XML mapping name"));
        }
        Ok(())
    }

    pub(crate) fn validate_attribute_name(name: XmlName<'_>) -> Result<(), Error> {
        validate_name(name)?;
        if name.local == "xmlns" && name.prefix.is_none() {
            return Err(Error::mapping("invalid XML attribute"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod mutation_regressions {
    use super::events;
    use crate::{Interner, XmlEvent, XmlName};
    use alloc::{
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    #[test]
    fn generated_headers_validate_attribute_values_names_and_prefix_bindings() {
        let mut names = Interner::new();
        let event = events::start(XmlName::new("v"), Vec::new(), &mut names).expect("valid root");
        assert!(matches!(event, XmlEvent::StartElement { empty: false, .. }));
        let attribute = XmlName {
            local: "xmlns",
            prefix: Some("p"),
            namespace: Some("urn:p"),
        };
        events::start(
            XmlName::new("v"),
            vec![(attribute, String::from("value"))],
            &mut names,
        )
        .expect("prefixed local xmlns is an ordinary attribute");
        assert_eq!(
            events::start(
                XmlName::new("v"),
                vec![(XmlName::new("a"), String::from("\0"))],
                &mut names
            )
            .expect_err("illegal attribute character")
            .to_string(),
            "invalid XML attribute"
        );
        let element = XmlName {
            local: "v",
            prefix: Some("p"),
            namespace: Some("urn:element"),
        };
        let attribute = XmlName {
            local: "a",
            prefix: Some("p"),
            namespace: Some("urn:attribute"),
        };
        assert_eq!(
            events::start(
                element,
                vec![(attribute, String::from("value"))],
                &mut names
            )
            .expect_err("conflicting prefix")
            .to_string(),
            "conflicting namespace prefix"
        );
        for name in [
            XmlName {
                local: "a",
                prefix: Some("p"),
                namespace: None,
            },
            XmlName::new("not:a:local"),
        ] {
            events::start(
                XmlName::new("v"),
                vec![(name, String::from("value"))],
                &mut names,
            )
            .expect_err("invalid attribute");
            assert_eq!(
                events::validate_name(name)
                    .expect_err("invalid name")
                    .to_string(),
                "invalid XML mapping name"
            );
        }

        // More than LINEAR_DUPLICATE_SCAN (32) attributes exercises the hashed namespace map,
        // which must still detect conflicts with the root element's own prefix binding.
        let extra_names: Vec<String> = (0..33).map(|i| alloc::format!("a{i}")).collect();
        let mut many_attrs: Vec<(XmlName<'_>, String)> = extra_names
            .iter()
            .map(|local| (XmlName::new(local), String::from("1")))
            .collect();
        many_attrs.push((
            XmlName {
                local: "conflict",
                prefix: Some("p"),
                namespace: Some("urn:attribute"),
            },
            String::from("2"),
        ));
        assert_eq!(
            events::start(element, many_attrs, &mut names)
                .expect_err("hashed path must detect root prefix conflict")
                .to_string(),
            "conflicting namespace prefix"
        );
    }
}

#[cfg(feature = "dom")]
pub mod dom {
    use alloc::{borrow::Cow, string::String};

    use crate::NodeKind;
    use crate::dom::{ElementRef, Navigator, NodeRef};
    use crate::serialization::{Context, Error, Limit};

    #[cfg(feature = "readwrite-dom")]
    pub use crate::dom::derive_support::parse_document;
    pub use crate::dom::derive_support::{esc_attr, find_attr, is_expanded_name, write_name};

    fn nil<S: Navigator + ?Sized>(elem: ElementRef<'_, S>) -> Result<bool, Error> {
        let value = elem
            .attribute_ns(Some(super::super::option::XSI), "nil")
            .map_or(Ok(false), |value| super::super::option::parse_nil(&value))?;
        if value
            && elem.as_node().children().any(|node| {
                !(matches!(
                    node.kind(),
                    NodeKind::Comment | NodeKind::ProcessingInstruction
                ) || matches!(node.kind(), NodeKind::Text | NodeKind::CData)
                    && node.string_value().is_empty())
            })
        {
            return Err(Error::mapping("null element contains value content"));
        }
        Ok(value)
    }

    pub fn nil_with_context<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        context: &Context,
    ) -> Result<bool, Error> {
        if let Some(value) = elem.attribute_ns(Some(super::super::option::XSI), "nil") {
            context.limits().check(Limit::ScalarBytes, value.len())?;
        }
        nil(elem)
    }

    pub fn reject_nil_with_context<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        context: &Context,
    ) -> Result<(), Error> {
        if nil_with_context(elem, context)? {
            Err(Error::mapping("null is not allowed for a required value"))
        } else {
            Ok(())
        }
    }

    #[must_use]
    pub fn missing_field(name: &str) -> Error {
        Error::MissingField(String::from(name))
    }

    #[must_use]
    pub fn duplicate_field(name: &str) -> Error {
        Error::DuplicateField(String::from(name))
    }

    #[must_use]
    pub fn error_for_node<S: Navigator + ?Sized>(prefix: &str, node: NodeRef<'_, S>) -> Error {
        Error::UnknownField(crate::dom::derive_support::error_for_node(prefix, node))
    }

    fn append_text<'a, S: Navigator + ?Sized + 'a>(
        result: &mut Cow<'a, str>,
        node: NodeRef<'a, S>,
        context: &Context,
    ) -> Result<(), Error> {
        if matches!(node.kind(), NodeKind::Text | NodeKind::CData) {
            let part = node.string_value();
            let next = context
                .limits()
                .add_scalar_bytes(result.len(), part.len())?;
            if result.is_empty() {
                *result = part;
            } else if let Cow::Borrowed(first) = result {
                let mut joined = String::with_capacity(next);
                joined.push_str(first);
                joined.push_str(&part);
                *result = Cow::Owned(joined);
            } else {
                result.to_mut().push_str(&part);
            }
        }
        Ok(())
    }

    /// Collect bounded descendant text after the caller has entered this element.
    pub fn string_value_cow<'a, S: Navigator + ?Sized>(
        elem: ElementRef<'a, S>,
        context: &Context,
    ) -> Result<Cow<'a, str>, Error> {
        let root = elem.as_node();
        let mut next = root.first_child();
        let mut depth = context.depth();
        let mut result = Cow::Borrowed("");
        while let Some(node) = next {
            if node.kind() == NodeKind::Element {
                depth = depth.saturating_add(1);
                context.limits().check(Limit::Depth, depth)?;
            }
            append_text(&mut result, node, context)?;
            next = node.first_child();
            if next.is_none() {
                let mut cursor = node;
                loop {
                    if cursor.kind() == NodeKind::Element {
                        depth -= 1;
                    }
                    if let Some(sibling) = cursor.next_sibling() {
                        next = Some(sibling);
                        break;
                    }
                    match cursor.parent() {
                        Some(parent) if parent != root => cursor = parent,
                        _ => break,
                    }
                }
            }
        }
        Ok(result)
    }

    pub fn direct_text_cow<'a, S: Navigator + ?Sized>(
        elem: ElementRef<'a, S>,
        context: &Context,
    ) -> Result<Cow<'a, str>, Error> {
        let mut result = Cow::Borrowed("");
        for node in elem.as_node().children() {
            append_text(&mut result, node, context)?;
        }
        Ok(result)
    }
}
