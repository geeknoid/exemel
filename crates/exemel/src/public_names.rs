//! Borrowed XML names that do not depend on the internal storage of a document.

use core::fmt;

/// A qualified name as the document writes it: an optional prefix and a local name.
///
/// A qualified name does not hold a namespace URI. The prefix gets its meaning from an `xmlns`
/// declaration in the document, so the same prefix can mean different namespaces in different
/// documents. To compare names by namespace, use [`ExpandedName`]. To keep both views, use
/// [`XmlName`](crate::model::XmlName).
///
/// `Display` writes `prefix:local`, or only the local name when there is no prefix. The
/// constructors do not check that the parts are legal XML names.
///
/// ```
/// use exemel::model::QName;
///
/// assert_eq!(QName::prefixed("xs", "element").to_string(), "xs:element");
/// assert_eq!(QName::local("item").to_string(), "item");
///
/// // Equality compares the written text, so a different prefix gives a different name.
/// assert_ne!(QName::prefixed("a", "item"), QName::prefixed("b", "item"));
/// ```
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct QName<'a> {
    /// The namespace prefix, without the colon.
    pub prefix: Option<&'a str>,
    /// The local part of the name.
    pub local: &'a str,
}

impl<'a> QName<'a> {
    /// Creates a name without a prefix.
    #[must_use]
    pub const fn local(local: &'a str) -> Self {
        Self {
            prefix: None,
            local,
        }
    }

    /// Creates a name with a prefix.
    ///
    /// Pass the prefix without the colon.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::QName;
    ///
    /// let name = QName::prefixed("xs", "element");
    /// assert_eq!(name.prefix, Some("xs"));
    /// assert_eq!(name.local, "element");
    /// assert_eq!(name.to_string(), "xs:element");
    /// ```
    #[must_use]
    pub const fn prefixed(prefix: &'a str, local: &'a str) -> Self {
        Self {
            prefix: Some(prefix),
            local,
        }
    }
}

impl fmt::Display for QName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(prefix) = self.prefix {
            f.write_str(prefix)?;
            f.write_str(":")?;
        }
        f.write_str(self.local)
    }
}

/// A name that a namespace URI and a local name identify, without a prefix.
///
/// This is the form of a name that namespace-aware code compares. Two expanded names are equal
/// when their namespace URIs and local names have the same text. This is true across documents
/// and across different prefixes. `Display` writes Clark notation (the form `{namespace}local`),
/// or only the local name when there is no namespace.
///
/// ```
/// use exemel::model::{ExpandedName, XmlName};
///
/// let book = ExpandedName::new(Some("urn:books"), "book");
/// assert_ne!(book, ExpandedName::local("book"));
/// assert_eq!(XmlName::new("book").expanded_name(), ExpandedName::local("book"));
/// assert_eq!(book.to_string(), "{urn:books}book");
/// assert_eq!(ExpandedName::local("book").to_string(), "book");
/// ```
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExpandedName<'a> {
    /// The namespace URI, or `None` for a name without a namespace.
    pub namespace: Option<&'a str>,
    /// The local part of the name.
    pub local: &'a str,
}

impl<'a> ExpandedName<'a> {
    /// Creates a name from a namespace URI and a local name.
    ///
    /// Pass `None` for a name in no namespace. Do not pass `Some("")`, because equality treats
    /// it as a different namespace.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::ExpandedName;
    ///
    /// let title = ExpandedName::new(Some("urn:books"), "title");
    /// assert_eq!(title.namespace, Some("urn:books"));
    /// assert_eq!(title.to_string(), "{urn:books}title");
    /// assert_ne!(title, ExpandedName::new(None, "title"));
    /// assert_ne!(ExpandedName::new(Some(""), "title"), ExpandedName::local("title"));
    /// ```
    #[must_use]
    pub const fn new(namespace: Option<&'a str>, local: &'a str) -> Self {
        Self { namespace, local }
    }

    /// Creates a name in no namespace.
    #[must_use]
    pub const fn local(local: &'a str) -> Self {
        Self::new(None, local)
    }
}

impl fmt::Display for ExpandedName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(namespace) = self.namespace {
            f.write_str("{")?;
            f.write_str(namespace)?;
            f.write_str("}")?;
        }
        f.write_str(self.local)
    }
}

#[cfg(test)]
mod primitive_tests {
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "primitive regression tests"
    )]

    use crate::{Atom, ExpandedName, Interner, QName};
    use crate::{Attribute, Declaration, DoctypeInfo, NamespaceBinding, XmlEvent, XmlText};
    use alloc::vec;
    use alloc::{format, string::String, vec::Vec};

    #[test]
    fn string_inputs_accept_owned_and_borrowed_types() {
        let mut interner = Interner::new();
        let name = String::from("chapter");
        let atom = interner.intern(&name);
        assert_eq!(interner.get(name.into_boxed_str()), Some(atom));
    }

    #[test]
    fn wellknown_atoms_have_expected_indices() {
        let i = Interner::new();
        assert_eq!(i.resolve(Atom::EMPTY), "");
        assert_eq!(i.resolve(Atom::XML), "xml");
        assert_eq!(i.resolve(Atom::XMLNS), "xmlns");
        assert_eq!(
            i.resolve(Atom::XML_NS_URI),
            "http://www.w3.org/XML/1998/namespace"
        );
        assert_eq!(
            i.resolve(Atom::XMLNS_NS_URI),
            "http://www.w3.org/2000/xmlns/"
        );
    }

    #[test]
    fn interner_debug_and_cache_identity_are_publicly_stable() {
        let mut interner = Interner::new();
        assert_eq!(
            format!("{interner:?}"),
            "Interner { len: 5, frozen: false, .. }"
        );

        // Little-endian zero padding gives these distinct lengths the same packed key. Length must
        // remain part of a cache hit, or an uninterned prefix aliases the longer string's atom.
        let with_nul = interner.intern("a\0");
        assert_eq!(interner.resolve(with_nul), "a\0");
        assert_eq!(interner.get("a"), None);
        assert_eq!(interner.get("a\0"), Some(with_nul));

        // On the current mixer "\x08" shares a set with "a" while having a different key. Exercise
        // both way orders so neither way may borrow the other's length or key when probing "a".
        let mut padded_newest = Interner::new();
        let _ = padded_newest.intern("\x08");
        let _ = padded_newest.intern("a\0");
        assert_eq!(padded_newest.get("a"), None);

        let mut padded_oldest = Interner::new();
        let _ = padded_oldest.intern("a\0");
        let _ = padded_oldest.intern("\x08");
        assert_eq!(padded_oldest.get("a"), None);
    }

    #[test]
    fn cloned_interner_preserves_every_custom_atom_and_index() {
        let mut original = Interner::new();
        let names = ["first", "second", "third", "fourth"];
        let atoms: Vec<_> = names.iter().map(|name| original.intern(name)).collect();

        let cloned = original.clone();
        assert_eq!(cloned.len(), original.len());
        for (name, atom) in names.iter().zip(atoms) {
            assert_eq!(cloned.resolve(atom), *name);
            assert_eq!(cloned.get(name), Some(atom));
        }
    }

    #[test]
    fn atoms_are_seed_independent_across_interners() {
        // The interner's lookup backend varies by build, but atoms are dense insertion indices, so the
        // same insertion order must yield the same atoms in every instance. Documents interned
        // separately therefore stay comparable by atom index.
        let names = [
            "chapter",
            "para",
            "http://example.com/ns",
            "id",
            "a-rather-longer-name",
        ];
        let mut first = Interner::new();
        let mut second = Interner::new();
        for n in names {
            assert_eq!(first.intern(n), second.intern(n));
        }
        for n in names {
            let atom = first.get(n).expect("interned");
            assert_eq!(first.resolve(atom), n);
            assert_eq!(second.resolve(atom), n);
        }
        assert_eq!(first.len(), second.len());
    }

    /// `Atom` carries no interner provenance, so an atom is meaningful only against the interner that
    /// minted it. The test above interns the same names in the same order into both interners, so the
    /// atoms agree. That makes it read as if atoms were portable. They are not: this pins the
    /// divergent case, and the fact that `resolve` returns a *wrong string* rather than panicking.
    #[test]
    fn a_foreign_atom_resolves_to_an_unrelated_string_rather_than_panicking() {
        let mut first = Interner::new();
        let mut second = Interner::new();

        let alpha = first.intern("alpha");
        let _ = first.intern("beta");

        // Different insertion order, so the same index holds a different string.
        let _ = second.intern("beta");
        let _ = second.intern("alpha");

        assert_eq!(first.resolve(alpha), "alpha");

        // The documented trap: in range, so no panic, and the answer is silently wrong.
        let foreign = second.resolve(alpha);
        assert_ne!(
            foreign, "alpha",
            "the fixture must actually diverge, or this test proves nothing"
        );
        assert_eq!(foreign, "beta");

        // `ExpandedName::equals_across` is the supported way to compare across interners: it resolves
        // each side against its own interner instead of comparing raw atoms.
        let left = ExpandedName::new(None, alpha);
        let right = ExpandedName::new(None, second.get("alpha").expect("interned"));
        assert!(left.equals_across(&first, right, &second));

        // Raw atom equality gets it wrong in both directions, which is why the helper exists.
        assert_ne!(left, right);
        let beta = ExpandedName::new(None, second.get("beta").expect("interned"));
        assert_eq!(left, beta);
        assert!(!left.equals_across(&first, beta, &second));
    }

    #[test]
    fn interning_is_stable_and_deduplicated() {
        let mut i = Interner::new();
        let a = i.intern("hello");
        let b = i.intern("hello");
        let c = i.intern("world");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(i.resolve(a), "hello");
        assert_eq!(i.get("hello"), Some(a));
        assert_eq!(i.get("missing"), None);
    }

    #[test]
    fn distinct_strings_get_distinct_atoms() {
        let mut i = Interner::new();
        let atoms: Vec<_> = (0..1000).map(|k| i.intern(format!("name{k}"))).collect();
        for (k, expected) in atoms.iter().enumerate() {
            assert_eq!(i.intern(format!("name{k}")), *expected);
        }
    }

    #[test]
    fn short_name_cache_is_correct_across_lengths_and_repeats() {
        // Exercises the short-name (<=8 byte) fast-path cache: boundary lengths, the 8/9-byte
        // edge, single-char names, and interleaved repeats that could collide in the cache.
        let mut i = Interner::new();
        let names = [
            "a",
            "ab",
            "abc",
            "abcd",
            "abcde",
            "abcdef",
            "abcdefg",
            "abcdefgh",  // 1..=8
            "abcdefghi", // 9: bypasses the cache
            "b",
            "n",
            "id",
            "flag",
            "name",
            "price",
            "item",
            "catalog",
        ];
        let mut atoms = alloc_vec(&mut i, &names);
        // Re-interning in a different, interleaved order must return the same atoms and never
        // conflate two distinct names (a cache-slot collision must fall through to the backing lexicon).
        for _ in 0..8 {
            for (idx, n) in names.iter().enumerate() {
                assert_eq!(i.intern(n), atoms[idx], "atom changed for {n:?}");
                assert_eq!(i.resolve(atoms[idx]), *n);
            }
        }
        // Distinct 8-byte names that could share a cache slot stay distinct.
        let x = i.intern("aaaaaaaa");
        let y = i.intern("bbbbbbbb");
        assert_ne!(x, y);
        assert_eq!(i.resolve(x), "aaaaaaaa");
        assert_eq!(i.resolve(y), "bbbbbbbb");
        atoms.clear();
    }

    fn alloc_vec(i: &mut Interner, names: &[&str]) -> Vec<Atom> {
        names.iter().map(|n| i.intern(n)).collect()
    }

    #[test]
    fn qname_display() {
        let mut i = Interner::new();
        let p = i.intern("h");
        let l = i.intern("div");
        assert_eq!(QName::prefixed(p, l).to_display_string(&i), "h:div");
        assert_eq!(QName::local(l).to_display_string(&i), "div");
    }

    #[test]
    fn cross_interner_equality() {
        let mut a = Interner::new();
        let mut b = Interner::new();
        let na = ExpandedName::new(Some(a.intern("urn:x")), a.intern("foo"));
        let nb = ExpandedName::new(Some(b.intern("urn:x")), b.intern("foo"));
        assert!(na.equals_across(&a, nb, &b));
        let other = ExpandedName::new(Some(b.intern("urn:x")), b.intern("bar"));
        assert!(!na.equals_across(&a, other, &b));
    }

    #[test]
    fn interner_default_len_isempty() {
        let i = Interner::default();
        assert!(!i.is_empty());
        assert_eq!(i.len(), 5); // well-known atoms
    }

    #[test]
    fn expanded_name_no_namespace_and_none_equality() {
        let mut a = Interner::new();
        let mut b = Interner::new();
        let la = a.intern("x");
        let lb = b.intern("x");
        let na = ExpandedName::no_namespace(la);
        let nb = ExpandedName::no_namespace(lb);
        assert!(na.namespace.is_none());
        assert!(na.equals_across(&a, nb, &b));
        let ns = a.intern("urn:x");
        let with_ns = ExpandedName::new(Some(ns), la);
        assert!(!with_ns.equals_across(&a, nb, &b));
    }

    #[test]
    fn atom_round_trip_and_long_get_fallback() {
        let mut i = Interner::new();
        let long = "abcdefghi";
        let long_atom = i.intern(long);
        assert_eq!(long_atom.index() as usize, i.len() - 1);
        assert_eq!(i.resolve(long_atom), long);
        assert_eq!(i.get(long), Some(long_atom));
        assert_eq!(i.get("definitely-long-missing-name"), None);
        assert!(Atom::XML < long_atom);
    }

    #[test]
    fn qname_and_expanded_name_equality_surface() {
        let mut i = Interner::new();
        let prefix = i.intern("p");
        let local = i.intern("local");
        let ns = i.intern("urn:test");
        assert_eq!(
            QName::prefixed(prefix, local),
            QName {
                prefix: Some(prefix),
                local
            }
        );
        assert_eq!(QName::local(local).to_display_string(&i), "local");
        assert_eq!(
            QName::prefixed(prefix, local).to_display_string(&i),
            "p:local"
        );

        let expanded = ExpandedName::new(Some(ns), local);
        assert_eq!(
            expanded,
            ExpandedName {
                namespace: Some(ns),
                local
            }
        );
        assert_ne!(expanded, ExpandedName::no_namespace(local));
    }

    /// The private index niche keeps `Option<Atom>` at 4 bytes, which cascades so `ExpandedName` and
    /// `QName` (each two atoms) niche-pack their own `Option`.
    #[test]
    fn atom_options_are_niche_packed() {
        assert_eq!(size_of::<Atom>(), 4);
        assert_eq!(size_of::<Option<Atom>>(), size_of::<Atom>());
        assert_eq!(size_of::<Option<ExpandedName>>(), size_of::<ExpandedName>());
        assert_eq!(size_of::<Option<QName>>(), size_of::<QName>());
    }

    #[test]
    fn event_and_sink_vocabulary_values() {
        let mut i = Interner::new();
        let p = i.intern("p");
        let local = i.intern("root");
        let ns = i.intern("urn:root");
        let name = QName::prefixed(p, local);
        let expanded = ExpandedName::new(Some(ns), local);
        let attr = Attribute {
            name: QName::local(i.intern("id")),
            expanded: ExpandedName::no_namespace(i.intern("id")),
            value: XmlText::Borrowed("x"),
        };
        let binding = NamespaceBinding {
            prefix: Some(p),
            uri: ns,
        };
        let declaration = Declaration {
            version: Some("1.1".into()),
            encoding: Some("UTF-8".into()),
            standalone: Some(true),
        };
        let event = XmlEvent::StartElement {
            name,
            expanded,
            attributes: vec![attr.clone()],
            namespaces: vec![binding],
            empty: true,
        };
        assert_eq!(event.clone(), event);
        assert!(format!("{event:?}").contains("StartElement"));
        assert_eq!(
            XmlEvent::StartDocument {
                declaration: Some(declaration.clone())
            }
            .clone(),
            XmlEvent::StartDocument {
                declaration: Some(declaration.clone())
            }
        );

        let xml = concat!(
            r#"<?xml version="1.1" encoding="UTF-8" standalone="yes"?>"#,
            r#"<!DOCTYPE root PUBLIC "pub" "sys">"#,
            r#"<p:root xmlns:p="urn:root" id="x">t&amp;<![CDATA[raw]]><!--c--><?pi data?></p:root>"#,
        );
        let options = crate::reader::ReaderOptions::new().with_entity_references_as_events(true);
        let mut reader = crate::reader::PushReader::with_options(&options);
        let mut parsed = Vec::new();
        loop {
            match reader.next_owned_event(xml, true) {
                crate::reader::PushReaderStep::Event(ev) => parsed.push(ev),
                crate::reader::PushReaderStep::Eof => break,
                other => panic!("unexpected reader step: {other:?}"),
            }
        }
        let reader_names = reader.interner();
        let parsed_p = reader_names.get("p").unwrap();
        let parsed_local = reader_names.get("root").unwrap();
        let parsed_ns = reader_names.get("urn:root").unwrap();
        let parsed_id = reader_names.get("id").unwrap();
        let parsed_name = QName::prefixed(parsed_p, parsed_local);
        let parsed_expanded = ExpandedName::new(Some(parsed_ns), parsed_local);
        assert_eq!(
            parsed,
            vec![
                XmlEvent::StartDocument {
                    declaration: Some(declaration),
                },
                XmlEvent::Doctype(DoctypeInfo {
                    name: XmlText::from("root"),
                    public_id: Some(XmlText::from("pub")),
                    system_id: Some(XmlText::from("sys")),
                }),
                XmlEvent::StartElement {
                    name: parsed_name,
                    expanded: parsed_expanded,
                    attributes: vec![Attribute {
                        name: QName::local(parsed_id),
                        expanded: ExpandedName::no_namespace(parsed_id),
                        value: XmlText::from("x"),
                    }],
                    namespaces: vec![NamespaceBinding {
                        prefix: Some(parsed_p),
                        uri: parsed_ns,
                    }],
                    empty: false,
                },
                XmlEvent::Text(XmlText::from("t")),
                XmlEvent::EntityReference(XmlText::from("amp")),
                XmlEvent::CData(XmlText::from("raw")),
                XmlEvent::Comment(XmlText::from("c")),
                XmlEvent::ProcessingInstruction {
                    target: XmlText::from("pi"),
                    data: XmlText::from("data"),
                },
                XmlEvent::EndElement {
                    name: parsed_name,
                    expanded: parsed_expanded,
                },
                XmlEvent::EndDocument,
            ]
        );
    }

    #[test]
    fn interner_get_cache_probe_requires_len_and_key() {
        let mut it = Interner::new();
        let aao = it.intern("aao");
        // "abd" shares the cache slot and length of "aao" but was never interned; the probe must
        // require BOTH length and key to match, so this returns None (not aao's atom).
        assert_eq!(it.get("abd"), None);
        assert_eq!(it.get("aao"), Some(aao));
    }

    #[test]
    fn the_checked_constructors_reject_what_the_unchecked_ones_accept() {
        let mut interner = Interner::new();
        let ok = interner.intern("div");
        let colon = interner.intern("ht:ml");
        let empty = interner.intern("");
        let digit = interner.intern("2x");

        assert!(QName::try_local(ok, &interner).is_some());
        assert!(QName::try_local(colon, &interner).is_none());
        assert!(QName::try_local(empty, &interner).is_none());
        assert!(QName::try_local(digit, &interner).is_none());
        assert_eq!(QName::local(colon).local, colon);
    }

    #[test]
    fn a_prefixed_name_is_checked_on_both_parts() {
        let mut interner = Interner::new();
        let good = interner.intern("html");
        let local = interner.intern("div");
        let bad = interner.intern("x:y");

        assert!(QName::try_prefixed(good, local, &interner).is_some());
        assert!(QName::try_prefixed(bad, local, &interner).is_none());
        assert!(QName::try_prefixed(good, bad, &interner).is_none());
    }

    #[test]
    fn a_checked_name_round_trips_to_the_expected_display_form() {
        let mut interner = Interner::new();
        let html = interner.intern("html");
        let div = interner.intern("div");

        let prefixed = QName::try_prefixed(html, div, &interner).unwrap();
        let unprefixed = QName::try_local(div, &interner).unwrap();

        assert_eq!(prefixed.to_display_string(&interner), "html:div");
        assert_eq!(unprefixed.to_display_string(&interner), "div");
    }
}

#[cfg(test)]
mod interner_properties {
    //! Property tests for shared core primitives, driven by `bolero`.

    use crate::Interner;
    use alloc::{string::String, vec::Vec};
    use bolero::check;

    /// The interner is injective and round-trips: `resolve(intern(s)) == s`, and equal strings intern
    /// to the same atom while distinct strings intern to distinct atoms.
    #[test]
    fn interner_is_injective_and_round_trips() {
        check!()
            .with_type::<Vec<String>>()
            .for_each(|strings: &Vec<String>| {
                let mut interner = Interner::new();
                let atoms: Vec<_> = strings.iter().map(|s| interner.intern(s)).collect();
                for (s, &a) in strings.iter().zip(&atoms) {
                    assert_eq!(
                        interner.resolve(a),
                        s.as_str(),
                        "resolve∘intern must be identity"
                    );
                }
                for (i, si) in strings.iter().enumerate() {
                    for (j, sj) in strings.iter().enumerate() {
                        assert_eq!(
                            atoms[i] == atoms[j],
                            si == sj,
                            "atom equality must match string equality"
                        );
                    }
                }
            });
    }
}
