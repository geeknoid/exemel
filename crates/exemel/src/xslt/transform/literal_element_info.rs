use super::{AvtSegment, parse_avt};
use crate::dom::NodeSource;
use crate::xslt::stylesheet::Stylesheet;

use crate::xslt::helpers::XSL_NS;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::{CompactString, format_compact};

#[derive(Debug)]
pub(crate) enum LiteralAttrExpansion {
    Static,
    DirectAttribute(Box<str>),
    Avt(Arc<[AvtSegment]>),
}

/// The static shape of a literal result element, derived once from the (immutable) stylesheet.
#[derive(Debug)]
pub(crate) struct LiteralElementInfo {
    /// The rendered element name.
    pub(super) name: CompactString,
    /// Namespace `(prefix, uri)` bindings to declare (from the element and its attributes).
    pub(super) ns_bindings: Vec<(Option<CompactString>, CompactString)>,
    /// The value of `use-attribute-sets`, if present.
    pub(super) use_sets: Option<Box<str>>,
    /// Literal attributes as `(rendered name, raw value)`, excluding `use-attribute-sets`.
    pub(super) attrs: Vec<(CompactString, CompactString)>,
    /// The namespace URI of each attribute in a namespace, with its expanded name `{uri}local`.
    pub(super) attr_namespaces: Vec<Option<(CompactString, Box<str>)>>,
    pub(super) attr_expansions: Vec<LiteralAttrExpansion>,
}

impl Stylesheet {
    /// The static shape of a literal result element, computed once per stylesheet element.
    pub(in crate::xslt) fn literal_info(
        &self,
        instr: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> &LiteralElementInfo {
        self.literal_info_with(instr, &self.prepared.avts)
    }

    /// [`Self::literal_info`], taking the parsed attribute value templates from `avts`.
    #[expect(
        clippy::default_trait_access,
        clippy::too_many_lines,
        reason = "literal metadata keeps namespace/attribute admission together and mutation-sensitive absence explicit"
    )]
    pub(in crate::xslt) fn literal_info_with(
        &self,
        instr: crate::xslt::stylesheet_document::SheetRef<'_>,
        avts: &BTreeMap<Box<str>, Arc<[AvtSegment]>>,
    ) -> &LiteralElementInfo {
        let ordinal = instr.position();
        if let Some(info) = self.literal_cache.get(ordinal) {
            return info.as_ref();
        }
        let sdoc = self.doc.as_ref();
        // Alias-aware rendering (§7.1.1): return a node's (rendered name, namespace binding),
        // remapping a stylesheet-alias namespace to its result namespace. Aliasing to the null
        // namespace (result-prefix="#default" with no default namespace) drops the prefix.
        let aliases = &self.namespace_aliases;
        let render = |id: crate::xslt::stylesheet_document::SheetRef<'_>,
                      is_element: bool|
         -> (
            CompactString,
            Option<(Option<CompactString>, CompactString)>,
        ) {
            let local = CompactString::from(id.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The render closure is called only for literal elements and their attributes, whose expanded name contains a local name.")]
                "",
            ));
            let orig_prefix = id
                .raw_qname()
                .and_then(|q| q.prefix)
                .map(|a| CompactString::from(sdoc.interner().resolve(a)));
            #[cfg_attr(
                all(test, feature = "std"),
                expect(
                    clippy::single_match_else,
                    reason = "retain mutation-sensitive branch shapes while observing fallback copies"
                )
            )]
            let prefixed = |prefix: &Option<CompactString>| match prefix {
                Some(p) => format_compact!("{p}:{local}"),
                None => {
                    #[cfg(all(test, feature = "std"))]
                    crate::xslt::helpers::campaign_probe::record("literal-local-copy", local.len());
                    local.clone()
                }
            };
            let ns = id.raw_expanded_name().and_then(|e| e.namespace);
            // An unprefixed attribute is in no namespace and is never subject to default-namespace
            // aliasing (a `#default` alias applies to literal result elements, not attributes).
            let uri = match ns {
                Some(n) => CompactString::from(sdoc.interner().resolve(n)),
                None if is_element => CompactString::default(),
                None => return (local, None),
            };
            match aliases.get(uri.as_str()) {
                // Aliased to the null namespace: drop the prefix, emit in no namespace. An element
                // still gets its `(None, "")` binding below; an attribute must not, or it would
                // undeclare the element's own default namespace.
                Some((_, result)) if result.is_empty() => (local, None),
                // Aliased to a result namespace: keep the element/attribute's own prefix (rebound to
                // the result URI); fall back to the alias's result-prefix when it has none (a
                // `#default` stylesheet-prefix source).
                Some((result_prefix, result)) => {
                    let out_prefix = orig_prefix.or_else(|| result_prefix.clone());
                    (prefixed(&out_prefix), Some((out_prefix, result.clone())))
                }
                None if uri.is_empty() => (local, Default::default()),
                None => (prefixed(&orig_prefix), Some((orig_prefix, uri))),
            }
        };

        // The element name, plus the namespace bindings to declare: the element's own binding and
        // each (prefixed) attribute's. An element in no namespace still carries a binding of
        // `(None, "")` so that a default namespace in scope in the output is undeclared with
        // `xmlns=""` (declare_ns emits it only when a non-empty default is actually active).
        let (name, elem_binding) = render(instr, true);
        let mut ns_bindings: Vec<(Option<CompactString>, CompactString)> = Vec::new();
        let elem_binding = elem_binding.unwrap_or((None, CompactString::default()));
        ns_bindings.push(elem_binding.clone());
        let attr_ids: Vec<_> = instr
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .collect();
        // Literal attributes (excluding use-attribute-sets) and the use-attribute-sets value.
        let mut use_sets = None;
        let mut attrs = Vec::new();
        let mut attr_namespaces = Vec::new();
        let mut attr_expansions = Vec::new();
        for a in attr_ids {
            let local = a.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "This fallback is evaluated only for nodes from a literal element attribute iterator in the immutable, validated StylesheetDocument. Every such Attribute node has a local name, so the fallback string is unreachable. The replacement literal has no evaluation side effect, allocation, or charge.")]
                "",
            );
            let value = CompactString::from(a.stylesheet_text().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "StylesheetDocument retains text for all attribute nodes; the loop obtains only actual attributes of a literal result element. Therefore stylesheet_text is always Some here and the replacement fallback is unreachable, without differing allocation, work, or errors.")]
                "",
            ));
            // XSLT-namespace attributes on a literal result element are directives, not copied to
            // the result: xsl:use-attribute-sets is the attribute-set reference, and others
            // (xsl:version, xsl:exclude-result-prefixes, ...) are ignored (§7.1.1). A non-XSLT
            // `use-attribute-sets` is an ordinary literal attribute.
            if a.raw_expanded_name()
                .and_then(|e| e.namespace)
                .map(|ns| sdoc.interner().resolve(ns))
                == Some(XSL_NS)
            {
                if local == "use-attribute-sets" {
                    use_sets = Some(Box::from(value.as_str()));
                }
                continue;
            }
            let (attr_name, attr_binding) = render(a, false);
            attr_namespaces.push(
                attr_binding
                    .as_ref()
                    .filter(|(_, uri)| !uri.is_empty())
                    .map(|(_, uri)| {
                        let local = attr_name.rsplit(':').next().unwrap_or(&attr_name);
                        (uri.clone(), format!("{{{uri}}}{local}").into_boxed_str())
                    }),
            );
            if let Some(b) = attr_binding {
                ns_bindings.push(b);
            }
            attr_expansions.push(classify_attr_expansion(&value, avts));
            attrs.push((attr_name, value));
        }
        // XSLT 1.0 §7.1: a literal result element copies the stylesheet's in-scope namespace nodes
        // (minus the XSLT namespace and excluded prefixes) to the result.
        ns_bindings.extend(
            self.inherited_ns_bindings(instr)
                .into_iter()
                .filter(|(prefix, _)| prefix.is_some() || elem_binding.0.is_some()),
        );
        let info = Arc::new(LiteralElementInfo {
            name,
            ns_bindings,
            use_sets,
            attrs,
            attr_namespaces,
            attr_expansions,
        });
        self.literal_cache.get_or_init(ordinal, || info).as_ref()
    }
}

fn classify_attr_expansion(
    value: &str,
    avts: &BTreeMap<Box<str>, Arc<[AvtSegment]>>,
) -> LiteralAttrExpansion {
    if !value.contains(
        // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="contains tests membership in the brace set; reversing its order preserves the same answer.")]
        ['{', '}'],
    ) {
        return LiteralAttrExpansion::Static;
    }
    if let Some(expr) = value.strip_prefix("{@").and_then(|s| s.strip_suffix('}'))
        && !expr.contains(
            // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="contains tests membership in this character set; order is immaterial.")]
            [
                // #[gamma::skip(literal.char_to_nul, tag="equivalent", reason="is_valid_qname independently rejects both an opening brace and NUL, so replacing this redundant rejection leaves the direct-attribute grammar unchanged.")]
                '{',
                // #[gamma::skip(literal.char_to_nul, tag="equivalent", reason="is_valid_qname independently rejects both a closing brace and NUL, so replacing this redundant rejection leaves the direct-attribute grammar unchanged.")]
                '}', ':',
            ],
        )
        && crate::xslt::helpers::is_valid_qname(expr)
    {
        return LiteralAttrExpansion::DirectAttribute(expr.into());
    }
    LiteralAttrExpansion::Avt(
        avts.get(value)
            .map_or_else(|| parse_avt(value).into(), Arc::clone),
    )
}

#[cfg(test)]
mod tests {
    use super::{BTreeMap, LiteralAttrExpansion, classify_attr_expansion};

    #[test]
    fn dec10_attribute_grammar_distinguishes_unmatched_braces_and_direct_names() {
        let avts = BTreeMap::new();
        for text in ["{name", "name}", "{{x}}"] {
            assert!(matches!(
                classify_attr_expansion(text, &avts),
                LiteralAttrExpansion::Avt(_)
            ));
        }
        for text in ["{@x}", "{@ax}", "{@id}"] {
            assert!(matches!(
                classify_attr_expansion(text, &avts),
                LiteralAttrExpansion::DirectAttribute(_)
            ));
        }
        for text in ["{@a:b}", "{@a{b}", "{@a}b}"] {
            assert!(matches!(
                classify_attr_expansion(text, &avts),
                LiteralAttrExpansion::Avt(_)
            ));
        }
    }

    #[test]
    fn interrupted_campaign_literal_attribute_plans_preserve_the_allocation_free_static_path() {
        let avts = BTreeMap::new();
        assert!(matches!(
            classify_attr_expansion("unbraced", &avts),
            LiteralAttrExpansion::Static
        ));
        assert!(matches!(
            classify_attr_expansion("{@id}", &avts),
            LiteralAttrExpansion::DirectAttribute(_)
        ));
        assert!(matches!(
            classify_attr_expansion("{{name}}", &avts),
            LiteralAttrExpansion::Avt(_)
        ));
    }
}
