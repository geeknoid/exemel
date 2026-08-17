use super::field_routing::{
    FieldKind, FieldName, FromXmlEventsFields, ToXmlEventsFields, collision,
};
use core::mem;

#[cfg(exemel_seeded_hash)]
use ahash::AHashSet as HashSet;
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeSet as HashSet;

use super::{Context, ElementState, Error, EventSource, Limit, OwnedName};
use crate::{Interner, XmlEvent, XmlName};
use alloc::{string::String, vec::Vec};

const LINEAR_DUPLICATE_SCAN: usize = 32;

enum SeenAttributes<'a> {
    Linear(Vec<(Option<&'a str>, &'a str)>),
    Hashed(HashSet<(Option<&'a str>, &'a str)>),
}

impl<'a> SeenAttributes<'a> {
    fn new() -> Self {
        Self::Linear(Vec::new())
    }

    fn insert(&mut self, name: XmlName<'a>) -> bool {
        let key = (name.namespace, name.local);
        match self {
            Self::Linear(entries) => {
                if entries.contains(&key) {
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the returned literal.")]
                    return false;
                }
                if
                // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.lt_to_gt, relational.lt_to_le, tag = "equivalent", reason = "Linear and Hashed implement the same duplicate-attribute set semantics; LINEAR_DUPLICATE_SCAN only selects the crossover threshold.")]
                entries.len() < LINEAR_DUPLICATE_SCAN {
                    entries.push(key);
                    return true;
                }
                let mut set: HashSet<_> = entries.iter().copied().collect();
                set.insert(key);
                *self = Self::Hashed(set);
                true
            }
            Self::Hashed(set) => set.insert(key),
        }
    }
}

/// The attributes of an element that no named or flattened field reads.
///
/// Use it on a derived struct field with `#[xml(catch_all = "attributes")]`.
/// Input stores each unknown attribute as its name and value, in document order.
/// Output writes the stored attributes back on the element.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "derive")] {
/// use exemel::serialization::{FromXmlEvents, UnknownAttributes};
///
/// #[derive(FromXmlEvents)]
/// # #[xml(crate = "exemel")]
/// struct Link {
///     #[xml(attribute)]
///     href: String,
///     #[xml(catch_all = "attributes")]
///     extra: UnknownAttributes,
/// }
///
/// let link = Link::from_xml_str(r#"<link href="/next" rel="next" xmlns:x="urn:x" x:id="7"/>"#)?;
/// assert_eq!(link.href, "/next");
/// let extra: Vec<_> = link
///     .extra
///     .0
///     .iter()
///     .map(|(name, value)| (name.as_name().local, name.as_name().namespace, value.as_str()))
///     .collect();
/// assert_eq!(extra, [("rel", None, "next"), ("id", Some("urn:x"), "7")]);
/// # }
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct UnknownAttributes(pub Vec<(OwnedName, String)>);

wrapper_conversions!(UnknownAttributes, Vec<(OwnedName, String)>);
wrapper_collection!([] UnknownAttributes, Vec<(OwnedName, String)>, 0);

impl UnknownAttributes {
    /// Creates an empty capture.
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }
    /// Recovers the captured attributes.
    #[must_use]
    pub fn into_inner(self) -> Vec<(OwnedName, String)> {
        self.0
    }
}

fn attribute_cost(name: XmlName<'_>, value: &str) -> usize {
    mem::size_of::<(OwnedName, String)>()
        .saturating_add(name.local.len())
        .saturating_add(name.namespace.map_or(0, str::len))
        .saturating_add(name.prefix.map_or(0, str::len))
        .saturating_add(value.len())
}

#[cfg(test)]
fn add_attribute(
    value: &mut UnknownAttributes,
    bytes: &mut usize,
    name: XmlName<'_>,
    text: &str,
    context: &Context,
) -> Result<(), Error> {
    let existing: Vec<_> = value
        .0
        .iter()
        .map(|(previous, _)| previous.clone())
        .collect();
    let mut seen = SeenAttributes::new();
    for previous in &existing {
        seen.insert(previous.as_name());
    }
    add_attribute_with_seen(value, &mut seen, bytes, name, text, context)
}

fn add_attribute_with_seen<'a>(
    value: &mut UnknownAttributes,
    seen: &mut SeenAttributes<'a>,
    bytes: &mut usize,
    name: XmlName<'a>,
    text: &str,
    context: &Context,
) -> Result<(), Error> {
    context.collection_entries(value.0.len().saturating_add(1))?;
    context.limits().check(Limit::ScalarBytes, text.len())?;
    let total = bytes.saturating_add(attribute_cost(name, text));
    context.limits().check(Limit::BufferedBytes, total)?;
    if !seen.insert(name) {
        return Err(Error::mapping("duplicate captured attribute"));
    }
    value.0.push((OwnedName::new(name), String::from(text)));
    *bytes = total;
    Ok(())
}

impl FromXmlEventsFields for UnknownAttributes {
    const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Attribute)];
    fn fields_state() -> impl ElementState<Self> {
        let mut value = Self::default();
        let mut started = false;
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            if !started {
                let XmlEvent::StartElement { attributes, .. } = event else {
                    return Err(Error::mapping("expected capture root"));
                };
                let mut bytes = 0;
                let mut seen = SeenAttributes::new();
                for attr in attributes {
                    let name = XmlName {
                        local: names.resolve(attr.expanded.local),
                        namespace: attr.expanded.namespace.map(|uri| names.resolve(uri)),
                        prefix: attr.name.prefix.map(|prefix| names.resolve(prefix)),
                    };
                    add_attribute_with_seen(
                        &mut value,
                        &mut seen,
                        &mut bytes,
                        name,
                        attr.value.as_str(),
                        context,
                    )?;
                }
                started = true;
                Ok(None)
            } else if matches!(event, XmlEvent::EndElement { .. }) {
                Ok(Some(mem::take(&mut value)))
            } else {
                Err(Error::mapping("attribute capture received child content"))
            }
        }
    }
}

impl ToXmlEventsFields for UnknownAttributes {
    const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Attribute)];
    fn validate_fields(&self, names: &[FieldName]) -> Result<(), Error> {
        let mut seen = SeenAttributes::new();
        for (name, _) in &self.0 {
            let xml_name = name.as_name();
            collision(names, FieldKind::Attribute, xml_name)?;
            if !seen.insert(xml_name) {
                return Err(Error::mapping("duplicate captured attribute"));
            }
        }
        Ok(())
    }
    fn fields_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut stage = 0;
        move |names: &mut Interner, _: &mut String, context: &mut Context| match stage {
            0 => {
                stage = 1;
                let mut attributes = Vec::new();
                for (index, (name, value)) in self.0.iter().enumerate() {
                    context.collection_entries(index.saturating_add(1))?;
                    context.limits().check(Limit::ScalarBytes, value.len())?;
                    attributes.push((name.as_name(), value.clone()));
                }
                super::derive_support::events::start(name, attributes, names).map(Some)
            }
            1 => {
                stage =
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Stages two and three both match only the terminal catch-all branch and return None forever.")]
                    2;
                super::derive_support::events::end(name, names).map(Some)
            }
            _ => Ok(None),
        }
    }
}

#[cfg(feature = "dom")]
mod dom {
    use super::super::field_routing::reserved;
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::derive_support::field_routing::FromXmlElementFields;
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::ElementMut,
        crate::serialization::derive_support::field_routing::ToXmlElementFields,
    };

    impl FromXmlElementFields for UnknownAttributes {
        const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Attribute)];
        fn read_fields<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
            names: &[FieldName],
        ) -> Result<Self, Error> {
            let mut value = Self::default();
            let mut bytes = 0;
            let mut seen = SeenAttributes::new();
            for attr in elem.attributes() {
                let name = XmlName {
                    local: attr.local_name(),
                    namespace: attr.namespace_uri(),
                    prefix: attr.qname().prefix,
                };
                if !reserved(names, FieldKind::Attribute, name) {
                    add_attribute_with_seen(
                        &mut value,
                        &mut seen,
                        &mut bytes,
                        name,
                        &attr.value(),
                        context,
                    )?;
                }
            }
            Ok(value)
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl ToXmlElementFields for UnknownAttributes {
        const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Attribute)];
        fn validate_fields(&self, names: &[FieldName]) -> Result<(), Error> {
            ToXmlEventsFields::validate_fields(self, names)
        }
        fn write_attributes(&self, out: &mut String, context: &mut Context) -> Result<(), Error> {
            use crate::serialization::derive_support::dom::{esc_attr, write_name};
            for (index, (name, value)) in self.0.iter().enumerate() {
                context.collection_entries(index.saturating_add(1))?;
                let name = name.as_name();
                crate::serialization::derive_support::events::validate_attribute_name(name)?;
                if let Some(namespace) = name.namespace {
                    let prefix = name.prefix.ok_or_else(|| {
                        Error::mapping("captured namespaced attribute requires a prefix")
                    })?;
                    out.push_str(" xmlns:");
                    out.push_str(prefix);
                    out.push_str("=\"");
                    esc_attr(namespace, out);
                    out.push('"');
                }
                out.push(' ');
                write_name(name.local, name.prefix, out);
                out.push_str("=\"");
                context.write_attribute(value, out)?;
                out.push('"');
            }
            Ok(())
        }
        fn write_content(&self, _: &mut String, _: &mut Context) -> Result<(), Error> {
            Ok(())
        }
        fn append_attributes(
            &self,
            elem: &mut ElementMut<'_>,
            context: &mut Context,
        ) -> Result<(), Error> {
            for (index, (name, value)) in self.0.iter().enumerate() {
                context.collection_entries(index.saturating_add(1))?;
                context.limits().check(Limit::ScalarBytes, value.len())?;
                let name = name.as_name();
                crate::serialization::derive_support::events::validate_attribute_name(name)?;
                if !value.chars().all(crate::chars::is_xml_char_10) {
                    return Err(Error::mapping("invalid XML attribute"));
                }
                if name.namespace.is_some() && name.prefix.is_none() {
                    return Err(Error::mapping(
                        "captured namespaced attribute requires a prefix",
                    ));
                }
                elem.set_attribute_ns(name.namespace, name.prefix, name.local, value)?;
            }
            Ok(())
        }
        fn append_content(&self, _: &mut ElementMut<'_>, _: &mut Context) -> Result<(), Error> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serialization::{Limits, event_source::NativeSource as _};
    use alloc::vec;

    #[test]
    fn dec10_unqualified_attributes_fit_the_exact_retained_name_budget() {
        let name = XmlName::new("a");
        let maximum = mem::size_of::<(OwnedName, String)>() + 2;
        let context = Context::new(Limits::default().with_buffered_bytes(maximum));
        let mut attributes = UnknownAttributes::default();
        let mut bytes = 0;
        add_attribute(&mut attributes, &mut bytes, name, "x", &context)
            .expect("absent namespace and prefix contribute no bytes");
        assert_eq!(attributes.0[0].0.as_name(), name);
        assert_eq!(attributes.0[0].1, "x");
    }

    #[test]
    fn dec10_captured_attributes_with_the_same_local_name_can_have_different_namespaces() {
        let mut attributes = UnknownAttributes::default();
        let mut bytes = 0;
        let context = Context::new(Limits::default());
        for uri in ["urn:a", "urn:b"] {
            add_attribute(
                &mut attributes,
                &mut bytes,
                XmlName {
                    local: "a",
                    prefix: Some("p"),
                    namespace: Some(uri),
                },
                uri,
                &context,
            )
            .expect("different expanded name");
        }
        assert_eq!(attributes.0.len(), 2);
        assert_eq!(attributes.0[0].1, "urn:a");
        assert_eq!(attributes.0[1].1, "urn:b");
    }

    #[test]
    fn campaign_attribute_capture_charges_exact_storage_names_text_and_entry_counts() {
        let name = XmlName {
            local: "leaf",
            prefix: Some("p"),
            namespace: Some("urn:p"),
        };
        let cost = mem::size_of::<(OwnedName, String)>() + 4 + 1 + 5 + 3;
        assert_eq!(attribute_cost(name, "abc"), cost);
        for (entries, scalar, budget, succeeds) in [
            (1, 3, cost, true),
            (0, 3, cost, false),
            (1, 2, cost, false),
            (1, 3, cost - 1, false),
        ] {
            let context = Context::new(
                Limits::default()
                    .with_collection_entries(entries)
                    .with_scalar_bytes(scalar)
                    .with_buffered_bytes(budget),
            );
            let mut value = UnknownAttributes::default();
            let mut bytes = 0;
            assert_eq!(
                add_attribute(&mut value, &mut bytes, name, "abc", &context).is_ok(),
                succeeds
            );
            assert_eq!(value.0.len(), usize::from(succeeds));
            assert_eq!(bytes, if succeeds { cost } else { 0 });
        }
        let context = Context::new(Limits::default().with_buffered_bytes(2 * cost));
        let mut value = UnknownAttributes::default();
        let mut bytes = 0;
        add_attribute(&mut value, &mut bytes, name, "abc", &context).expect("first");
        add_attribute(
            &mut value,
            &mut bytes,
            XmlName {
                local: "next",
                ..name
            },
            "abc",
            &context,
        )
        .expect("exact accumulated budget");
        assert_eq!(bytes, 2 * cost);
    }

    #[test]
    fn campaign_attribute_sources_enforce_entry_and_scalar_budgets_at_the_boundary() {
        let value = UnknownAttributes(vec![(
            OwnedName::new(XmlName::new("id")),
            String::from("abc"),
        )]);
        for (entries, scalar, succeeds) in [(0, 3, false), (1, 2, false), (1, 3, true)] {
            let mut source = value.fields_source(XmlName::new("v"));
            let mut names = Interner::new();
            let mut text = String::new();
            let mut context = Context::new(
                Limits::default()
                    .with_collection_entries(entries)
                    .with_scalar_bytes(scalar),
            );
            assert_eq!(
                source.next(&mut names, &mut text, &mut context).is_ok(),
                succeeds
            );
        }
    }

    #[test]
    fn campaign_capture_state_starts_with_no_retained_attribute_bytes() {
        use crate::serialization::element_state::NativeState as _;
        let name = XmlName::new("id");
        let cost = attribute_cost(name, "abc");
        let mut names = Interner::new();
        let root = super::super::derive_support::events::start(
            XmlName::new("v"),
            vec![(name, String::from("abc"))],
            &mut names,
        )
        .expect("attribute");
        let mut state = UnknownAttributes::fields_state();
        state
            .push(
                &root,
                &names,
                &mut Context::new(Limits::default().with_buffered_bytes(cost)),
            )
            .expect("exact attribute budget starts at zero");
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn campaign_dom_capture_starts_with_no_retained_attribute_or_child_bytes() {
        use crate::serialization::UnknownChildren;
        use crate::serialization::field_routing::FromXmlElementFields as _;
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<v id='abc'><a/></v>"),
        )
        .expect("document");
        let root = document.document_element().expect("root");
        let attributes = UnknownAttributes::read_fields(
            root,
            &mut Context::new(
                Limits::default().with_buffered_bytes(attribute_cost(XmlName::new("id"), "abc")),
            ),
            &[],
        )
        .expect("exact attribute budget");
        assert_eq!(attributes.0.len(), 1);
        let children =
            UnknownChildren::read_fields(root, &mut Context::new(Limits::default()), &[])
                .expect("child baseline");
        let cost = children.0[0].buffered_bytes();
        let children = UnknownChildren::read_fields(
            root,
            &mut Context::new(Limits::default().with_buffered_bytes(cost)),
            &[],
        )
        .expect("exact child budget");
        assert_eq!(children.0.len(), 1);
    }

    #[test]
    fn seen_attributes_records_the_threshold_crossing_entry_in_the_hashed_set() {
        let names: Vec<String> = (0..=LINEAR_DUPLICATE_SCAN)
            .map(|i| alloc::format!("a{i}"))
            .collect();
        let mut seen = SeenAttributes::new();
        for local in &names {
            assert!(seen.insert(XmlName::new(local)));
        }
        assert!(
            !seen.insert(XmlName::new(&names[LINEAR_DUPLICATE_SCAN])),
            "entry inserted during transition to Hashed must be detected as a duplicate"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn append_attributes_rejects_forbidden_values_and_unprefixed_namespaced_attributes() {
        use crate::serialization::derive_support::field_routing::ToXmlElementFields as _;
        use alloc::string::ToString;

        let mut doc = crate::dom::Document::new().expect("doc");
        let mut root = doc.append_element("root").expect("root");
        let invalid_value = UnknownAttributes(vec![(
            OwnedName::new(XmlName::new("a")),
            String::from("\0"),
        )]);
        assert_eq!(
            invalid_value
                .append_attributes(&mut root, &mut Context::new(Limits::default()))
                .expect_err("NUL attribute value must fail")
                .to_string(),
            "invalid XML attribute"
        );

        let missing_prefix = UnknownAttributes(vec![(
            OwnedName::new(XmlName {
                local: "a",
                namespace: Some("urn:a"),
                prefix: None,
            }),
            String::from("1"),
        )]);
        assert_eq!(
            missing_prefix
                .append_attributes(&mut root, &mut Context::new(Limits::default()))
                .expect_err("unprefixed namespaced attribute must fail")
                .to_string(),
            "captured namespaced attribute requires a prefix"
        );
    }
}
