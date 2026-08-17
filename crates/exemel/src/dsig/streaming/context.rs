use alloc::{collections::BTreeMap, string::String, vec::Vec};

use super::context_scratch::ContextScratch;
use super::profile::MAX_CONTEXT;
use crate::c14n::{CanonicalizationEngine, CanonicalizationMode};
use crate::dsig::model::err;
use crate::{
    Atom, Attribute, ExpandedName, Interner, NamespaceBinding, QName, Result, XmlEvent, XmlText,
};

#[derive(Debug, Default)]
pub(super) enum XmlBaseCache {
    #[default]
    Uncomputed,
    Empty,
    Resolved(QName, ExpandedName, String),
}

#[derive(Debug, Default)]
pub(super) struct Frame {
    pub(super) bindings: Vec<(Option<Atom>, Option<Atom>)>,
    pub(super) attributes: Vec<Attribute<'static>>,
    /// Cached C14N 1.1 combined ancestor `xml:base` through this frame (inclusive), computed lazily
    /// on the first `InclusiveXml11` apex beneath it so sibling apexes reuse it in O(1).
    pub(super) xml_base_cache: XmlBaseCache,
    pub(super) size: usize,
}

/// The parts of a start-element event.
#[derive(Clone, Copy)]
pub(super) struct StartTag<'a, 'e> {
    name: QName,
    expanded: ExpandedName,
    pub(super) attributes: &'a [Attribute<'e>],
    namespaces: &'a [NamespaceBinding],
    empty: bool,
}

impl<'a, 'e> StartTag<'a, 'e> {
    pub(super) fn of(event: &'a XmlEvent<'e>) -> Option<Self> {
        match event {
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                empty,
            } => Some(Self {
                name: *name,
                expanded: *expanded,
                attributes,
                namespaces,
                empty: *empty,
            }),
            _ => None,
        }
    }
}

/// Opens the namespace and `xml:*` attribute context of a start tag.
///
/// Name translation has already limited the tag to 4096 attributes and 4096 namespaces.
pub(super) fn frame(
    tag: StartTag<'_, '_>,
    names: &Interner,
    bindings: &mut BTreeMap<Option<Atom>, Atom>,
    used: usize,
    scratch: &mut ContextScratch,
) -> Result<Frame> {
    let StartTag {
        name,
        expanded,
        attributes,
        namespaces,
        ..
    } = tag;
    let size = context_size(
        used,
        namespaces.iter().map(|n| (names.resolve(n.uri).len(), 32)),
        attributes.iter().map(|a| (a.value.as_str().len(), 64)),
    )?;
    let Frame {
        bindings: mut previous,
        attributes: mut inherited,
        ..
    } = scratch.frame.take().unwrap_or_default();
    previous.clear();
    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "previous.extend grows the vector as needed; reservation does not change saved namespace bindings")]
    previous.reserve(namespaces.len());
    previous.extend(
        namespaces
            .iter()
            .map(|binding| (binding.prefix, bindings.insert(binding.prefix, binding.uri))),
    );
    let lookup = |prefix| {
        if prefix == Some(Atom::XML) {
            Some(Atom::XML_NS_URI)
        } else {
            bindings
                .get(&prefix)
                .copied()
                .filter(|a| !names.resolve(*a).is_empty())
        }
    };
    if name.local != expanded.local || lookup(name.prefix) != expanded.namespace {
        return Err(err(
            "event element namespace context does not match its expanded name",
        ));
    }
    if duplicates(
        &mut scratch.namespaces,
        namespaces.iter().map(|binding| binding.prefix),
    ) || namespaces.iter().any(|binding| {
        binding.prefix == Some(Atom::XML) && binding.uri != Atom::XML_NS_URI
            || binding.uri == Atom::XML_NS_URI && binding.prefix != Some(Atom::XML)
            || binding.prefix == Some(Atom::XMLNS)
            || binding.uri == Atom::XMLNS_NS_URI
    }) {
        return Err(err("duplicate or invalid event namespace binding"));
    }
    let duplicate_attributes = duplicates(
        &mut scratch.attributes,
        attributes
            .iter()
            .map(|attribute| (attribute.expanded.namespace, attribute.expanded.local)),
    );
    for attribute in attributes {
        let expected = attribute
            .name
            .prefix
            .and_then(|prefix| lookup(Some(prefix)));
        if expected != attribute.expanded.namespace
            || attribute.name.local != attribute.expanded.local
            || duplicate_attributes
        {
            return Err(err(
                "duplicate attribute or inconsistent event attribute namespace",
            ));
        }
    }
    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "ContextScratch::recycle clears frame.attributes before storing a frame; a fresh default frame also has no attributes")]
    inherited.clear();
    inherited.extend(
        attributes
            .iter()
            .filter(|a| a.expanded.namespace == Some(Atom::XML_NS_URI))
            .map(|a| Attribute {
                name: a.name,
                expanded: a.expanded,
                value: XmlText::from(a.value.as_str()).into_owned(),
            }),
    );
    Ok(Frame {
        bindings: previous,
        attributes: inherited,
        xml_base_cache: XmlBaseCache::Uncomputed,
        size,
    })
}

fn duplicates<T: Copy + Ord>(
    scratch: &mut Vec<T>,
    values: impl ExactSizeIterator<Item = T>,
) -> bool {
    scratch.clear();
    let count = values.len();
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "an empty iterator falls through the count<=8 branch and returns false")]
    count ==
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "zero and one values cannot contain duplicates; both return false")]
        0
    {
        return false;
    }
    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "scratch.push grows as needed; capacity does not affect duplicate detection")]
    scratch.reserve(
        // #[gamma::skip(iter.max_to_min, tag = "equivalent", reason = "this expression controls only reservation; push grows the vector and duplicate detection thresholds are unchanged")]
        count.max(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "this changes only a constant-size scratch-capacity floor; push preserves all values and the actual duplicate-detection thresholds are unchanged")]
            8,
        ),
    );
    for value in values {
        if count <=
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "for exactly nine inputs the extra bounded contains checks return the same duplicate predicate as sorting; scratch is cleared before reuse")]
            8
            && scratch.contains(&value)
        {
            return true;
        }
        scratch.push(value);
    }
    if
    // #[gamma::skip(cond.always_false, relational.le_to_lt, literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "after the loop every input of length at most eight is already known unique; sorting those at most eight items preserves false without allocating or changing context charges")]
    count <= 8 {
        return false;
    }
    scratch.sort_unstable();
    scratch.windows(2).any(|pair| pair[0] == pair[1])
}

fn context_size(
    used: usize,
    namespaces: impl IntoIterator<Item = (usize, usize)>,
    attributes: impl IntoIterator<Item = (usize, usize)>,
) -> Result<usize> {
    let error = || {
        crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming signature open-element context limit exceeded")
    };
    let remaining = MAX_CONTEXT.checked_sub(used).ok_or_else(error)?;
    namespaces
        .into_iter()
        .chain(attributes)
        .try_fold(0usize, |size, (length, overhead)| {
            size.checked_add(length)
                .and_then(|size| size.checked_add(overhead))
                .filter(|size| *size <= remaining)
                .ok_or_else(error)
        })
}

pub(super) fn apex<'a>(
    tag: StartTag<'a, '_>,
    frames: &'a mut [Frame],
    mode: CanonicalizationMode,
    names: &Interner,
    bindings: &BTreeMap<Option<Atom>, Atom>,
    charge: &mut impl FnMut(u64) -> Result<()>,
) -> Result<XmlEvent<'a>> {
    let StartTag {
        name,
        expanded,
        attributes,
        empty,
        ..
    } = tag;
    let namespaces = bindings
        .iter()
        .map(|(prefix, uri)| NamespaceBinding {
            prefix: *prefix,
            uri: *uri,
        })
        .collect();
    let mut attrs: Vec<_> = attributes
        .iter()
        .map(|a| Attribute {
            name: a.name,
            expanded: a.expanded,
            value: a.value.as_str().into(),
        })
        .collect();
    if mode != CanonicalizationMode::Exclusive {
        if mode == CanonicalizationMode::InclusiveXml11 {
            populate_ancestor_xml_base(frames, names, charge)?;
        }
        let frames: &'a [Frame] = &*frames;
        for frame in frames.iter().rev() {
            for attribute in &frame.attributes {
                let local = names.resolve(attribute.expanded.local);
                if mode == CanonicalizationMode::InclusiveXml11 && matches!(local, "id" | "base")
                    || attrs.iter().any(|a| a.expanded == attribute.expanded)
                {
                    continue;
                }

                attrs.push(Attribute {
                    name: attribute.name,
                    expanded: attribute.expanded,
                    value: attribute.value.as_str().into(),
                });
            }
        }
        if mode == CanonicalizationMode::InclusiveXml11 {
            let own_base = attributes.iter().find(|a| {
                a.expanded.namespace == Some(Atom::XML_NS_URI)
                    && names.resolve(a.expanded.local) == "base"
            });
            let ancestor_base = frames.last().and_then(|frame| match &frame.xml_base_cache {
                XmlBaseCache::Resolved(qname, exp, value) => Some((*qname, *exp, value.as_str())),
                XmlBaseCache::Uncomputed | XmlBaseCache::Empty => None,
            });
            match (ancestor_base, own_base) {
                (None, _) => {}
                (Some((qname, exp, anc)), None) => {
                    attrs.push(Attribute {
                        name: qname,
                        expanded: exp,
                        value: anc.into(),
                    });
                }
                (Some((_, _, anc)), Some(own)) => {
                    let bytes = anc.len().saturating_add(own.value.as_str().len());
                    charge(bytes as u64)?;
                    let value =
                        CanonicalizationEngine::signature_xml_base(&[anc, own.value.as_str()])
                            .expect("non-empty xml:base chain resolves");
                    attrs.retain(|a| a.expanded != own.expanded);
                    attrs.push(Attribute {
                        name: own.name,
                        expanded: own.expanded,
                        value: value.into(),
                    });
                }
            }
        }
    }
    Ok(XmlEvent::StartElement {
        name,
        expanded,
        attributes: attrs,
        namespaces,
        empty,
    })
}

fn populate_ancestor_xml_base(
    frames: &mut [Frame],
    names: &Interner,
    charge: &mut impl FnMut(u64) -> Result<()>,
) -> Result<()> {
    if frames.is_empty() {
        return Ok(());
    }
    let last_idx = frames.len() - 1;
    if matches!(frames[last_idx].xml_base_cache, XmlBaseCache::Uncomputed) {
        let cached_idx = frames[
            // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "frames[last_idx].xml_base_cache is already proven Uncomputed above, so rposition(!Uncomputed) skips last_idx identically")]
            ..last_idx
        ]
            .iter()
            .rposition(|f| !matches!(f.xml_base_cache, XmlBaseCache::Uncomputed));
        let start = cached_idx.map_or(0, |i| i + 1);
        let mut chain: Vec<&str> = Vec::new();
        let mut last_name: Option<(QName, ExpandedName)> = None;
        let mut chain_bytes = 0usize;
        if let Some(idx) = cached_idx
            && let XmlBaseCache::Resolved(qname, exp, value) = &frames[idx].xml_base_cache
        {
            chain.push(value.as_str());
            last_name = Some((*qname, *exp));
            chain_bytes = chain_bytes.saturating_add(value.len());
        }
        for frame in &frames[start..] {
            for attr in &frame.attributes {
                if
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "context::frame populates frame.attributes strictly with XML_NS_URI attributes")]
                attr.expanded.namespace == Some(Atom::XML_NS_URI)
                    && names.resolve(attr.expanded.local) == "base"
                {
                    let text = attr.value.as_str();
                    chain.push(text);
                    last_name = Some((attr.name, attr.expanded));
                    chain_bytes = chain_bytes.saturating_add(text.len());
                }
            }
        }
        if chain_bytes > 0 {
            charge(chain_bytes as u64)?;
        }
        frames[last_idx].xml_base_cache = last_name
            .and_then(|(qname, exp)| {
                CanonicalizationEngine::signature_xml_base(&chain)
                    .map(|value| XmlBaseCache::Resolved(qname, exp, value))
            })
            .unwrap_or(XmlBaseCache::Empty);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use alloc::vec;
    use core::iter;

    #[test]
    fn duplicate_detection_handles_each_side_of_the_small_input_boundary() {
        let mut scratch = Vec::new();
        for count in [7, 8, 9, 10] {
            assert!(!duplicates(&mut scratch, 0..count));
            for repeated_at in [0, count - 2] {
                assert!(duplicates(
                    &mut scratch,
                    (0..count).map(|value| if value == count - 1 {
                        repeated_at
                    } else {
                        value
                    }),
                ));
            }
        }
    }

    #[test]
    fn large_unique_inputs_do_not_use_quadratic_equality_scans() {
        use core::cell::Cell;
        use core::cmp::Ordering;

        #[derive(Clone, Copy)]
        struct Counted<'a> {
            value: usize,
            comparisons: &'a Cell<usize>,
        }

        impl PartialEq for Counted<'_> {
            fn eq(&self, other: &Self) -> bool {
                self.comparisons.set(self.comparisons.get() + 1);
                self.value == other.value
            }
        }

        impl Eq for Counted<'_> {}

        impl PartialOrd for Counted<'_> {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }

        impl Ord for Counted<'_> {
            fn cmp(&self, other: &Self) -> Ordering {
                self.comparisons.set(self.comparisons.get() + 1);
                self.value.cmp(&other.value)
            }
        }

        let comparisons = Cell::new(0);
        let count = 512;
        let values = (0..count).map(|index| Counted {
            value: (index * 73) % count,
            comparisons: &comparisons,
        });
        assert!(!duplicates(&mut Vec::new(), values));
        assert!(
            comparisons.get() <= 64 * count,
            "{} comparisons for {count} unique names",
            comparisons.get()
        );
    }

    #[test]
    fn inclusive_xml11_apex_resolves_only_xml_base_not_same_local_names_or_xml_lang() {
        let mut names = Interner::new();
        let root = names.intern("root");
        let base = names.intern("base");
        let lang = names.intern("lang");
        let p = names.intern("p");
        let uri = names.intern("urn:p");
        let attribute = |prefix, namespace, local, value: &'static str| Attribute {
            name: QName {
                prefix: Some(prefix),
                local,
            },
            expanded: ExpandedName::new(Some(namespace), local),
            value: value.into(),
        };
        let frames = [Frame {
            attributes: vec![
                attribute(Atom::XML, Atom::XML_NS_URI, base, "https://example.test/a/"),
                attribute(Atom::XML, Atom::XML_NS_URI, lang, "en"),
            ],
            ..Frame::default()
        }];
        let event = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::new(None, root),
            attributes: vec![
                attribute(p, uri, base, "literal"),
                attribute(Atom::XML, Atom::XML_NS_URI, lang, "fr"),
                attribute(Atom::XML, Atom::XML_NS_URI, base, "b/"),
            ],
            namespaces: Vec::new(),
            empty: true,
        };
        let mut frames = frames;
        let mut charged = 0u64;
        let XmlEvent::StartElement {
            attributes, empty, ..
        } = apex(
            StartTag::of(&event).unwrap(),
            &mut frames,
            CanonicalizationMode::InclusiveXml11,
            &names,
            &BTreeMap::new(),
            &mut |cost| {
                charged += cost;
                Ok(())
            },
        )
        .unwrap()
        else {
            unreachable!()
        };
        // First call populates ancestor cache (len("https://example.test/a/") = 23) plus
        // apex combination (23 + len("b/") = 25).
        assert_eq!(charged, 23 + 23 + 2);
        assert!(
            empty,
            "an empty apex must not consume a later end-element event"
        );
        for (namespace, local, expected) in [
            (Atom::XML_NS_URI, base, "https://example.test/a/b/"),
            (Atom::XML_NS_URI, lang, "fr"),
            (uri, base, "literal"),
        ] {
            assert_eq!(
                attributes
                    .iter()
                    .find(|a| a.expanded == ExpandedName::new(Some(namespace), local))
                    .unwrap()
                    .value
                    .as_str(),
                expected
            );
        }
    }

    #[test]
    fn inclusive_xml10_apex_ignores_and_does_not_populate_ancestor_xml_base() {
        let mut names = Interner::new();
        let root = names.intern("root");
        let base = names.intern("base");
        let attribute = |prefix, namespace, local, value: &'static str| Attribute {
            name: QName {
                prefix: Some(prefix),
                local,
            },
            expanded: ExpandedName::new(Some(namespace), local),
            value: value.into(),
        };
        let event = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::new(None, root),
            attributes: vec![attribute(Atom::XML, Atom::XML_NS_URI, base, "b/")],
            namespaces: Vec::new(),
            empty: true,
        };
        // With ancestor cache already populated, InclusiveXml10 must neither charge nor combine xml:base.
        let mut cached = [Frame {
            attributes: vec![attribute(
                Atom::XML,
                Atom::XML_NS_URI,
                base,
                "https://example.test/a/",
            )],
            xml_base_cache: XmlBaseCache::Resolved(
                QName {
                    prefix: Some(Atom::XML),
                    local: base,
                },
                ExpandedName::new(Some(Atom::XML_NS_URI), base),
                "https://example.test/a/".into(),
            ),
            ..Frame::default()
        }];
        let mut xml10_charged = 0u64;
        let XmlEvent::StartElement {
            attributes: xml10_attrs,
            ..
        } = apex(
            StartTag::of(&event).unwrap(),
            &mut cached,
            CanonicalizationMode::InclusiveXml10,
            &names,
            &BTreeMap::new(),
            &mut |cost| {
                xml10_charged += cost;
                Ok(())
            },
        )
        .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(xml10_charged, 0);
        assert_eq!(
            xml10_attrs
                .iter()
                .find(|a| a.expanded == ExpandedName::new(Some(Atom::XML_NS_URI), base))
                .unwrap()
                .value
                .as_str(),
            "b/"
        );

        // With uncomputed ancestor cache, InclusiveXml10 must leave cache Uncomputed and charge 0.
        let mut uncached = [Frame {
            attributes: vec![attribute(
                Atom::XML,
                Atom::XML_NS_URI,
                base,
                "https://example.test/a/",
            )],
            ..Frame::default()
        }];
        let mut uncached_charged = 0u64;
        apex(
            StartTag::of(&event).unwrap(),
            &mut uncached,
            CanonicalizationMode::InclusiveXml10,
            &names,
            &BTreeMap::new(),
            &mut |cost| {
                uncached_charged += cost;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(uncached_charged, 0);
        assert!(matches!(
            uncached[0].xml_base_cache,
            XmlBaseCache::Uncomputed
        ));
    }

    #[test]
    fn populate_ancestor_xml_base_tracks_cache_boundaries_and_exact_work_charges() {
        let mut names = Interner::new();
        let base = names.intern("base");
        let lang = names.intern("lang");
        let attribute = |prefix, namespace, local, value: &'static str| Attribute {
            name: QName {
                prefix: Some(prefix),
                local,
            },
            expanded: ExpandedName::new(Some(namespace), local),
            value: value.into(),
        };

        // 0-byte case: no xml:base attributes must never invoke charge.
        let mut empty_frames = [Frame {
            attributes: vec![attribute(Atom::XML, Atom::XML_NS_URI, lang, "en")],
            ..Frame::default()
        }];
        let mut calls = 0usize;
        populate_ancestor_xml_base(&mut empty_frames, &names, &mut |_| {
            calls += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 0);
        assert!(matches!(
            empty_frames[0].xml_base_cache,
            XmlBaseCache::Empty
        ));

        // 1-byte case: charges exactly 1 in a single call, and a second call is a cached no-op.
        let mut one_byte = [Frame {
            attributes: vec![attribute(Atom::XML, Atom::XML_NS_URI, base, "a")],
            ..Frame::default()
        }];
        let mut calls = 0usize;
        let mut total = 0u64;
        populate_ancestor_xml_base(&mut one_byte, &names, &mut |cost| {
            calls += 1;
            total += cost;
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(total, 1);
        populate_ancestor_xml_base(&mut one_byte, &names, &mut |cost| {
            calls += 1;
            total += cost;
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(total, 1);

        // 2-frame chain with cached relative base on frame 0 and relative base on frame 1:
        // must start at cached_idx + 1 so frame 0 ("a/") is not appended twice ("a/a/b/").
        let mut chain = [
            Frame {
                attributes: vec![attribute(Atom::XML, Atom::XML_NS_URI, base, "a/")],
                ..Frame::default()
            },
            Frame {
                attributes: vec![attribute(Atom::XML, Atom::XML_NS_URI, base, "b/")],
                ..Frame::default()
            },
        ];
        populate_ancestor_xml_base(&mut chain[..1], &names, &mut |_| Ok(())).unwrap();
        let mut chain_total = 0u64;
        populate_ancestor_xml_base(&mut chain, &names, &mut |cost| {
            chain_total += cost;
            Ok(())
        })
        .unwrap();
        assert_eq!(chain_total, 4);
        assert!(matches!(
            &chain[1].xml_base_cache,
            XmlBaseCache::Resolved(_, _, resolved) if resolved == "a/b/"
        ));

        // 2-frame chain where frame 0 is cached Resolved and frame 1 has NO xml:base:
        // frame 1 must inherit frame 0's cached name/value and charge frame 0's value length.
        let mut inherited = [
            Frame {
                attributes: vec![attribute(
                    Atom::XML,
                    Atom::XML_NS_URI,
                    base,
                    "https://example.test/x/",
                )],
                ..Frame::default()
            },
            Frame::default(),
        ];
        populate_ancestor_xml_base(&mut inherited[..1], &names, &mut |_| Ok(())).unwrap();
        let mut inherited_total = 0u64;
        populate_ancestor_xml_base(&mut inherited, &names, &mut |cost| {
            inherited_total += cost;
            Ok(())
        })
        .unwrap();
        assert_eq!(inherited_total, 23);
        assert!(matches!(
            &inherited[1].xml_base_cache,
            XmlBaseCache::Resolved(_, _, resolved) if resolved == "https://example.test/x/"
        ));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one shared fixture clusters reserved-binding validation, recycled-context cleanup, and exact resource boundaries"
    )]
    fn frames_validate_reserved_bindings_names_and_recycled_context() {
        let mut names = Interner::new();
        let root = names.intern("root");
        let other = names.intern("other");
        let p = names.intern("p");
        let uri = names.intern("urn:p");
        let lang = names.intern("lang");
        let tag = |attributes, namespaces| XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::new(None, root),
            attributes,
            namespaces,
            empty: false,
        };
        let mut scratch = ContextScratch::default();
        for (prefix, uri, valid) in [
            (Some(Atom::XML), Atom::XML_NS_URI, true),
            (Some(p), uri, true),
            (Some(Atom::XML), uri, false),
            (Some(p), Atom::XML_NS_URI, false),
            (None, Atom::XML_NS_URI, false),
            (Some(Atom::XMLNS), uri, false),
            (Some(p), Atom::XMLNS_NS_URI, false),
        ] {
            let event = tag(Vec::new(), vec![NamespaceBinding { prefix, uri }]);
            let mut bindings = BTreeMap::new();
            let result = frame(
                StartTag::of(&event).unwrap(),
                &names,
                &mut bindings,
                0,
                &mut scratch,
            );
            assert_eq!(result.is_ok(), valid, "{prefix:?} {uri:?}");
        }
        let event = tag(
            vec![Attribute {
                name: QName {
                    prefix: Some(Atom::XML),
                    local: lang,
                },
                expanded: ExpandedName::new(Some(Atom::XML_NS_URI), lang),
                value: "en".into(),
            }],
            vec![NamespaceBinding {
                prefix: Some(p),
                uri,
            }],
        );
        let mut bindings = BTreeMap::new();
        let saved = frame(
            StartTag::of(&event).unwrap(),
            &names,
            &mut bindings,
            0,
            &mut scratch,
        )
        .unwrap();
        assert_eq!(saved.size, "urn:p".len() + 32 + "en".len() + 64);
        scratch.recycle(saved);
        let empty = tag(Vec::new(), Vec::new());
        let saved = frame(
            StartTag::of(&empty).unwrap(),
            &names,
            &mut bindings,
            0,
            &mut scratch,
        )
        .unwrap();
        assert_eq!(saved.bindings.as_slice(), &[]);
        assert_eq!(saved.attributes.as_slice(), &[]);
        let mut bad = StartTag::of(&empty).unwrap();
        bad.expanded.local = other;
        assert_eq!(
            frame(bad, &names, &mut bindings, 0, &mut scratch)
                .unwrap_err()
                .context(),
            Some("event element namespace context does not match its expanded name")
        );
        let invalid_attribute = tag(
            vec![Attribute {
                name: QName::local(root),
                expanded: ExpandedName::new(None, other),
                value: "".into(),
            }],
            Vec::new(),
        );
        assert_eq!(
            frame(
                StartTag::of(&invalid_attribute).unwrap(),
                &names,
                &mut bindings,
                0,
                &mut scratch
            )
            .unwrap_err()
            .context(),
            Some("duplicate attribute or inconsistent event attribute namespace")
        );
        let boundary = tag(
            Vec::new(),
            vec![NamespaceBinding {
                prefix: Some(p),
                uri,
            }],
        );
        for slack in [31, 32, 33] {
            assert_eq!(
                frame(
                    StartTag::of(&boundary).unwrap(),
                    &names,
                    &mut bindings,
                    MAX_CONTEXT - "urn:p".len() - slack,
                    &mut scratch
                )
                .is_ok(),
                slack >= 32,
            );
        }
    }

    #[test]
    fn duplicate_scratch_handles_small_and_large_counts_without_stale_keys() {
        let mut scratch = Vec::new();
        assert!(!duplicates(&mut scratch, [1, 2, 3].into_iter()));
        assert!(!duplicates(&mut scratch, [1, 2].into_iter()));
        assert!(duplicates(&mut scratch, [1, 2, 1].into_iter()));
        assert!(!duplicates(&mut scratch, (0..16).map(|value| value + 20)));
        assert!(duplicates(&mut scratch, (0..16).map(|value| value % 15)));
        assert!(!duplicates(&mut scratch, [0].into_iter()));
        assert!(!duplicates(&mut scratch, [].into_iter()));
    }

    #[test]
    fn context_accounting_checks_every_intermediate_before_retention() {
        assert_eq!(context_size(0, [], []).unwrap(), 0);
        assert_eq!(
            context_size(32, [(MAX_CONTEXT - 96, 32)], [(0, 32)]).unwrap(),
            MAX_CONTEXT - 32
        );
        for (used, namespace, attribute) in [
            (0, (MAX_CONTEXT - 31, 32), (0, 0)),
            (MAX_CONTEXT, (0, 0), (1, 0)),
            (MAX_CONTEXT + 1, (0, 0), (0, 0)),
            (0, (usize::MAX, 32), (0, 0)),
            (0, (0, 0), (usize::MAX, 64)),
            (0, (usize::MAX - 31, 32), (0, 0)),
        ] {
            assert_eq!(
                context_size(used, [namespace], [attribute])
                    .unwrap_err()
                    .context(),
                Some("streaming signature open-element context limit exceeded")
            );
        }
        let borrowed_lengths = iter::repeat_n((1024 * 1024, 64), 4096);
        assert_eq!(
            context_size(0, [], borrowed_lengths).unwrap_err().context(),
            Some("streaming signature open-element context limit exceeded")
        );
    }

    #[test]
    fn opening_a_frame_accounts_for_retained_ancestor_context() {
        let mut names = Interner::new();
        let root = names.intern("r");
        let attribute = names.intern("a");
        let event = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            attributes: vec![Attribute {
                name: QName::local(attribute),
                expanded: ExpandedName::no_namespace(attribute),
                value: "value".into(),
            }],
            namespaces: Vec::new(),
            empty: false,
        };
        let tag = StartTag::of(&event).unwrap();
        let size = "value".len() + 64;
        for extra in [0, 1] {
            let result = frame(
                tag,
                &names,
                &mut BTreeMap::new(),
                MAX_CONTEXT - size + extra,
                &mut ContextScratch::default(),
            );
            if extra == 0 {
                assert_eq!(result.unwrap().size, size);
            } else {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("streaming signature open-element context limit exceeded")
                );
            }
        }
    }
}
