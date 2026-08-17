//! Shared checker type-resolution, canonicalization, and assertion helpers.

use super::*;

/// The ID/IDREF/IDREFS identity kind of a built-in (or directly-named) type, recovered from its
/// local name because `BuiltIn` folds ID/IDREF/IDREFS into `NCName`.
pub(super) fn builtin_id_kind(name: &str) -> IdKind {
    match local_of(name) {
        "ID" => IdKind::Id,
        "IDREF" => IdKind::IdRef,
        "IDREFS" => IdKind::IdRefs,
        "ENTITY" => IdKind::Entity,
        "ENTITIES" => IdKind::Entities,
        _ => IdKind::None,
    }
}

pub(super) fn local_of(name: &str) -> &str {
    local_name(name)
}

/// Whether a type reference names the XSD 1.1 built-in `xs:error` (the empty type, of which nothing
/// is a valid instance). Its namespace is either the XSD namespace or absent (hand-built refs).
pub(super) fn is_xsd_error_ref(type_ref: &TypeRef) -> bool {
    matches!(type_ref, TypeRef::Named { ns, local, .. }
        if local == "error" && ns.as_deref().is_none_or(|n| n == XSD_NS))
}

/// The ur-type `xs:anyType`: mixed content with a single lax `##any` content wildcard
/// (`0..unbounded`) and a lax `##any` attribute wildcard. It admits any well-formed content,
/// lax-assessing children/attributes that have a global declaration (XSD Structures §3.4.7).
pub(super) fn ur_any_type() -> ComplexType {
    let any = || Wildcard {
        namespace: WildcardNs::Any,
        process: ProcessContents::Lax,
        not_qnames: Vec::new(),
    };
    let none = DerivationSet {
        extension: false,
        restriction: false,
        substitution: false,
        all: false,
    };
    ComplexType {
        attributes: Vec::new(),
        attribute_wildcard: Some(any()),
        content: Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Any(any()),
                min_occurs: 0,
                max_occurs: MaxOccurs::Unbounded,
            }],
        }),
        mixed: true,
        is_abstract: false,
        derivation: None,
        final_: none,
        block: none,
        assertions: Vec::new(),
        open_content: None,
    }
}

/// Whether an attribute use declares `xsi:type`, whose fixed value `check_xsi_type` checks.
pub(super) fn is_xsi_type_use(decl: &AttributeDecl) -> bool {
    decl.namespace.as_deref() == Some(XSI_NS) && decl.name == "type"
}

pub(super) fn kind_word(kind: &ConstraintKind) -> &'static str {
    match kind {
        ConstraintKind::Unique => "unique",
        ConstraintKind::Key => "key",
        ConstraintKind::KeyRef(_) => "keyref",
    }
}

#[derive(Clone)]
pub(super) enum ResolvedType {
    Simple(Arc<SimpleType>),
    Complex(Arc<ComplexType>),
}

/// Find the declaration of a direct or nested child element (by expanded name) within a complex
/// type's content model, searching its particle groups recursively.
pub(super) fn find_child_element_decl<'a>(
    content: &'a Content,
    local: &str,
    ns: Option<&str>,
) -> Option<&'a ElementDecl> {
    let Content::Elements(group) = content else {
        return None;
    };
    find_element_in_group(group, local, ns)
}

pub(super) fn find_element_in_group<'a>(
    group: &'a Group,
    local: &str,
    ns: Option<&str>,
) -> Option<&'a ElementDecl> {
    for particle in &group.particles {
        match &particle.term {
            Term::Element(decl) if decl.name == local && decl.namespace.as_deref() == ns => {
                return Some(decl);
            }
            Term::Group(g) => {
                if let Some(d) = find_element_in_group(g, local, ns) {
                    return Some(d);
                }
            }
            _ => {}
        }
    }
    None
}

/// The state of an element's `xsi:nil` attribute after `xs:boolean` whitespace collapsing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NilState {
    Absent,
    True,
    False,
    Invalid,
}

/// The immediate base built-in of `b` in the XSD built-in type hierarchy (restriction derivations),
/// or `None` for a primitive/ur-type. Used so an `xsi:type` like `xs:integer` is recognised as
/// validly derived from `xs:decimal` (XSTS `Element_w3c/elemZ002`).
/// Whether a complex type (or any inline type nested in its content model) declares an `xs:assert`,
/// so the validator must collect PSVI node types for `instance of` (§3.13).
pub(super) fn ct_declares_assert(ct: &ComplexType) -> bool {
    !ct.assertions.is_empty()
        || matches!(&ct.content, Content::Elements(g) if group_declares_assert(g))
}

fn group_declares_assert(g: &Group) -> bool {
    g.particles.iter().any(|p| match &p.term {
        Term::Element(el) => el_declares_assert(el),
        Term::Group(sub) => group_declares_assert(sub),
        Term::Any(_) => false,
    })
}

pub(super) fn el_declares_assert(el: &ElementDecl) -> bool {
    matches!(&el.type_ref, TypeRef::Inline(def) if matches!(def.as_ref(), TypeDef::Complex(ct) if ct_declares_assert(ct)))
}

pub(super) fn builtin_base(b: BuiltIn) -> Option<BuiltIn> {
    use BuiltIn::{
        Byte, DateTime, DateTimeStamp, DayTimeDuration, Decimal, Duration, Int, Integer, Language,
        Long, Name, NcName, NegativeInteger, NmToken, NonNegativeInteger, NonPositiveInteger,
        NormalizedString, PositiveInteger, Short, String as StringT, Token, UnsignedByte,
        UnsignedInt, UnsignedLong, UnsignedShort, YearMonthDuration,
    };
    Some(match b {
        Integer => Decimal,
        Long | NonNegativeInteger | NonPositiveInteger => Integer,
        Int => Long,
        Short => Int,
        Byte => Short,
        PositiveInteger | UnsignedLong => NonNegativeInteger,
        NegativeInteger => NonPositiveInteger,
        UnsignedInt => UnsignedLong,
        UnsignedShort => UnsignedInt,
        UnsignedByte => UnsignedShort,
        NormalizedString => StringT,
        Token => NormalizedString,
        Language | Name | NmToken => Token,
        NcName => Name,
        YearMonthDuration | DayTimeDuration => Duration,
        DateTimeStamp => DateTime,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #![expect(clippy::too_many_lines, reason = "exhaustive helper regression")]

    use super::*;
    use crate::xsd::validate::model::Assertion;

    #[test]
    fn campaign_element_lookup_and_xsi_type_uses_compare_full_expanded_names() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:sequence><xs:element name="child" type="xs:string"/></xs:sequence><xs:attribute name="type" type="xs:string"/></xs:complexType></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let ty = schema.complex_type_by(None, "T").expect("complex type");
        assert!(find_child_element_decl(&ty.content, "child", None).is_some());
        assert!(find_child_element_decl(&ty.content, "child", Some("urn:other")).is_none());
        let mut declaration = ty.attributes[0].clone();
        assert!(!is_xsi_type_use(&declaration));
        declaration.namespace = Some(Arc::from(XSI_NS));
        assert!(is_xsi_type_use(&declaration));
    }

    #[test]
    fn ur_type_preserves_observable_defaults() {
        let any = ur_any_type();
        assert!(any.mixed);
        assert!(!any.is_abstract);
        assert!(any.derivation.is_none());
        assert!(!any.final_.extension);
        assert!(!any.final_.restriction);
        assert!(!any.final_.substitution);
        assert!(!any.final_.all);
    }

    #[test]
    fn assertion_discovery_distinguishes_any_from_every_nested_particle() {
        let asserted = ComplexType {
            assertions: vec![Assertion {
                test: "true()".into(),
                namespaces: Arc::default(),
                default_ns: None,
            }],
            ..ur_any_type()
        };
        let plain = ComplexType {
            assertions: Vec::new(),
            content: Content::Empty,
            ..ur_any_type()
        };
        let element = |name: &str, ct: ComplexType| ElementDecl {
            name: name.into(),
            namespace: None,
            type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Arc::new(ct)))),
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            fixed: None,
            default: None,
            substitution_group: Vec::new(),
            block: DerivationSet::default(),
            constraints: Vec::new(),
            alternatives: Vec::new(),
            reference: false,
            recursive: false,
        };
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                Particle {
                    term: Term::Element(element("plain", plain.clone())),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(element("asserted", asserted.clone())),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Any(Wildcard {
                        namespace: WildcardNs::Any,
                        process: ProcessContents::Skip,
                        not_qnames: Vec::new(),
                    }),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        };
        assert!(group_declares_assert(&group));
        assert!(!group_declares_assert(&Group {
            compositor: Compositor::Sequence,
            particles: Vec::new(),
        }));

        // A complex type with neither assertions nor an asserting content model declares none, and
        // an element whose type is a *named* reference never contributes one.
        assert!(ct_declares_assert(&asserted));
        assert!(!ct_declares_assert(&plain));
        assert!(!ct_declares_assert(&ComplexType {
            assertions: Vec::new(),
            content: Content::Elements(Group {
                compositor: Compositor::Sequence,
                particles: Vec::new(),
            }),
            ..ur_any_type()
        }));
        assert!(el_declares_assert(&element("asserted", asserted.clone())));
        assert!(!el_declares_assert(&element("plain", plain.clone())));
        assert!(!el_declares_assert(&ElementDecl {
            type_ref: TypeRef::named_local("xs:string"),
            ..element("named", asserted.clone())
        }));

        // A wildcard particle never declares an assertion, and a lone non-asserting element
        // particle keeps the whole group free of them.
        let wildcard_only = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: Vec::new(),
                }),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        assert!(!group_declares_assert(&wildcard_only));
        assert!(!group_declares_assert(&Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Element(element("plain", plain)),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        }));

        // A nested group is searched recursively.
        assert!(group_declares_assert(&Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![Particle {
                        term: Term::Element(element("asserted", asserted)),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    }],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        }));
    }
}
