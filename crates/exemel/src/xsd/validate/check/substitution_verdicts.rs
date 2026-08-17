//! Substitution-group verdicts computed once per prepared schema.

use super::super::expanded_key::is_expanded_key;
use super::*;

/// The most (head, member) pairs to precompute; larger graphs keep the per-child derivation walk.
const MAX_PAIRS: usize = 16_384;

struct Head {
    key: Box<str>,
    /// The head's named type key, or `None` for an anonymous type.
    type_key: Option<Box<str>>,
    extension: bool,
    restriction: bool,
}

impl Head {
    fn describes(&self, decl: &ElementDecl) -> bool {
        decl.block.extension == self.extension
            && decl.block.restriction == self.restriction
            && match (&decl.type_ref, &self.type_key) {
                (TypeRef::Named { ns, local, .. }, Some(key)) => {
                    is_expanded_key(key, ns.as_deref(), local)
                }
                (TypeRef::Inline(_), None) => true,
                _ => false,
            }
    }
}

/// Whether each transitive substitution-group member may stand for each head it belongs to: it is
/// not abstract, and the head does not block the derivation of its type.
pub(in crate::xsd::validate) struct SubstitutionVerdicts {
    heads: Vec<Head>,
    members: BTreeMap<Box<str>, Box<[(u32, bool)]>>,
}

impl SubstitutionVerdicts {
    /// The verdicts for every head and transitive member, or `None` when a head has no global
    /// declaration or the pairs exceed [`MAX_PAIRS`].
    pub(super) fn new<N: Navigator + ?Sized>(checker: &Checker<'_, N>) -> Option<Self> {
        let schema = checker.schema;
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An empty precomputed table rejects every substitution exactly as the generic walk of an empty substitution graph")]
        schema.substitutions.is_empty() {
            return None;
        }
        let mut heads = Vec::with_capacity(schema.substitutions.len());
        let mut members: BTreeMap<&str, Vec<(u32, bool)>> = BTreeMap::new();
        let mut pairs = 0_usize;
        for head_key in schema.substitutions.keys() {
            let head = schema.element_by_key(head_key)?;
            let index =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Compiled substitution heads each have at least one member, so the MAX_PAIRS bound keeps the number of prior heads below 16384 and thus within u32")]
                u32::try_from(heads.len()).ok()?;
            let mut visited = BTreeSet::from([head_key.as_str()]);
            let mut stack = vec![head_key.as_str()];
            while let Some(name) = stack.pop() {
                let Some(children) = schema.substitutions.get(name) else {
                    continue;
                };
                for member in children {
                    if !visited.insert(member.as_str()) {
                        continue;
                    }
                    pairs += 1;
                    if pairs > MAX_PAIRS {
                        return None;
                    }
                    let matches = !schema
                        .element_by_key(member)
                        .is_some_and(|decl| decl.is_abstract)
                        && !checker.substitution_derivation_blocked(head, member);
                    members.entry(member).or_default().push((index, matches));
                    stack.push(member);
                }
            }
            heads.push(Head {
                key: Box::from(head_key.as_str()),
                type_key: match &head.type_ref {
                    TypeRef::Named { ns, local, .. } => {
                        Some(expanded_key(ns.as_deref(), local).into_boxed_str())
                    }
                    TypeRef::Inline(_) => None,
                },
                extension: head.block.extension,
                restriction: head.block.restriction,
            });
        }
        Some(Self {
            heads,
            members: members
                .into_iter()
                .map(|(member, heads)| (Box::from(member), heads.into_boxed_slice()))
                .collect(),
        })
    }

    /// Whether `child_key` may substitute for the element reference `decl`, which names a
    /// substitution head other than the child, or `None` when `decl` differs from the global head
    /// declaration in its block or type and the verdict must be computed.
    pub(super) fn verdict(&self, decl: &ElementDecl, child_key: &str) -> Option<bool> {
        let Some(heads) = self.members.get(child_key) else {
            return Some(false);
        };
        for &(index, matches) in heads {
            let head = &self.heads[index as usize];
            if is_expanded_key(&head.key, decl.namespace.as_deref(), &decl.name) {
                return head.describes(decl).then_some(matches);
            }
        }
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::format_push_string,
        reason = "generated derivation-boundary fixture"
    )]
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::super::super::parse::compile;
    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;

    #[test]
    fn campaign_anonymous_substitution_heads_require_both_block_flags_to_match() {
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="h"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:element></xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let mut declaration = schema.element_by(None, "h").unwrap().clone();
        assert!(matches!(declaration.type_ref, TypeRef::Inline(_)));
        let head = Head {
            key: Box::from("\u{1f}h"),
            type_key: None,
            extension: false,
            restriction: false,
        };
        assert!(head.describes(&declaration));
        declaration.block.restriction = true;
        assert!(!head.describes(&declaration));
        declaration.block.restriction = false;
        declaration.block.extension = true;
        assert!(!head.describes(&declaration));
    }

    #[test]
    fn latest_pair_bound_counts_distinct_transitive_members_and_keeps_siblings() {
        let mut source = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for index in 0..182 {
            source.push_str(&format!(
                r#"<xs:element name="e{index}" type="xs:string"/>"#
            ));
        }
        source.push_str("</xs:schema>");
        let mut schema = compile(&source, &|_| None).unwrap();
        for index in 0..180 {
            schema.substitutions.insert(
                format!("\u{1f}e{index}"),
                BTreeSet::from([format!("\u{1f}e{}", index + 1)]),
            );
        }
        schema
            .substitutions
            .insert("\u{1f}e181".into(), BTreeSet::from(["\u{1f}e87".into()]));
        let document = Document::parse(StringEventReader::from_str("<e0/>")).unwrap();
        assert!(SubstitutionVerdicts::new(&Checker::new(&schema, &document)).is_some());
        schema
            .substitutions
            .get_mut("\u{1f}e0")
            .unwrap()
            .insert("\u{1f}e2".into());
        assert!(
            SubstitutionVerdicts::new(&Checker::new(&schema, &document)).is_some(),
            "a duplicate edge does not use another pair"
        );
        schema
            .substitutions
            .insert("\u{1f}e181".into(), BTreeSet::from(["\u{1f}e86".into()]));
        assert!(
            SubstitutionVerdicts::new(&Checker::new(&schema, &document)).is_none(),
            "one additional transitive member exceeds the allowance"
        );
        schema.substitutions.clear();
        schema.substitutions.insert(
            "\u{1f}e0".into(),
            BTreeSet::from(["\u{1f}e1".into(), "\u{1f}e2".into()]),
        );
        schema.substitutions.insert(
            "\u{1f}e1".into(),
            BTreeSet::from(["\u{1f}e2".into(), "\u{1f}e3".into()]),
        );
        let verdicts = SubstitutionVerdicts::new(&Checker::new(&schema, &document)).unwrap();
        let mut head = schema.element_by_key("\u{1f}e0").unwrap().clone();
        head.reference = true;
        assert_eq!(verdicts.verdict(&head, "\u{1f}e1"), Some(true));
        assert_eq!(verdicts.verdict(&head, "\u{1f}e2"), Some(true));
        assert_eq!(verdicts.verdict(&head, "\u{1f}e3"), Some(true));
        assert_eq!(verdicts.members["\u{1f}e2"].len(), 2);
    }

    /// Heads with and without `block`, a head type with `block`, simple and complex member types
    /// derived by extension, restriction, and multi-step chains, an anonymous member type, an
    /// abstract member, and a transitive member.
    const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:s" xmlns="urn:s" elementFormDefault="qualified">
      <xs:complexType name="Base"><xs:simpleContent><xs:extension base="xs:string">
        <xs:attribute name="a" type="xs:string"/>
      </xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="Ext"><xs:simpleContent><xs:extension base="Base">
        <xs:attribute name="b" type="xs:string"/>
      </xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="Res"><xs:simpleContent><xs:restriction base="Base">
        <xs:maxLength value="8"/>
      </xs:restriction></xs:simpleContent></xs:complexType>
      <xs:complexType name="ExtRes"><xs:simpleContent><xs:restriction base="Ext">
        <xs:maxLength value="4"/>
      </xs:restriction></xs:simpleContent></xs:complexType>
      <xs:complexType name="Guarded" block="restriction"><xs:simpleContent>
        <xs:extension base="xs:string"/>
      </xs:simpleContent></xs:complexType>
      <xs:complexType name="GuardedRes"><xs:simpleContent><xs:restriction base="Guarded">
        <xs:maxLength value="2"/>
      </xs:restriction></xs:simpleContent></xs:complexType>
      <xs:simpleType name="Small"><xs:restriction base="xs:integer">
        <xs:maxInclusive value="9"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="open" type="Base"/>
      <xs:element name="noExt" type="Base" block="extension"/>
      <xs:element name="noRes" type="Base" block="restriction"/>
      <xs:element name="guarded" type="Guarded"/>
      <xs:element name="number" type="xs:decimal" block="restriction"/>
      <xs:element name="numberOpen" type="xs:decimal"/>
      <xs:element name="same" substitutionGroup="open noExt noRes"/>
      <xs:element name="ext" type="Ext" substitutionGroup="open noExt noRes"/>
      <xs:element name="res" type="Res" substitutionGroup="open noExt noRes"/>
      <xs:element name="extRes" type="ExtRes" substitutionGroup="ext"/>
      <xs:element name="abstract" type="Base" abstract="true" substitutionGroup="open"/>
      <xs:element name="inline" substitutionGroup="open noExt noRes">
        <xs:complexType><xs:simpleContent><xs:extension base="Base">
          <xs:attribute name="c" type="xs:string"/>
        </xs:extension></xs:simpleContent></xs:complexType>
      </xs:element>
      <xs:element name="guardedRes" type="GuardedRes" substitutionGroup="guarded"/>
      <xs:element name="integer" type="xs:integer" substitutionGroup="number numberOpen"/>
      <xs:element name="small" type="Small" substitutionGroup="number numberOpen"/>
    </xs:schema>"#;

    #[test]
    fn verdicts_match_the_derivation_walk() {
        let mut schema = compile(SCHEMA, &|_| None).unwrap();
        let verdicts = schema.preparation.substitution_verdicts.take().unwrap();
        let doc = Document::parse(StringEventReader::from_str("<x/>")).unwrap();
        let node = NodeRef::new(
            &doc,
            doc.document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
        );
        let checker = Checker::new(&schema, &doc);
        let mut allowed = 0;
        let mut refused = 0;
        for head_key in schema.substitutions.keys() {
            let mut reference = schema.element_by_key(head_key).unwrap().clone();
            reference.reference = true;
            for child_key in schema.elements.keys().filter(|key| *key != head_key) {
                let expected = checker.element_particle_matches(&reference, child_key, node);
                assert_eq!(
                    verdicts.verdict(&reference, child_key),
                    Some(expected),
                    "{head_key} / {child_key}"
                );
                if expected {
                    allowed += 1;
                } else if schema.can_substitute(head_key, child_key) {
                    refused += 1;
                }
            }
            if schema.can_substitute(head_key, "urn:s\u{1f}extRes") {
                reference.block.extension = !reference.block.extension;
                assert_eq!(verdicts.verdict(&reference, "urn:s\u{1f}extRes"), None);
            }
        }
        assert_eq!((allowed, refused), (13, 9));

        let mut retyped = schema.element_by_key("urn:s\u{1f}open").unwrap().clone();
        retyped.reference = true;
        retyped.type_ref = TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(
            SimpleType::atomic(BuiltIn::String),
        ))));
        assert_eq!(
            verdicts.verdict(&retyped, "urn:s\u{1f}ext"),
            None,
            "a head retyped with an anonymous type is not the precomputed one"
        );
    }
}
