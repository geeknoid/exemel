use crate::interner::Atom;
#[cfg(any(test, feature = "dom", feature = "internal-bench"))]
use crate::interner::Interner;
#[cfg(any(test, feature = "dom", feature = "internal-bench"))]
use alloc::string::{String, ToString};

#[cfg(test)]
mod interrupted_campaign_tests {
    #[test]
    fn formatting_an_unchecked_empty_prefix_does_not_underflow() {
        let mut names = crate::Interner::new();
        let prefix = names.intern("");
        let local = names.intern("local");
        assert_eq!(
            super::QName::prefixed(prefix, local).to_display_string(&names),
            ":local"
        );
    }
}

/// A name as written in the document, with an optional prefix and a local part.
///
/// An `NCName` is an XML name without a colon.
/// Valid XML requires an `NCName` for each part.
/// The parser validates each part before interning it.
/// Resolve both parts with the interner that created their atoms.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct QName {
    /// The namespace prefix, or `None` for an unprefixed name.
    pub prefix: Option<Atom>,
    /// The local part of the name.
    pub local: Atom,
}

impl QName {
    #[cfg(test)]
    pub(crate) const fn prefixed(prefix: Atom, local: Atom) -> Self {
        Self {
            prefix: Some(prefix),
            local,
        }
    }

    #[cfg(test)]
    pub(crate) fn try_local(local: Atom, interner: &Interner) -> Option<Self> {
        crate::chars::is_ncname(interner.resolve(local)).then(|| Self::local(local))
    }

    #[cfg(test)]
    pub(crate) fn try_prefixed(prefix: Atom, local: Atom, interner: &Interner) -> Option<Self> {
        (crate::chars::is_ncname(interner.resolve(prefix))
            && crate::chars::is_ncname(interner.resolve(local)))
        .then(|| Self::prefixed(prefix, local))
    }

    /// A name with no prefix.
    ///
    /// # Preconditions
    ///
    /// Valid XML requires `local` to be an `NCName` (Namespaces in XML §3).
    /// This constructor does not check the name.
    /// An invalid value is safe to hold but will not produce well-formed XML.
    #[must_use]
    pub(crate) const fn local(local: Atom) -> Self {
        Self {
            prefix: None,
            local,
        }
    }

    /// Format this name into `prefix:local` (or just `local`) using `interner`.
    #[cfg(any(test, feature = "dom", feature = "internal-bench"))]
    #[must_use]
    pub(crate) fn to_display_string(self, interner: &Interner) -> String {
        match self.prefix {
            Some(p) => {
                let prefix = interner.resolve(p);
                let local = interner.resolve(self.local);
                let mut s = String::with_capacity(
                    // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "The mutated expression only chooses initial String capacity. Every component is appended independently; String grows as needed, and these arithmetic changes remain nonnegative for admitted components. Campaign: 9c1b97da1285 deb314348ad0.")]
                    prefix.len() +
                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "The mutated expression only chooses initial String capacity. Every component is appended independently; String grows as needed, and these arithmetic changes remain nonnegative for admitted components. Campaign: 5a13dda4c680 58ebd7012692.")]
                1 + local.len(),
                );
                s.push_str(prefix);
                s.push(':');
                s.push_str(local);
                s
            }
            None => interner.resolve(self.local).to_string(),
        }
    }
}
