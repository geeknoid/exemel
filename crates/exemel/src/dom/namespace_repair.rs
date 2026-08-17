use alloc::vec::Vec;

use crate::sink::SinkNs;
use crate::{Atom, Error, Interner, Position};

use super::namespace_scope::NamespaceScope;

pub(super) const GENERATED_NS_PREFIXES: [&str; 64] = [
    "ns0", "ns1", "ns2", "ns3", "ns4", "ns5", "ns6", "ns7", "ns8", "ns9", "ns10", "ns11", "ns12",
    "ns13", "ns14", "ns15", "ns16", "ns17", "ns18", "ns19", "ns20", "ns21", "ns22", "ns23", "ns24",
    "ns25", "ns26", "ns27", "ns28", "ns29", "ns30", "ns31", "ns32", "ns33", "ns34", "ns35", "ns36",
    "ns37", "ns38", "ns39", "ns40", "ns41", "ns42", "ns43", "ns44", "ns45", "ns46", "ns47", "ns48",
    "ns49", "ns50", "ns51", "ns52", "ns53", "ns54", "ns55", "ns56", "ns57", "ns58", "ns59", "ns60",
    "ns61", "ns62", "ns63",
];

/// Choose the prefix to write for one element or attribute name and add any declaration it needs
/// to `ns`, the element's declarations so far.
///
/// The element name goes first, then each attribute in order. `in_use` reports whether a name
/// already written on this element uses a prefix. Such a prefix is never rebound, so every name
/// on the element keeps its namespace when the output is read again.
///
/// A prefixed name without a namespace loses its prefix when that prefix is bound, because the
/// binding would put the name into a namespace. An unbound prefix stays, and the writer can then
/// reject it.
///
/// # Errors
/// Returns a resource-limit error when the name needs a generated prefix and every one is bound.
pub(super) fn synthesize_namespace_for<'a>(
    interner: &'a Interner,
    namespace: Option<Atom>,
    prefix: Option<&'a str>,
    is_element_name: bool,
    scope: &NamespaceScope<&'a str, &'a str>,
    ns: &mut Vec<SinkNs<'a>>,
    in_use: impl Fn(&str) -> bool,
) -> Result<Option<&'a str>, Error> {
    let (uri, prefix) = if let Some(uri_atom) = namespace {
        (interner.resolve(uri_atom), prefix)
    } else {
        let prefix = prefix.filter(|&lexical| !binds_a_namespace(lexical, scope, ns));
        if !is_element_name || prefix.is_some() {
            return Ok(prefix);
        }
        ("", None)
    };
    if prefix == Some("xml") {
        if uri == crate::XML_NS_URI {
            return Ok(prefix);
        }
        return generated_declaration(uri, scope, ns, &in_use).map(Some);
    }
    if {
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "For every attribute without a namespace the preceding branch returns; reaching this check as an attribute implies namespace.is_some().")]
        namespace.is_some() && !is_element_name
    } && prefix.is_none()
    {
        return generated_declaration(uri, scope, ns, &in_use).map(Some);
    }
    if let Some(existing) = {
        // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "Valid XML namespace declarations have unique prefixes per element. Repair appends only absent prefixes, so this declaration vector has at most one match; forward and reverse search return the same binding. Duplicate-prefix malformed event/provider input is not a valid XML namespace scope.")]
        ns.iter()
            .rev()
            .find(|decl| same_prefix(decl.prefix, prefix))
    } {
        if existing.uri == uri {
            return Ok(prefix);
        }
        if namespace.is_some() {
            return generated_declaration(uri, scope, ns, &in_use).map(Some);
        }
        // An unqualified element cannot keep a conflicting local default-namespace declaration;
        // drop it and let the inherited-scope checks below emit `xmlns=""` only when needed.
        ns.retain(|decl| decl.prefix.is_some());
    }
    if scope.nearest(prefix).is_some_and(|bound| *bound == uri) {
        return Ok(prefix);
    }
    if namespace.is_none() && !scope.any_with(prefix, |bound| !bound.is_empty()) {
        return Ok(prefix);
    }
    if prefix.is_some_and(&in_use) {
        return generated_declaration(uri, scope, ns, &in_use).map(Some);
    }
    ns.push(SinkNs { prefix, uri });
    Ok(prefix)
}

/// Whether `prefix` is bound to a namespace for a name on this element.
fn binds_a_namespace<'a>(
    prefix: &'a str,
    scope: &NamespaceScope<&'a str, &str>,
    ns: &[SinkNs<'_>],
) -> bool {
    prefix == "xml"
        ||
        // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "Only synthesize_namespace_for calls this helper. Its valid input declarations have unique prefixes, and repair appends only absent prefixes, so forward and reverse lookup find the same sole matching declaration.")]
        ns
            .iter()
            .rev()
            .find(|decl| decl.prefix == Some(prefix))
            .map_or_else(
                || scope.nearest(Some(prefix)).copied(),
                |decl| Some(decl.uri),
            )
            .is_some_and(|uri| !uri.is_empty())
}

/// A generated prefix bound to `uri` on this element, adding its declaration when it is new.
fn generated_declaration<'a>(
    uri: &'a str,
    scope: &NamespaceScope<&str, &str>,
    ns: &mut Vec<SinkNs<'a>>,
    in_use: impl Fn(&str) -> bool,
) -> Result<&'a str, Error> {
    let Some(generated) = generated_namespace_prefix(uri, scope, ns, in_use) else {
        return Err(Error::resource_limit(Position::START).with_context(
            "namespace repair needs a generated prefix, but ns0 to ns63 are all bound",
        ));
    };
    if !ns.iter().any(|decl| {
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "generated_namespace_prefix either returns an existing generated declaration already matched by this URI, or an entirely unused prefix; a found declaration for the returned prefix therefore necessarily has this URI.")]
        decl.prefix == Some(generated) && decl.uri == uri
    }) {
        ns.push(SinkNs {
            prefix: Some(generated),
            uri,
        });
    }
    Ok(generated)
}

// #[gamma::skip(match_guard.always_false, tag="equivalent", reason="For two one-byte strings comparing byte zero is exactly string equality; the fallback returns the same result.")]
pub(super) fn same_prefix(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) if left.len() == 1 && right.len() == 1 => {
            left.as_bytes()[0] == right.as_bytes()[0]
        }
        _ => left == right,
    }
}

pub(super) fn generated_namespace_prefix<'a>(
    uri: &str,
    scope: &NamespaceScope<&str, &str>,
    ns: &[SinkNs<'a>],
    in_use: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    if let Some(existing) = ns
        .iter()
        .find(|decl| decl.uri == uri && is_generated_namespace_prefix(decl.prefix))
    {
        return existing.prefix;
    }
    GENERATED_NS_PREFIXES.iter().copied().find(|candidate| {
        ns.iter().all(|decl| decl.prefix != Some(*candidate))
            && scope.nearest(Some(*candidate)).is_none()
            && !in_use(candidate)
    })
}

pub(super) fn is_generated_namespace_prefix(prefix: Option<&str>) -> bool {
    prefix.is_some_and(|prefix| GENERATED_NS_PREFIXES.contains(&prefix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn repairing_names_does_not_confuse_a_prefix_with_its_longer_neighbor() {
        let mut names = Interner::new();
        let uri = names.intern("urn:new");
        let scope = NamespaceScope::new();
        for (existing, requested) in [("a", "ab"), ("ab", "a")] {
            let mut declarations = vec![SinkNs {
                prefix: Some(existing),
                uri: "urn:old",
            }];
            let prefix = synthesize_namespace_for(
                &names,
                Some(uri),
                Some(requested),
                true,
                &scope,
                &mut declarations,
                |_| false,
            )
            .expect("repair");
            assert_eq!(prefix, Some(requested));
            assert!(
                declarations.iter().any(|binding| {
                    binding.prefix == Some(requested) && binding.uri == "urn:new"
                })
            );
            assert!(
                declarations.iter().any(|binding| {
                    binding.prefix == Some(existing) && binding.uri == "urn:old"
                })
            );
        }
    }

    #[test]
    fn a_single_character_prefix_does_not_match_a_longer_prefix_with_the_same_first_byte() {
        assert!(!same_prefix(Some("p"), Some("prefix")));
        assert!(!same_prefix(Some("prefix"), Some("p")));
        assert!(same_prefix(Some("p"), Some("p")));
        assert!(!same_prefix(Some(""), Some("p")));
        assert!(!same_prefix(Some("p"), Some("")));
        assert!(same_prefix(Some(""), Some("")));
    }

    #[test]
    fn repair_removes_an_implicit_xml_binding_from_an_unnamespaced_name_only() {
        let names = Interner::new();
        let scope = NamespaceScope::new();
        let mut declarations = Vec::new();
        assert_eq!(
            synthesize_namespace_for(
                &names,
                None,
                Some("xml"),
                false,
                &scope,
                &mut declarations,
                |_| false,
            )
            .expect("implicit XML binding"),
            None
        );
        assert_eq!(
            synthesize_namespace_for(
                &names,
                None,
                Some("xyzzy"),
                false,
                &scope,
                &mut declarations,
                |_| false,
            )
            .expect("unbound prefix"),
            Some("xyzzy")
        );
        assert!(declarations.is_empty());
    }
}
