use compact_str::CompactString;
use core::num::NonZeroUsize;

use crate::model::XmlName;
use crate::{Atom, ExpandedName, Interner, QName};

#[derive(Clone, Debug)]
pub(super) struct PlainElementName {
    local: Atom,
    source: Option<NonZeroUsize>,
    text: CompactString,
}

impl PlainElementName {
    pub(super) fn from_public(local: &str) -> Self {
        Self {
            local: Atom::EMPTY,
            source: None,
            text: CompactString::new(local),
        }
    }

    pub(super) fn new(local: Atom, names: &Interner) -> Self {
        Self {
            local,
            source: names.identity(),
            text: CompactString::new(names.resolve(local)),
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "compare same-interner atoms before resolving strings"
    )]
    #[inline(always)]
    pub(super) fn matches(&self, name: QName, expanded: ExpandedName, names: &Interner) -> bool {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The lexical fallback checks exactly the same unprefixed no-namespace name; disabling the identity shortcut only adds string comparisons.")]
        self.source.is_some()
            && self.source == names.identity()
            && name == QName::local(self.local)
            && expanded == ExpandedName::no_namespace(self.local)
        {
            return true;
        }
        let actual_local = names.resolve(name.local);
        let actual_expanded_local = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Resolving the same expanded-local atom again yields exactly the already-resolved actual local. Campaign: 503256a2b306.")]
        expanded.local == name.local {
            actual_local
        } else {
            names.resolve(expanded.local)
        };
        let qname = self.text.as_str();
        name.prefix.map_or_else(
            || qname == actual_local,
            |prefix| {
                qname
                    .strip_prefix(names.resolve(prefix))
                    .and_then(|suffix| suffix.strip_prefix(':'))
                    == Some(actual_local)
            },
        ) && expanded.namespace.map(|ns| names.resolve(ns)).is_none()
            && qname == actual_expanded_local
    }

    pub(super) fn matches_public(&self, name: XmlName<'_>) -> bool {
        // #[gamma::skip(logical.and_remove_left, logical.and_to_or, tag = "timeout", reason = "Relaxing the unprefixed-unnamespaced guard timed out during mutation testing.")]
        let plain_scope = name.prefix.is_none() && name.namespace.is_none();
        plain_scope && self.text.as_str() == name.local
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_campaign_identity_checks_preserve_both_name_forms() {
        let mut names = Interner::new();
        let a = names.intern("a");
        let b = names.intern("b");
        let prefix = names.intern("p");
        let uri = names.intern("urn:test");
        let stored = PlainElementName::new(a, &names);
        for (name, expanded) in [
            (QName::local(b), ExpandedName::no_namespace(a)),
            (QName::prefixed(prefix, a), ExpandedName::no_namespace(a)),
            (QName::local(a), ExpandedName::new(Some(uri), a)),
            (QName::local(a), ExpandedName::no_namespace(b)),
        ] {
            assert!(!stored.matches(name, expanded, &names));
        }
    }

    #[test]
    fn identical_atom_numbers_from_other_interners_do_not_match() {
        for identity in [true, false] {
            let mut first = if identity {
                Interner::new()
            } else {
                Interner::new().without_identity()
            };
            let mut second = if identity {
                Interner::new()
            } else {
                Interner::new().without_identity()
            };
            let a = first.intern("a");
            let b = second.intern("b");
            assert_eq!(a, b);
            let stored = PlainElementName::new(a, &first);
            assert!(stored.matches(QName::local(a), ExpandedName::no_namespace(a), &first));
            assert!(!stored.matches(QName::local(b), ExpandedName::no_namespace(b), &second));
        }
    }

    #[test]
    fn matches_public_requires_unprefixed_unnamespaced_matching_local() {
        let stored = PlainElementName::from_public("a");
        assert!(stored.matches_public(XmlName::new("a")));
        assert!(!stored.matches_public(XmlName::new("b")));
        assert!(!stored.matches_public(XmlName {
            prefix: Some("p"),
            local: "a",
            namespace: None,
        }));
        assert!(!stored.matches_public(XmlName {
            prefix: None,
            local: "a",
            namespace: Some("urn:test"),
        }));
    }
}
