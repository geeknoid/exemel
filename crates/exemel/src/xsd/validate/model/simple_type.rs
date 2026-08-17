use super::super::built_in::BuiltIn;
use core::fmt;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::ops::Deref;

/// A simple type: a variety (atomic / list / union) with restriction facets.
#[derive(Clone, Debug)]
pub(crate) struct SimpleType {
    pub(crate) variety: SimpleVariety,
    pub(crate) facets: Facets,
    /// Whether this type is (or derives from) `xs:ID`/`xs:IDREF`/`xs:IDREFS`, which `BuiltIn` folds
    /// into `NCName` — tracked separately to enforce document-wide ID uniqueness and IDREF
    /// referential integrity (XSTS saxonData/Id, idIDREF).
    pub(in crate::xsd::validate) id_kind: IdKind,
    /// Expanded name of the nearest named base type restricted by this simple type (following any
    /// nested inline `<xs:simpleType>` restrictions), for derivation checks on inline simple types.
    pub(in crate::xsd::validate) base: Option<CompactString>,
}

/// Whether a simple type participates in XML ID/IDREF identity: a unique `xs:ID`, a single
/// `xs:IDREF`, or a whitespace-separated `xs:IDREFS` list of references.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub(in crate::xsd::validate) enum IdKind {
    #[default]
    None,
    Id,
    IdRef,
    IdRefs,
    /// A list whose items are `xs:ID` (e.g. `<xs:list itemType="xs:ID"/>`): each token is an ID.
    Ids,
    /// `xs:ENTITY`: the value must be a declared unparsed (`NDATA`) entity.
    Entity,
    /// `xs:ENTITIES` (or a list of `xs:ENTITY`): each token must be a declared unparsed entity.
    Entities,
}

impl SimpleType {
    pub(in crate::xsd::validate) fn atomic(base: BuiltIn) -> Self {
        Self {
            variety: SimpleVariety::Atomic(base),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        }
    }

    /// The built-in of an atomic type, or `None` for a list or union.
    pub(in crate::xsd::validate) const fn atomic_base(&self) -> Option<BuiltIn> {
        match &self.variety {
            SimpleVariety::Atomic(base) => Some(*base),
            _ => None,
        }
    }
}

/// The variety of a simple type.
#[derive(Clone, Debug)]
pub(crate) enum SimpleVariety {
    /// An atomic built-in (possibly restricted by facets).
    Atomic(BuiltIn),
    /// A whitespace-separated list whose items each have `item` type.
    List(Box<SimpleRef>),
    /// A value valid against any one of the member types.
    Union(Vec<SimpleRef>),
}

/// Restriction facets on a simple type.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facets {
    pub(in crate::xsd::validate) enumeration: Vec<super::EnumerationValue>,
    pub(crate) patterns: Vec<Vec<super::super::regex::Regex>>,
    pub(crate) length: Option<usize>,
    pub(crate) min_length: Option<usize>,
    pub(crate) max_length: Option<usize>,
    pub(crate) min_inclusive: Option<CompactString>,
    pub(crate) max_inclusive: Option<CompactString>,
    pub(crate) min_exclusive: Option<CompactString>,
    pub(crate) max_exclusive: Option<CompactString>,
    pub(in crate::xsd::validate) prepared_bounds: [Option<Arc<super::super::check::BigDecimal>>; 4],
    pub(in crate::xsd::validate) prepared_ordered_range:
        Option<Arc<super::super::check::PreparedOrderedRange>>,
    pub(crate) total_digits: Option<usize>,
    pub(crate) fraction_digits: Option<usize>,
    pub(crate) white_space: Option<WhiteSpace>,
    pub(in crate::xsd::validate) explicit_timezone: Option<ExplicitTimezone>,
    pub(in crate::xsd::validate) assertions: Vec<Assertion>,
}

impl Facets {
    pub(in crate::xsd::validate) fn prepare_bounds(&mut self) {
        self.prepared_ordered_range = None;
        self.prepared_bounds = [
            &self.min_inclusive,
            &self.max_inclusive,
            &self.min_exclusive,
            &self.max_exclusive,
        ]
        .map(|bound| {
            bound
                .as_deref()
                .and_then(super::super::check::BigDecimal::parse)
                .map(Arc::new)
        });
    }

    pub(in crate::xsd::validate) fn prepare_ordered_range(&mut self, base: BuiltIn) {
        if
        // #[gamma::skip(cond.always_true, tag="equivalent", reason="For decimal-family values prepared_bounds caches BigDecimal::parse of the unchanged bound strings. check_range reparses those exact immutable strings on a missing entry and charges no work for parsing, so clearing this optional cache changes no range result or resource verdict. Nondecimal types already clear it.")]
        !super::super::check::is_decimal_family(base) {
            self.prepared_bounds = Default::default();
        }
        self.prepared_ordered_range = super::super::check::PreparedOrderedRange::new(
            base,
            [
                self.min_inclusive.as_ref(),
                self.max_inclusive.as_ref(),
                self.min_exclusive.as_ref(),
                self.max_exclusive.as_ref(),
            ],
        )
        .map(Arc::new);
    }
}

/// An XSD 1.1 assertion (`xs:assert` / `xs:assertion`): the `test` `XPath` together with the namespace
/// bindings in scope where it was declared, so prefixed names in the expression resolve correctly.
#[derive(Clone, Debug)]
pub(in crate::xsd::validate) struct Assertion {
    pub(in crate::xsd::validate) test: Box<str>,
    pub(in crate::xsd::validate) namespaces: crate::xpath::SharedNamespaces,
    /// The effective `xpathDefaultNamespace` (resolved) — the default namespace for unprefixed
    /// *element* name tests in the assertion's `XPath` (XSD 1.1 §3.13.2; XSTS Assert/assert008).
    pub(in crate::xsd::validate) default_ns: Option<CompactString>,
}

/// The XSD 1.1 `explicitTimezone` facet: whether a date/time value must, may, or must not carry an
/// explicit timezone offset.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::xsd::validate) enum ExplicitTimezone {
    Optional,
    Required,
    Prohibited,
}

/// The `whiteSpace` facet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WhiteSpace {
    Preserve,
    Replace,
    Collapse,
}

/// A simple-type reference: a named type (resolved against the schema) or an inline definition.
#[derive(Clone, Debug)]
pub(crate) enum SimpleRef {
    Named(NamedSimpleRef),
    Inline(Arc<SimpleType>),
}

#[derive(Clone, Debug)]
pub(crate) struct NamedSimpleRef {
    /// Expanded reference key for compiled schemas; lexical spelling in hand-built models.
    pub(in crate::xsd::validate) name: Arc<str>,
    pub(in crate::xsd::validate) linked: super::ReferenceId,
    pub(in crate::xsd::validate) attribute_linked: super::ReferenceId,
}

impl From<Arc<str>> for NamedSimpleRef {
    fn from(name: Arc<str>) -> Self {
        Self {
            name,
            linked: super::ReferenceId::default(),
            attribute_linked: super::ReferenceId::default(),
        }
    }
}

impl From<&str> for NamedSimpleRef {
    fn from(name: &str) -> Self {
        Arc::<str>::from(name).into()
    }
}

impl From<String> for NamedSimpleRef {
    fn from(name: String) -> Self {
        Arc::<str>::from(name).into()
    }
}

impl Deref for NamedSimpleRef {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.name
    }
}

impl NamedSimpleRef {
    pub(in crate::xsd::validate) fn as_str(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for NamedSimpleRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.name.contains('\u{1f}') {
            let (ns, local) = super::super::schema::reference_parts(&self.name);
            match ns {
                Some(crate::xsd::XSD_NS) => write!(f, "xs:{local}"),
                Some(ns) => write!(f, "{{{ns}}}{local}"),
                None => local.fmt(f),
            }
        } else {
            self.name.fmt(f)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BuiltIn, Facets, IdKind, NamedSimpleRef, SimpleRef, SimpleType, SimpleVariety};
    use crate::xsd::validate::schema::expanded_key;
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;

    #[test]
    fn campaign_range_preparation_replaces_incompatible_caches_in_both_directions() {
        let mut facets = Facets {
            min_inclusive: Some("1".into()),
            ..Facets::default()
        };
        facets.prepare_bounds();
        assert!(facets.prepared_bounds[0].is_some());
        assert!(facets.prepared_ordered_range.is_none());
        facets.prepare_ordered_range(BuiltIn::Double);
        assert!(facets.prepared_bounds.iter().all(Option::is_none));
        assert!(facets.prepared_ordered_range.is_some());
        facets.prepare_bounds();
        assert!(facets.prepared_bounds[0].is_some());
        assert!(facets.prepared_ordered_range.is_none());
        let lexical = NamedSimpleRef::from("xsd:integer");
        assert_eq!(format!("{lexical}"), "xsd:integer");
    }

    #[test]
    fn only_atomic_types_have_an_atomic_base() {
        assert_eq!(
            SimpleType::atomic(BuiltIn::Int).atomic_base(),
            Some(BuiltIn::Int)
        );
        let list = SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Named(String::from("xs:int").into()))),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };
        assert_eq!(list.atomic_base(), None);
    }

    #[test]
    fn named_references_display_as_prefixed_or_clark_names() {
        for (name, shown) in [
            (expanded_key(Some(crate::xsd::XSD_NS), "int"), "xs:int"),
            (expanded_key(Some("urn:t"), "code"), "{urn:t}code"),
            (expanded_key(None, "code"), "code"),
            (String::from("t:code"), "t:code"),
        ] {
            assert_eq!(format!("{}", NamedSimpleRef::from(name)), shown);
        }
    }
}
