use crate::dom::NodeSource;
use alloc::vec::Vec;

use crate::dom::{Navigator, NodeHandle};
use crate::schematron::model::Rule;
use crate::xpath::{Context, MaterializationBudget};
use alloc::vec;

pub(super) fn collect(
    root: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    rules: &[Rule],
    context: &Context,
    budget: &MaterializationBudget,
) -> crate::Result<Option<Vec<Option<Vec<NodeHandle>>>>> {
    let doc = root.document();
    if rules.len() < 8 || root != crate::dom::NodeRef::from_position(doc, doc.storage_root()) {
        return Ok(None);
    }
    crate::xpath::MatcherGroups::rules(
        vec![0; rules.len()].into_boxed_slice(),
        rules.iter().enumerate().filter_map(|(index, rule)| {
            rule.context
                .literal_attribute_pattern(|prefix| context.namespace(prefix))
                .map(|(element, attribute, value)| (index, element, Some((attribute, value))))
        }),
    )
    .collect(root, budget)
}

#[cfg(test)]
mod test_shared_rule_contexts {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::*;
    use crate::NodeKind;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{Value, XPath};
    use alloc::borrow::Cow;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    use core::cmp;
    use core::fmt::Write;
    use core::sync::atomic::{AtomicUsize, Ordering};

    struct RootReads<'a> {
        document: &'a Document,
        calls: AtomicUsize,
    }

    macro_rules! forward_root_reads {
        ($($method:ident($($arg:ident: $ty:ty),*) -> $result:ty;)*) => {$(
            fn $method(&self, $($arg: $ty),*) -> $result {
                self.document.$method($($arg),*)
            }
        )*};
    }

    impl crate::dom::NodeStorage for RootReads<'_> {
        fn local_root(&self) -> usize {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.document.storage_root()
        }

        forward_root_reads! {
            local_len() -> usize;
            local_resolve(handle: NodeHandle) -> Result<usize, crate::dom::NodeAccessError>;
            local_handle(position: usize) -> NodeHandle;
            local_kind(c: usize) -> NodeKind;
            local_parent(c: usize) -> Option<usize>;
            local_first_child(c: usize) -> Option<usize>;
            local_next_sibling(c: usize) -> Option<usize>;
            local_prev_sibling(c: usize) -> Option<usize>;
            local_first_attribute(c: usize) -> Option<usize>;
            local_next_attribute(c: usize) -> Option<usize>;
            local_first_namespace(c: usize) -> Option<usize>;
            local_next_namespace(c: usize) -> Option<usize>;
            local_document_order(a: usize, b: usize) -> cmp::Ordering;
            local_expanded_name(c: usize) -> Option<crate::ExpandedName>;
            local_qname(c: usize) -> Option<crate::QName>;
            local_interner() -> &crate::Interner;
            local_string_value(c: usize) -> Cow<'_, str>;
            local_pi_target(c: usize) -> Option<&str>;
            local_namespace_node_name(c: usize) -> Option<&str>;
            local_namespace_binding(c: usize) -> Option<(Option<crate::Atom>, crate::Atom)>;
        }
        #[cfg(feature = "readwrite-dom")]
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.document.storage_same_node(a, b)
        }
    }

    #[test]
    fn dec12_grouping_threshold_preserves_fallback_below_eight() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><item bucket='a'/></r>",
        ))
        .unwrap();
        for count in 0..=9 {
            let rules = (0..count)
                .map(|_| Rule {
                    context: XPath::compile("//item[@bucket='a']").unwrap(),
                    context_src: "item[@bucket='a']".into(),
                    lets: Vec::new(),
                    assertions: Vec::new(),
                })
                .collect::<Vec<_>>();
            let result = collect(
                doc.root().as_node(),
                &rules,
                &Context::new(),
                &MaterializationBudget::default(),
            )
            .unwrap();
            if count < 8 {
                assert!(result.is_none(), "count={count}");
                let provider = RootReads {
                    document: &doc,
                    calls: AtomicUsize::new(0),
                };
                let root = crate::dom::NodeRef::from_position(&provider, doc.storage_root());
                provider.calls.store(0, Ordering::Relaxed);
                assert!(
                    collect(
                        root,
                        &rules,
                        &Context::new(),
                        &MaterializationBudget::default()
                    )
                    .unwrap()
                    .is_none()
                );
                assert_eq!(
                    provider.calls.load(Ordering::Relaxed),
                    0,
                    "below-threshold fallback must not ask the provider for a shared-walk root: {count}"
                );
            } else {
                let expected = doc
                    .document_element()
                    .unwrap()
                    .as_node()
                    .child_elements()
                    .next()
                    .unwrap()
                    .as_node()
                    .handle();
                assert_eq!(
                    result.unwrap(),
                    vec![Some(vec![expected]); count],
                    "count={count}"
                );
            }
        }
    }

    #[test]
    fn bare_rule_groups_keep_first_rule_ownership_with_literal_contexts() {
        let mut source = String::from(
            "<schema xmlns='http://purl.oclc.org/dsdl/schematron'><pattern>\
             <rule context=\"item[@bucket='a']\"><report id='literal' test='true()'>hit</report></rule>\
             <rule context='item'><report id='bare' test='true()'>hit</report></rule>",
        );
        for index in 2..8 {
            write!(
                source,
                "<rule context='item'><report id='late{index}' test='true()'>late</report></rule>"
            )
            .unwrap();
        }
        source.push_str("</pattern></schema>");
        let schema = crate::schematron::test_compile::compile_schema(&source, |_| None).unwrap();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<root><item bucket='a'/><item bucket='b'/><item/></root>",
        ))
        .unwrap();
        let report = schema.collect_validation(&doc).unwrap();
        assert_eq!(
            report
                .messages()
                .map(|message| message.id())
                .collect::<Vec<_>>(),
            [Some("literal"), Some("bare"), Some("bare")]
        );
    }

    #[test]
    fn later_general_context_errors_are_not_hidden_by_grouped_rule_ownership() {
        let mut source =
            String::from("<schema xmlns='http://purl.oclc.org/dsdl/schematron'><pattern>");
        for index in 0..8 {
            write!(
                source,
                "<rule context='item'><report id='r{index}' test='true()'>hit</report></rule>"
            )
            .unwrap();
        }
        source.push_str(
            "<rule context='item[$missing]'><report test='true()'>late</report></rule>\
             </pattern></schema>",
        );
        let schema = crate::schematron::test_compile::compile_schema(&source, |_| None).unwrap();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<root><item/></root>",
        ))
        .unwrap();
        let error = schema
            .collect_validation(&doc)
            .expect_err("later context must still run");
        assert!(format!("{error}").contains("missing"), "{error}");
    }

    #[test]
    fn prepared_namespaces_use_final_declarations_and_implicit_xml_binding() {
        use crate::compile::CompilationStep;
        use crate::schematron::{Schematron, ValidationItem};
        use crate::stream::adapters::StringEventReader;
        let mut source = String::from("<schema><ns prefix='p' uri='urn:wrong'/><pattern>");
        for i in 0..8 {
            write!(source, "<rule context=\"p:item[@xml:lang='en']\"><report id='r{i}' test='true()'>hit</report></rule>").unwrap();
        }
        source.push_str("</pattern><ns prefix='p' uri='urn:right'/></schema>");
        let CompilationStep::Complete(schema) =
            Schematron::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                .unwrap()
        else {
            panic!("unexpected document request")
        };
        for input in [
            "<root xmlns:q='urn:right'><q:item xml:lang='en'/></root>",
            "<root xmlns:q='urn:right'><q:item xml:lang='fr'/><q:item xml:lang='en'/></root>",
        ] {
            let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
            let findings = schema
                .validate(&doc)
                .collect::<crate::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(findings.len(), 1);
            let ValidationItem::Message(message) = &findings[0] else {
                panic!("unexpected request")
            };
            assert_eq!(message.id(), Some("r0"));
        }
    }

    #[test]
    fn too_few_eligible_contexts_use_normal_evaluation() {
        let doc = Document::parse(StringEventReader::from_str(
            "<catalog><item bucket='a'/></catalog>",
        ))
        .unwrap();
        let contexts = ["item[@bucket='a']"; 7]
            .into_iter()
            .chain(["item[@bucket='a' and position()=1]"]);
        let rules = contexts
            .map(|context| Rule {
                context: XPath::compile(format!("//{context}")).unwrap(),
                context_src: context.into(),
                lets: Vec::new(),
                assertions: Vec::new(),
            })
            .collect::<Vec<_>>();
        assert!(
            collect(
                crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                &rules,
                &Context::new(),
                &MaterializationBudget::default()
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn grouped_selective_contexts_match_xpath_and_broad_context_falls_back() {
        let doc = Document::parse(StringEventReader::from_str(r#"<catalog xmlns:p="urn:p"><item bucket="a"/><p:item bucket="a"/><item bucket="b"/><item bucket="a"/><item bucket="other"/></catalog>"#))
    .unwrap();
        let contexts = [
            "item[@bucket='a']",
            "item[@bucket='b']",
            "item[@bucket='a']",
            "item[@bucket='c']",
            "item[@bucket='d']",
            "item[@bucket='e']",
            "item[@bucket='f']",
            "item[@bucket='g']",
            "item[@bucket='a' and position()=1]",
        ];
        let rules: Vec<_> = contexts
            .iter()
            .map(|context| Rule {
                context: XPath::compile(format!("//{context}")).unwrap(),
                context_src: (*context).into(),
                lets: Vec::new(),
                assertions: Vec::new(),
            })
            .collect();
        let matched = collect(
            crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
            &rules,
            &Context::new(),
            &MaterializationBudget::default(),
        )
        .unwrap()
        .unwrap();
        for (index, rule) in rules.iter().enumerate() {
            let expected = rule
                .context
                .evaluate_with(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &Context::new(),
                )
                .unwrap();
            if index + 1 == rules.len() {
                assert!(matched[index].is_none());
            } else {
                assert_eq!(
                    matched[index]
                        .as_ref()
                        .map(|nodes| Value::Nodes(nodes.clone())),
                    Some(expected)
                );
            }
        }
        let broad = Rule {
            context: XPath::compile("//item").unwrap(),
            context_src: "item".into(),
            lets: Vec::new(),
            assertions: Vec::new(),
        };
        let mut mixed = rules;
        mixed.push(broad);
        assert!(
            collect(
                crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                &mixed,
                &Context::new(),
                &MaterializationBudget::default()
            )
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn grouped_contexts_keep_first_rule_and_report_order() {
        let mut schema =
            String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern>"#);
        for (index, bucket) in ["a", "b", "a", "c", "d", "e", "f", "g"]
            .into_iter()
            .enumerate()
        {
            write!(
            schema,
            r#"<rule context="item[@bucket='{bucket}']"><report id="r{index}" test="true()">hit</report></rule>"#
        ).unwrap();
        }
        schema.push_str("</pattern></schema>");
        let compiled = crate::schematron::test_compile::compile_schema(&schema, |_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str(r#"<catalog xmlns:p="urn:p"><item bucket="a"/><p:item bucket="a"/><item bucket="b"/><item bucket="a"/></catalog>"#))
    .unwrap();
        let report = compiled.collect_validation(&doc).unwrap();
        assert_eq!(
            report
                .messages()
                .map(|message| message.id())
                .collect::<Vec<_>>(),
            [Some("r0"), Some("r1"), Some("r0")]
        );
    }

    #[cfg(test)]
    use crate::schematron::test_support::CollectValidation;

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "paired rule-context and budget assertions"
    )]
    fn expanded_names_use_the_rule_context_not_source_prefixes() {
        let doc = Document::parse(StringEventReader::from_str(
            "<root xmlns:p='urn:wrong' xmlns:q='urn:records' xmlns:a='urn:attrs'>\
         <q:record a:kind='a' kind='plain'/><p:record a:kind='a'/>\
         <record kind='a'/><q:record kind='a'/><q:record a:kind='b'/>\
         <q:record xml:lang='en'/></root>",
        ))
        .unwrap();
        let contexts = [
            "p:record[@a:kind='a']",
            "p:record[@a:kind='b']",
            "p:record [ @a:kind = \"a\" ]",
            "p:record[@kind='a']",
            "record[@kind='a']",
            "p:record[@kind='plain']",
            "p:record[@xml:lang='en']",
            "p:record[@a:kind='missing']",
            "p:record",
            "p:record[@a:kind='a'][1]",
            "p:record[@a:kind=$missing]",
            "missing:record[@kind='a']",
            "p:record[@missing:kind='a']",
            "p:record[@a:kind='a' or @kind='a']",
        ];
        let rules = contexts
            .iter()
            .map(|context| Rule {
                context: XPath::compile(format!("//{context}")).unwrap(),
                context_src: (*context).into(),
                lets: Vec::new(),
                assertions: Vec::new(),
            })
            .collect::<Vec<_>>();
        for uri in ["urn:records", "urn:wrong"] {
            let context = Context::new()
                .with_namespace("p", uri)
                .with_namespace("a", "urn:attrs");
            let matched = collect(
                doc.root().as_node(),
                &rules,
                &context,
                &MaterializationBudget::default(),
            )
            .unwrap()
            .unwrap();
            for (index, rule) in rules.iter().enumerate() {
                if index < 8 {
                    let expected = rule
                        .context
                        .evaluate_with(doc.root().as_node(), &context)
                        .unwrap();
                    assert_eq!(
                        Some(expected),
                        matched[index].clone().map(Value::Nodes),
                        "{}",
                        rule.context_src
                    );
                } else {
                    assert!(matched[index].is_none(), "{}", rule.context_src);
                }
            }
            collect(
                doc.root().as_node(),
                &rules,
                &context,
                &MaterializationBudget::new(0),
            )
            .unwrap_err();
            let element = doc
                .root()
                .as_node()
                .descendants()
                .find(|node| node.kind() == NodeKind::Element)
                .unwrap();
            assert!(
                collect(element, &rules, &context, &MaterializationBudget::default())
                    .unwrap()
                    .is_none()
            );
        }
        let context = Context::new()
            .with_namespace("p", "urn:records")
            .with_namespace("a", "urn:attrs");
        let many = Document::parse(StringEventReader::from_str(&format!(
            "<root xmlns:q='urn:records' xmlns:b='urn:attrs'>{}</root>",
            "<q:record b:kind='a'/>".repeat(400)
        )))
        .unwrap();
        collect(
            doc.root().as_node(),
            &rules,
            &context,
            &MaterializationBudget::new(4096),
        )
        .unwrap();
        collect(
            many.root().as_node(),
            &rules,
            &context,
            &MaterializationBudget::new(4096),
        )
        .unwrap_err();
    }

    #[test]
    fn small_patterns_share_one_walk_with_the_results_of_context_evaluation() {
        let schema = "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>\
             <phase id='odd'><active pattern='p1'/><active pattern='p3'/></phase>\
             <pattern id='p0'><rule context=\"item[@kind='a']\"><report id='p0-a' test='true()'>a</report></rule>\
             <rule context='item'><report id='p0-item' test='true()'>item</report></rule></pattern>\
             <pattern id='p1'><rule context='item'><report id='p1-item' test='true()'>item</report></rule>\
             <rule context=\"item[@kind='a']\"><report id='p1-a' test='true()'>never</report></rule></pattern>\
             <pattern id='p2'><rule context='other'><report id='p2-other' test='true()'>other</report></rule></pattern>\
             <pattern id='p3'><rule context=\"other[@kind='b']\"><report id='p3-b' test='true()'>b</report></rule>\
             <rule context='item'><report id='p3-item' test='true()'>item</report></rule></pattern>\
             </schema>";
        let general = schema
            .replace("']\"", "'][true()]\"")
            .replace("context='item'", "context='item[true()]'")
            .replace("context='other'", "context='other[true()]'");
        let grouped = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();
        let general = crate::schematron::test_compile::compile_schema(&general, |_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str(
            "<root><item kind='a'/><other kind='b'/><item/><other/></root>",
        ))
        .unwrap();
        for phase in ["#ALL", "odd"] {
            let options = crate::schematron::ValidationOptions::default().with_phase(phase);
            let actual = grouped
                .collect_validation_with_options(&doc, &options)
                .unwrap();
            let expected = general
                .collect_validation_with_options(&doc, &options)
                .unwrap();
            assert!(actual.messages().eq(expected.messages()), "{phase}");
            let ids = actual
                .messages()
                .map(|message| message.id().unwrap())
                .collect::<Vec<_>>();
            if phase == "odd" {
                assert_eq!(ids, ["p1-item", "p3-item", "p3-b", "p1-item", "p3-item"]);
            } else {
                assert_eq!(ids.len(), 9, "{ids:?}");
            }
        }
    }

    #[test]
    fn renamed_namespace_groups_preserve_ownership_with_broad_and_mixed_rules() {
        let mut schema = String::from(
            "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>\
         <ns prefix='p' uri='urn:records'/><ns prefix='a' uri='urn:attrs'/><pattern>\
         <rule context=\"p:record[@a:kind='a'][1]\"><report id='first' test='true()'>first</report></rule>",
        );
        for (index, value) in ["a", "b", "a", "c", "d", "e", "f", "g"].iter().enumerate() {
            write!(schema, "<rule context=\"p:record[@a:kind='{value}']\"><report id='r{index}' test='true()'>hit</report></rule>").unwrap();
        }
        schema.push_str("<rule context='p:record'><report id='broad' test='true()'>broad</report></rule></pattern>\
        <pattern><rule context='p:record'><report id='other-pattern' test='true()'>other</report></rule></pattern></schema>");
        let general = schema.replace("']\"", "'][true()]\"");
        let grouped = crate::schematron::test_compile::compile_schema(&schema, |_| None).unwrap();
        let general = crate::schematron::test_compile::compile_schema(&general, |_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str(
            "<root xmlns:p='urn:wrong' xmlns:q='urn:records' xmlns:b='urn:attrs'>\
         <q:record b:kind='a'/><q:record b:kind='b'/><q:record b:kind='a'/>\
         <q:record b:kind='other'/><p:record b:kind='a'/></root>",
        ))
        .unwrap();
        let actual = grouped.collect_validation(&doc).unwrap();
        let expected = general.collect_validation(&doc).unwrap();
        assert!(actual.messages().eq(expected.messages()));
        assert_eq!(
            actual
                .messages()
                .map(|message| message.id().unwrap())
                .collect::<Vec<_>>(),
            [
                "first",
                "other-pattern",
                "r1",
                "other-pattern",
                "r0",
                "other-pattern",
                "broad",
                "other-pattern"
            ]
        );
    }
}
