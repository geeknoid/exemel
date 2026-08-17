use crate::NodeKind;
use crate::dom::{Navigator, NodeRef};
use crate::xpath::MatcherGroups;
use crate::xslt::pattern_alt::PatternAlt;
use crate::xslt::template::Template;
use crate::xslt::transform::{NodeIndex, Workspace};
use alloc::boxed::Box;
#[cfg(test)]
use alloc::vec::Vec;

type Name<'a> = (Option<&'a str>, &'a str);
type SimpleMatcher<'a> = (Name<'a>, Option<(Name<'a>, &'a str)>);

#[derive(Default)]
pub(super) struct SharedTemplateIndex {
    pub(super) first: Option<usize>,
    pub(super) groups: MatcherGroups,
    pub(super) lazy_names: Box<[u32]>,
    /// The element name that every template from `first` on matches, when there are at least eight.
    identical_tail: Option<(Option<Box<str>>, Box<str>)>,
}

impl SharedTemplateIndex {
    pub(super) fn compile(templates: &[Template], sheet: &(impl Navigator + ?Sized)) -> Self {
        if templates.len() < 8 {
            // Ungrouped bare-name matches have no materialization charges to emulate.
            return Self {
                lazy_names: templates
                    .iter()
                    .enumerate()
                    .filter(|(_, template)| {
                        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "A validated single ElementName alternative cannot contain key(); uses_key is false for every matcher admitted here.")]
                        !template.uses_key
                            && matches!(template.matcher.as_ref(), [PatternAlt::ElementName { .. }])
                    })
                    .map(|(index, _)| u32::try_from(index).expect("fewer than eight templates"))
                    .collect(),
                ..Self::default()
            };
        }
        let descriptors = || {
            templates
                .iter()
                .enumerate()
                .filter_map(|(index, template)| {
                    simple_matcher(template, NodeRef::new(sheet, template.body))
                        .map(|(name, bucket)| (index, name, bucket))
                })
        };
        let first = descriptors().next().map(|(index, _, _)| index);
        let identical_tail = first.and_then(|start| {
            let [PatternAlt::ElementName { namespace, local }] = templates[start].matcher.as_ref()
            else {
                return None;
            };
            (templates.len() - start >= 8
                && templates[
                    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The first matcher was destructured above as the very namespace/local pair tested by all(); omitting that tautologically matching first entry cannot change all().")]
                    start..
                ]
                    .iter()
                    .all(|template| {
                        matches!(
                            template.matcher.as_ref(),
                            [PatternAlt::ElementName { namespace: other_ns, local: other_local }]
                                if other_ns == namespace && other_local == local
                        )
                    }))
            .then(|| (namespace.clone(), local.clone()))
        });
        Self {
            first,
            groups: if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With an identical tail, primary-root indexing always succeeds and bypasses groups; secondary-document preparation bypasses group collection altogether.")]
            identical_tail.is_some() {
                MatcherGroups::default()
            } else {
                MatcherGroups::templates(templates.len(), descriptors())
            },
            identical_tail,
            lazy_names: Box::default(),
        }
    }
}

fn simple_matcher<'a>(
    template: &'a Template,
    owner: NodeRef<'a, impl Navigator + ?Sized>,
) -> Option<SimpleMatcher<'a>> {
    if template.uses_key {
        return None;
    }
    match template.matcher.as_ref() {
        [PatternAlt::ElementName { namespace, local }] => {
            Some(((namespace.as_deref(), local), None))
        }
        [PatternAlt::Path(xpath)] => xpath
            .literal_attribute_pattern(|prefix| owner.namespace_for_prefix(Some(prefix)))
            .map(|(element, attribute, value)| (element, Some((attribute, value)))),
        _ => None,
    }
}

/// Index the identical tail when one was prepared, charging `charge` one unit per index entry.
pub(super) fn index_identical_name_tail(
    prepared: &SharedTemplateIndex,
    source: &Workspace<'_>,
    templates: &[Template],
    start: usize,
    node_index: &mut NodeIndex,
    charge: impl Fn(u64) -> crate::Result<()>,
) -> crate::Result<bool> {
    let Some((namespace, local)) = &prepared.identical_tail else {
        return Ok(false);
    };
    let entries = u64::try_from(templates.len() - start).unwrap_or(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
        u64::MAX,
    );
    for node in source.root().descendants() {
        if (
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Child-axis descendants exclude attribute and namespace nodes; among the remaining valid kinds only elements have a local_name. The name comparison therefore already implies the element-kind check.")]
            node.kind() == NodeKind::Element && node.local_name() == Some(local)
        ) && node.namespace_uri() == namespace.as_deref()
        {
            charge(entries)?;
            node_index
                .entry(node.position())
                .extend((start..templates.len()).map(|index| index as u32));
        }
    }
    Ok(true)
}

#[cfg(test)]
fn collect(
    source: &(impl Navigator + ?Sized),
    templates: &[Template],
    sheet: &(impl Navigator + ?Sized),
    budget: &crate::xpath::MaterializationBudget,
) -> crate::Result<Option<Vec<Option<Vec<crate::dom::NodeHandle>>>>> {
    MatcherGroups::templates(
        templates.len(),
        templates
            .iter()
            .enumerate()
            .filter_map(|(index, template)| {
                simple_matcher(template, NodeRef::new(sheet, template.body))
                    .map(|(name, bucket)| (index, name, bucket))
            }),
    )
    .collect(source.root(), budget)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::{SharedTemplateIndex, collect, index_identical_name_tail};
    use crate::dom::{Document, Navigator as _};
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{MaterializationBudget, XPath};
    use crate::xslt::test_support::collected::CollectTransform as _;
    use crate::xslt::transform::{NodeIndex, Workspace};
    use crate::xslt::vars::Vars;
    use crate::xslt::{StylesheetOptions, TransformationOptions};
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::cell::Cell;
    use core::fmt::Write;

    #[test]
    fn interrupted_campaign_key_marked_patterns_do_not_enter_grouped_indexing() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"><xsl:template match="item[@a='key(']"/></xsl:stylesheet>"#,
        ).unwrap();
        let template = &sheet.templates[0];
        assert!(template.uses_key);
        assert!(
            super::simple_matcher(
                template,
                crate::dom::NodeRef::new(sheet.doc.as_ref(), template.body),
            )
            .is_none()
        );
    }

    #[test]
    fn stopped_campaign_prepared_groups_keep_exact_template_slots_and_budget_paths() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><i k='0'/><i k='1'/></r>",
        ))
        .unwrap();
        for count in [7, 8] {
            let mut body = String::new();
            for i in 0..count {
                write!(body, "<xsl:template match=\"i[@k='{}']\"/>", i % 2).unwrap();
            }
            let sheet = crate::xslt::test_support::compile(format!(
                "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>{body}</xsl:stylesheet>"
            ))
            .unwrap();
            let prepared = SharedTemplateIndex::compile(&sheet.templates, sheet.doc.as_ref());
            if count == 7 {
                assert!(
                    prepared
                        .groups
                        .collect(source.root().into(), &MaterializationBudget::new(0))
                        .unwrap()
                        .is_none()
                );
            } else {
                let matches = prepared
                    .groups
                    .collect(source.root().into(), &MaterializationBudget::default())
                    .unwrap()
                    .unwrap();
                let expected: Vec<_> = sheet
                    .templates
                    .iter()
                    .map(|template| {
                        Some(
                            sheet
                                .eval_matcher(
                                    &source,
                                    &template.matcher,
                                    Some(crate::dom::NodeRef::new(
                                        sheet.doc.as_ref(),
                                        template.body,
                                    )),
                                    &Vars::new(),
                                )
                                .unwrap(),
                        )
                    })
                    .collect();
                assert_eq!(matches, expected);
                prepared
                    .groups
                    .collect(source.root().into(), &MaterializationBudget::new(0))
                    .unwrap_err();
            }
        }
        let body = format!(
            "{}<xsl:template match='i'/>",
            "<xsl:template match='r/i[true()]'/>".repeat(7)
        );
        let sheet = crate::xslt::test_support::compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>{body}</xsl:stylesheet>"
        )).unwrap();
        let prepared = SharedTemplateIndex::compile(&sheet.templates, sheet.doc.as_ref());
        assert_eq!(prepared.first, Some(7));
        assert!(
            prepared
                .groups
                .collect(source.root().into(), &MaterializationBudget::default())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn qualified_groups_resolve_each_template_owner_and_attribute_namespace() {
        let mut xml = String::from(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
             xmlns:p='urn:wrong' xmlns:a='urn:attrs'>",
        );
        for uri in ["urn:one", "urn:two"] {
            for index in 0..8 {
                let attribute = if index % 2 == 0 { "a:kind" } else { "kind" };
                write!(
                    xml,
                    "<xsl:template xmlns:p='{uri}' match=\"p:record[@{attribute}='{}']\"/>",
                    index % 3
                )
                .unwrap();
            }
        }
        xml.push_str(
            "<xsl:template match=\"missing:record[@kind='0']\"/>\
            <xsl:template match=\"p:record[@missing:kind='0']\"/>\
            <xsl:template match=\"p:record[@kind='0'][1]\"/></xsl:stylesheet>",
        );
        let sheet = crate::xslt::test_support::compile(&xml).unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<root xmlns:p='urn:wrong' xmlns:q='urn:one' xmlns:r='urn:two' xmlns:b='urn:attrs'>\
             <q:record b:kind='0' kind='1'/><r:record b:kind='2' kind='0'/>\
             <p:record b:kind='0'/><record kind='0'/><q:record kind='0'/></root>",
        ))
        .unwrap();
        let grouped = collect(
            &source,
            &sheet.templates,
            sheet.doc.as_ref(),
            &MaterializationBudget::default(),
        )
        .unwrap()
        .unwrap();
        for (index, template) in sheet.templates.iter().enumerate() {
            if index < 16 {
                let expected = sheet
                    .eval_matcher(
                        &source,
                        &template.matcher,
                        Some(crate::dom::NodeRef::new(sheet.doc.as_ref(), template.body)),
                        &Vars::new(),
                    )
                    .unwrap();
                assert_eq!(
                    grouped[index].as_ref(),
                    Some(&expected),
                    "{}",
                    template.pattern
                );
            } else {
                assert!(grouped[index].is_none());
            }
        }
        collect(
            &source,
            &sheet.templates,
            sheet.doc.as_ref(),
            &crate::xpath::MaterializationBudget::new(0),
        )
        .unwrap_err();
        let many = Document::parse(StringEventReader::from_str(&format!(
            "<root xmlns:q='urn:one' xmlns:b='urn:attrs'>{}</root>",
            "<q:record b:kind='0'/>".repeat(400)
        )))
        .unwrap();
        collect(
            &source,
            &sheet.templates,
            sheet.doc.as_ref(),
            &crate::xpath::MaterializationBudget::new(8192),
        )
        .unwrap();
        collect(
            &many,
            &sheet.templates,
            sheet.doc.as_ref(),
            &crate::xpath::MaterializationBudget::new(8192),
        )
        .unwrap_err();
    }

    #[test]
    fn qualified_candidates_preserve_modes_imports_priority_and_secondary_roots() {
        let mut imported = String::from(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:records'>",
        );
        let mut main = String::from(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:wrong'>\
             <xsl:import href='base.xsl'/><xsl:output method='text'/>\
             <xsl:template match='/'>\
             <xsl:apply-templates select='root/*' mode='m'/>\
             <xsl:apply-templates select='root/*' mode='n'/></xsl:template>",
        );
        for index in 0..8 {
            write!(imported, "<xsl:template match=\"p:record[@kind='x']\" mode='m' priority='99'>I{index};</xsl:template>").unwrap();
            write!(main, "<xsl:template xmlns:p='urn:records' match=\"p:record[@kind='x']\" mode='m' priority='0'>M{index};<xsl:apply-imports/></xsl:template>").unwrap();
        }
        imported.push_str("</xsl:stylesheet>");
        main.push_str("<xsl:template xmlns:p='urn:records' match=\"p:record[@kind='x']\" mode='n'>N;</xsl:template>\
            <xsl:template xmlns:p='urn:records' match='root/p:record[2]' mode='m' priority='2'>F;</xsl:template>\
            </xsl:stylesheet>");
        let source = "<root xmlns:q='urn:records'><q:record kind='x'/><q:record kind='x'/></root>";
        for secondary in [false, true] {
            let main = if secondary {
                main.replace(
                    "select='root/*'",
                    "select=\"root/* | document('more.xml')/root/*\"",
                )
            } else {
                main.clone()
            };
            let load = |uri: &str| match uri {
                "base.xsl" => Some(imported.clone()),
                "more.xml" => Some(source.into()),
                _ => None,
            };
            let actual = crate::xslt::test_support::transform_str_with_documents(
                &main,
                source,
                &StylesheetOptions::default(),
                &TransformationOptions::default(),
                &load,
            )
            .unwrap()
            .output;
            let general_main = main.replace("[@kind='x']", "[@kind='x'][true()]");
            let general_imported = imported.replace("[@kind='x']", "[@kind='x'][true()]");
            let general_load = |uri: &str| match uri {
                "base.xsl" => Some(general_imported.clone()),
                "more.xml" => Some(source.into()),
                _ => None,
            };
            let general = crate::xslt::test_support::transform_str_with_documents(
                &general_main,
                source,
                &StylesheetOptions::default(),
                &TransformationOptions::default(),
                &general_load,
            )
            .unwrap()
            .output;
            assert_eq!(actual, general);
            assert_eq!(
                actual,
                if secondary {
                    "M7;I7;F;M7;I7;F;N;N;N;N;"
                } else {
                    "M7;I7;F;N;N;"
                }
            );
        }
    }

    #[test]
    fn structural_attribute_groups_preserve_namespaces_and_fallbacks() {
        for expression in [
            "//record[@kind='a' or @flag='yes']",
            "//record[@kind='a' and @flag='yes']",
            "//record[@kind='a'][@flag='yes']",
            "//record[@kind=$x]",
            "//record[@kind!='a']",
            "//record[@*='a']",
            "//record[child::kind='a']",
            "//record[@kind='a']/child",
            "/record[@kind='a']",
            "//missing:record[@kind='a']",
            "//record[@missing:kind='a']",
        ] {
            assert!(
                XPath::compile(expression)
                    .unwrap()
                    .literal_attribute_pattern(|_| None)
                    .is_none(),
                "{expression}"
            );
        }
        let literal = XPath::compile("//record [ @kind = \"a' or @flag='yes\" ]").unwrap();
        assert_eq!(
            literal.literal_attribute_pattern(|_| None),
            Some(((None, "record"), (None, "kind"), "a' or @flag='yes"))
        );
        assert!(
            XPath::compile("//record[@kind=$missing]")
                .unwrap()
                .literal_attribute_pattern(|_| None)
                .is_none()
        );
        let mut source = String::from(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:p'>",
        );
        for attribute in ["kind", "category"] {
            for value in 0..8 {
                write!(
                    source,
                    "<xsl:template match=\"record [ @{attribute} = '{value}' ]\"/>"
                )
                .unwrap();
            }
        }
        for pattern in [
            "p:record[@kind='0']",
            "record[@p:kind='0']",
            "record[@kind='0'][1]",
            "record[@kind='0' or @category='1']",
        ] {
            write!(source, "<xsl:template match=\"{pattern}\"/>").unwrap();
        }
        source.push_str("</xsl:stylesheet>");
        let sheet = crate::xslt::test_support::compile(&source).unwrap();
        let doc = Document::parse(StringEventReader::from_str(
            "<root xmlns:p='urn:p'><record kind='0' category='1'/><record p:kind='0'/>\
             <p:record kind='0'/><record kind='2'/></root>",
        ))
        .unwrap();
        let grouped = collect(
            &doc,
            &sheet.templates,
            sheet.doc.as_ref(),
            &MaterializationBudget::default(),
        )
        .unwrap()
        .unwrap();
        let globals = Vars::new();
        let mut eligible = 0;
        for (index, template) in sheet.templates.iter().enumerate() {
            if let Some(actual) = &grouped[index] {
                eligible += 1;
                let expected = sheet
                    .eval_matcher(
                        &doc,
                        &template.matcher,
                        Some(crate::dom::NodeRef::new(sheet.doc.as_ref(), template.body)),
                        &globals,
                    )
                    .unwrap();
                assert_eq!(*actual, expected, "{}", template.pattern);
            } else {
                assert!(
                    template.pattern.contains("p:")
                        || template.pattern.contains("[1]")
                        || template.pattern.contains(" or "),
                    "unexpected fallback: {}",
                    template.pattern
                );
            }
        }
        assert_eq!(eligible, 17);
    }

    #[test]
    fn grouped_matches_equal_the_general_matcher_for_names_and_bucket_literals() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p">
                <xsl:template match="/"/>
                <xsl:template match="item"/>
                <xsl:template match="p:item"/>
                <xsl:template match="p:item"/>
                <xsl:template match="p:item"/>
                <xsl:template match="p:item"/>
                <xsl:template match="p:item"/>
                <xsl:template match="p:item"/>
                <xsl:template match="p:item"/>
                <xsl:template match="p:item"/>
                <xsl:template match="item[@bucket='a']"/>
                <xsl:template match="item[@bucket='b']"/>
                <xsl:template match="item[@bucket='z']"/>
                <xsl:template match="item[@bucket='c']"/>
                <xsl:template match="item[@bucket='d']"/>
                <xsl:template match="item[@bucket='e']"/>
                <xsl:template match="item[@bucket='f']"/>
                <xsl:template match="root/item[2]"/>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(r#"<root xmlns:p="urn:p"><item bucket="a"/><p:item bucket="a"/><item bucket="b"/><item bucket="z"/><item bucket="other"/></root>"#))
        .unwrap();
        let grouped = collect(
            &source,
            &sheet.templates,
            sheet.doc.as_ref(),
            &MaterializationBudget::default(),
        )
        .unwrap()
        .unwrap();
        let globals = Vars::new();
        for (index, template) in sheet.templates.iter().enumerate() {
            let expected = sheet
                .eval_matcher(
                    &source,
                    &template.matcher,
                    Some(crate::dom::NodeRef::new(sheet.doc.as_ref(), template.body)),
                    &globals,
                )
                .unwrap();
            if let Some(nodes) = &grouped[index] {
                assert_eq!(nodes, &expected, "pattern {}", template.pattern);
            } else {
                assert!(
                    template.pattern.as_ref() == "/" || template.pattern.as_ref() == "root/item[2]",
                    "unexpected fallback for {}",
                    template.pattern
                );
            }
        }
    }

    #[test]
    fn general_patterns_override_grouped_matches_and_secondary_docs_keep_fallback() {
        let mut stylesheet = String::from(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                   <xsl:output omit-xml-declaration="yes"/>
                   <xsl:template match="/"><report><xsl:apply-templates select="root/item"/></report></xsl:template>"#,
        );
        for index in 0..8 {
            write!(
                stylesheet,
                r#"<xsl:template match="item" priority="0"><low n="{index}"/></xsl:template>"#
            )
            .unwrap();
        }
        stylesheet.push_str(
                r#"<xsl:template match="item[@bucket='x']" priority="2"><high/></xsl:template></xsl:stylesheet>"#,
            );
        let source = Document::parse(StringEventReader::from_str(
            "<root><item bucket='x'/><item bucket='y'/></root>",
        ))
        .unwrap();
        let compiled = crate::xslt::test_support::compile(&stylesheet).unwrap();
        let expected = "<report><high></high><low n=\"7\"></low></report>";
        assert_eq!(
            compiled.collect_transform(&source).unwrap().output,
            expected
        );

        let secondary = stylesheet.replace(
            r#"select="root/item""#,
            r#"select="root/item | document('more.xml')/other/item""#,
        );
        let resolver =
            |uri: &str| (uri == "more.xml").then(|| "<other><item bucket='y'/></other>".into());
        let options = crate::xslt::TransformationOptions::new();
        let compiled = crate::xslt::test_support::compile(&secondary).unwrap();
        assert_eq!(
            compiled
                .collect_transform_with_documents(&source, &options, &resolver)
                .unwrap()
                .output,
            "<report><high></high><low n=\"7\"></low><low n=\"7\"></low></report>"
        );

        let keyed = stylesheet.replace(
            "</xsl:stylesheet>",
            r#"<xsl:key name="by-bucket" match="item" use="@bucket"/>
               <xsl:template match="key('by-bucket','x')" priority="5"><keyed/></xsl:template>
               </xsl:stylesheet>"#,
        );
        let compiled = crate::xslt::test_support::compile(&keyed).unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<root><item bucket='x'/><item bucket='y'/></root>",
        ))
        .unwrap();
        assert_eq!(
            compiled
                .collect_transform_with_documents(&source, &TransformationOptions::new(), &resolver)
                .unwrap()
                .output,
            "<report><keyed></keyed><low n=\"7\"></low></report>"
        );
    }

    #[test]
    fn direct_name_tail_keeps_earlier_general_candidates_in_order() {
        let mut stylesheet = String::from(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
               <xsl:output omit-xml-declaration="yes"/>
               <xsl:template match="/"><report><xsl:apply-templates select="root/item"/></report></xsl:template>
               <xsl:template match="item[@bucket='x']" priority="2"><high/></xsl:template>"#,
        );
        for index in 0..8 {
            write!(
                stylesheet,
                r#"<xsl:template match="item" priority="0"><low n="{index}"/></xsl:template>"#
            )
            .unwrap();
        }
        stylesheet.push_str("</xsl:stylesheet>");
        let compiled = crate::xslt::test_support::compile(&stylesheet).unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<root><item bucket='x'/><item bucket='y'/></root>",
        ))
        .unwrap();
        assert_eq!(
            compiled.collect_transform(&source).unwrap().output,
            "<report><high></high><low n=\"7\"></low></report>"
        );
    }

    #[test]
    fn direct_name_tail_resolves_namespace_without_matching_other_prefixes() {
        let mut stylesheet = String::from(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p">
               <xsl:output omit-xml-declaration="yes"/>
               <xsl:template match="/"><report><xsl:apply-templates select="root/*"/></report></xsl:template>
               <xsl:template match="item"><plain/></xsl:template>"#,
        );
        for index in 0..8 {
            write!(
                stylesheet,
                r#"<xsl:template match="p:item"><picked n="{index}"/></xsl:template>"#
            )
            .unwrap();
        }

        stylesheet.push_str("</xsl:stylesheet>");
        let compiled = crate::xslt::test_support::compile(&stylesheet).unwrap();
        let source = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p" xmlns:q="urn:q"><item/><p:item/><q:item/></root>"#,
        ))
        .unwrap();
        assert_eq!(
            compiled.collect_transform(&source).unwrap().output,
            "<report xmlns:p=\"urn:p\"><plain></plain><picked n=\"7\"></picked></report>"
        );
    }

    #[test]
    fn indexed_name_tail_rejects_bucket_predicates_at_its_start() {
        let mut xml = String::from(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:output omit-xml-declaration="yes"/>
                <xsl:template match="/"><out><xsl:apply-templates select="root/item"/></out></xsl:template>"#,
        );
        for index in 0..8 {
            write!(
                xml,
                r#"<xsl:template match="item[@bucket='{index}']"><hit n="{index}"/></xsl:template>"#
            )
            .unwrap();
        }
        xml.push_str("</xsl:stylesheet>");
        let sheet = crate::xslt::test_support::compile(&xml).unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<root><item bucket='3'/><item bucket='7'/></root>",
        ))
        .unwrap();
        assert_eq!(
            sheet.collect_transform(&source).unwrap().output,
            "<out><hit n=\"3\"></hit><hit n=\"7\"></hit></out>"
        );
    }

    #[test]
    fn identical_name_tail_indexes_only_matching_expanded_names_in_template_order() {
        for count in [7, 8] {
            let mut xml = String::from(
                "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
                 xmlns:p='urn:p'><xsl:output omit-xml-declaration='yes'/>\
                 <xsl:template match='/'><out><xsl:apply-templates select='root/*'/>\
                 </out></xsl:template>",
            );
            for position in 0..count {
                write!(
                    xml,
                    "<xsl:template match='p:item'><picked n='{position}'/></xsl:template>"
                )
                .unwrap();
            }
            xml.push_str("</xsl:stylesheet>");
            let sheet = crate::xslt::test_support::compile(&xml).unwrap();
            let prepared = SharedTemplateIndex::compile(&sheet.templates, sheet.doc.as_ref());
            let source = Workspace::from(
                Document::parse(StringEventReader::from_str(
                    "<root xmlns:p='urn:p' xmlns:q='urn:other'>\
                     <item/><p:item/><q:item/><!--other--><p:item/></root>",
                ))
                .unwrap(),
            );
            let mut index = NodeIndex::default();
            let charged = Cell::new(0);
            assert_eq!(
                index_identical_name_tail(
                    &prepared,
                    &source,
                    &sheet.templates,
                    prepared.first.unwrap(),
                    &mut index,
                    |units| {
                        charged.set(charged.get() + units);
                        Ok(())
                    },
                )
                .unwrap(),
                count == 8
            );
            // Each of the two matching elements gets one entry per template in the tail.
            assert_eq!(charged.get(), if count == 8 { 16 } else { 0 });
            for node in source.root().descendants() {
                let expected = if count == 8
                    && node.local_name() == Some("item")
                    && node.namespace_uri() == Some("urn:p")
                {
                    (1..=u32::try_from(count).unwrap()).collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                assert_eq!(*index.entry(node.position()), expected);
            }
            let output = sheet.collect_transform(&source).unwrap().output;
            let output = Document::parse(StringEventReader::from_str(&output)).unwrap();
            let root = output.document_element().unwrap();
            assert_eq!(root.local_name(), "out");
            let elements = root.as_node().child_elements().collect::<Vec<_>>();
            assert_eq!(elements.len(), 2);
            let expected = format!("{}", count - 1);
            for element in elements {
                assert_eq!(element.local_name(), "picked");
                assert_eq!(element.attribute("n").unwrap(), expected);
            }
        }
    }
}
