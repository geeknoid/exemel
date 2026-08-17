use compact_str::CompactString;
use core::num::NonZeroUsize;

use crate::model::XmlName;
use crate::{Atom, ExpandedName, Interner, QName};

#[derive(Clone, Debug)]
pub(super) struct ElementName {
    name: QName,
    expanded: ExpandedName,
    source: Option<NonZeroUsize>,
    text: CompactString,
    qname_len: usize,
    namespace_len: Option<NonZeroUsize>,
}

impl ElementName {
    pub(super) fn from_public(name: XmlName<'_>) -> Self {
        // Without atom provenance, matching uses the lexical snapshot and prefix shape.
        Self::from_parts(
            QName {
                prefix: name.prefix.map(|_| Atom::EMPTY),
                local: Atom::EMPTY,
            },
            ExpandedName {
                namespace: name.namespace.map(|_| Atom::EMPTY),
                local: Atom::EMPTY,
            },
            None,
            name.local,
            name.local,
            name.prefix,
            name.namespace,
        )
    }

    #[expect(
        clippy::inline_always,
        reason = "construct lexical snapshots in the structural checker"
    )]
    #[inline(always)]
    pub(super) fn new(name: QName, expanded: ExpandedName, names: &Interner) -> Self {
        let local = names.resolve(name.local);
        let expanded_local = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Resolving the equal expanded-local atom returns the same local string; this only avoids a redundant lookup.")]
        expanded.local == name.local {
            local
        } else {
            names.resolve(expanded.local)
        };
        let prefix = name.prefix.map(|prefix| names.resolve(prefix));
        let namespace = expanded.namespace.map(|ns| names.resolve(ns));
        Self::from_parts(
            name,
            expanded,
            names.identity(),
            local,
            expanded_local,
            prefix,
            namespace,
        )
    }

    #[expect(
        clippy::inline_always,
        reason = "construct snapshots in the native and public event loops"
    )]
    #[inline(always)]
    fn from_parts(
        name: QName,
        expanded: ExpandedName,
        source: Option<NonZeroUsize>,
        local: &str,
        expanded_local: &str,
        prefix: Option<&str>,
        namespace: Option<&str>,
    ) -> Self {
        let qname_len = local.len() + prefix.map_or(0, |prefix| prefix.len() + 1);
        let shared_local = prefix.is_none() && name.local == expanded.local;
        let text = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The changes affect only initial capacity, choose the full string-construction path instead of its identical shared-local shortcut, or append a duplicate shared local beyond the stored slices that matches ever reads. Campaign: 04a9dd892d11.")]
        shared_local && namespace.is_none() {
            CompactString::new(local)
        } else {
            let mut text = CompactString::with_capacity(
                // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "The changes affect only initial capacity, choose the full string-construction path instead of its identical shared-local shortcut, or append a duplicate shared local beyond the stored slices that matches ever reads. Campaign: 66e5e124903d e29665e5153a.")]
                qname_len
                    + namespace.map_or(
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The changes affect only initial capacity, choose the full string-construction path instead of its identical shared-local shortcut, or append a duplicate shared local beyond the stored slices that matches ever reads. Campaign: 826966457eee.")]
                        0,
                        str::len,
                    )
                    + if
                    // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "The changes affect only initial capacity, choose the full string-construction path instead of its identical shared-local shortcut, or append a duplicate shared local beyond the stored slices that matches ever reads. Campaign: 279621c91a6e fa743c10e41a 04b838e4d26d.")]
                    shared_local {
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The changes affect only initial capacity, choose the full string-construction path instead of its identical shared-local shortcut, or append a duplicate shared local beyond the stored slices that matches ever reads. Campaign: dbfde298ace8.")]
                        0
                    } else {
                        expanded_local.len()
                    },
            );
            if let Some(prefix) = prefix {
                text.push_str(prefix);
                text.push(':');
            }
            text.push_str(local);
            if let Some(namespace) = namespace {
                text.push_str(namespace);
            }
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The changes affect only initial capacity, choose the full string-construction path instead of its identical shared-local shortcut, or append a duplicate shared local beyond the stored slices that matches ever reads. Campaign: b881153e0444.")]
            !shared_local {
                text.push_str(expanded_local);
            }
            text
        };
        Self {
            name,
            expanded,
            source,
            text,
            qname_len,
            namespace_len: namespace.map(|ns| {
                NonZeroUsize::new(ns.len() + 1).expect("string lengths stay below usize::MAX")
            }),
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "compare cached native atoms inline inside push_name and pop_name"
    )]
    #[inline(always)]
    pub(super) fn matches_native(
        &self,
        source: NonZeroUsize,
        name: QName,
        expanded: ExpandedName,
    ) -> bool {
        self.source == Some(source) && self.name == name && self.expanded == expanded
    }

    #[expect(
        clippy::inline_always,
        reason = "distinguish public from native cache slots without an extra tag"
    )]
    #[inline(always)]
    pub(super) const fn is_public(&self) -> bool {
        self.source.is_none()
    }

    #[expect(
        clippy::inline_always,
        reason = "compare same-interner atoms before resolving strings"
    )]
    #[inline(always)]
    pub(super) fn matches(&self, name: QName, expanded: ExpandedName, names: &Interner) -> bool {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The lexical fallback compares the same QName and expanded name; disabling the identity shortcut changes only lookup work.")]
        self.source.is_some()
            && self.source == names.identity()
            && self.name == name
            && self.expanded == expanded
        {
            return true;
        }
        let actual_local = names.resolve(name.local);
        let actual_expanded_local = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Resolving the equal expanded-local atom returns the same actual local string.")]
        expanded.local == name.local {
            actual_local
        } else {
            names.resolve(expanded.local)
        };
        self.matches_parts(
            name.prefix.map(|prefix| names.resolve(prefix)),
            actual_local,
            actual_expanded_local,
            expanded.namespace.map(|ns| names.resolve(ns)),
        )
    }

    pub(super) fn matches_public(&self, name: XmlName<'_>) -> bool {
        self.matches_parts(name.prefix, name.local, name.local, name.namespace)
    }

    #[expect(
        clippy::inline_always,
        reason = "compare snapshot slices in the consuming event loop"
    )]
    #[inline(always)]
    fn matches_parts(
        &self,
        prefix: Option<&str>,
        local: &str,
        expanded_local: &str,
        namespace: Option<&str>,
    ) -> bool {
        let qname = &self.text[..self.qname_len];
        let local_start = self.qname_len + self.namespace_len.map_or(0, |len| len.get() - 1);
        let stored_expanded_local =
            if self.name.prefix.is_none() && self.name.local == self.expanded.local {
                qname
            } else {
                &self.text[local_start..]
            };
        prefix.map_or_else(
            || qname == local,
            |prefix| {
                qname
                    .strip_prefix(prefix)
                    .and_then(|suffix| suffix.strip_prefix(':'))
                    == Some(local)
            },
        ) && self
            .namespace_len
            .map(|_| &self.text[self.qname_len..local_start])
            == namespace
            && stored_expanded_local == expanded_local
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_campaign_lexical_match_does_not_replace_expanded_local_equality() {
        let mut names = Interner::new().without_identity();
        let a = names.intern("lexical");
        let b = names.intern("expanded");
        let c = names.intern("other");
        let stored = ElementName::new(QName::local(a), ExpandedName::no_namespace(b), &names);
        assert!(stored.matches(QName::local(a), ExpandedName::no_namespace(b), &names));
        assert!(!stored.matches(QName::local(a), ExpandedName::no_namespace(c), &names));
    }

    #[test]
    fn identity_shortcut_never_accepts_another_lexical_name() {
        for identity in [true, false] {
            let mut names = if identity {
                Interner::new()
            } else {
                Interner::new().without_identity()
            };
            let a = names.intern("a");
            let b = names.intern("b");
            let expanded = ExpandedName::no_namespace(a);
            let stored = ElementName::new(QName::local(a), expanded, &names);
            assert!(stored.matches(QName::local(a), expanded, &names));
            assert!(!stored.matches(QName::local(b), expanded, &names));
        }
        let mut first = Interner::new().without_identity();
        let mut second = Interner::new().without_identity();
        let a = first.intern("a");
        let b = second.intern("b");
        assert_eq!(a, b);
        let stored = ElementName::new(QName::local(a), ExpandedName::no_namespace(a), &first);
        assert!(!stored.matches(QName::local(b), ExpandedName::no_namespace(b), &second));
    }

    #[test]
    fn matches_native_requires_equal_qname_even_when_expanded_name_matches() {
        let mut names = Interner::new();
        let source = names.identity().expect("interner has identity");
        let p1 = names.intern("p1");
        let p2 = names.intern("p2");
        let local = names.intern("item");
        let ns = names.intern("urn:same");
        let expanded = ExpandedName::new(Some(ns), local);
        let stored = ElementName::new(QName::prefixed(p1, local), expanded, &names);
        assert!(stored.matches_native(source, QName::prefixed(p1, local), expanded));
        assert!(!stored.matches_native(source, QName::prefixed(p2, local), expanded));
    }
}
