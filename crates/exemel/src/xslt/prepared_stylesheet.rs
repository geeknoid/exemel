use super::helpers::{XSL_NS, split_pattern_alternatives};
use super::prepared_namespaces::PreparedNamespaces;
use super::stylesheet::{Stylesheet, forward_compatible_at, is_avt_attribute};
use super::transform::{AvtSegment, Transform, parse_avt};
use crate::Result;
use crate::dom::NodeHandle;
use crate::dom::NodeSource;
use crate::xpath::PreparedXPath;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

type PatternExpressions = Box<[Option<super::transform::Operand>]>;

fn intern_namespaces(
    namespaces: &mut BTreeMap<Vec<(String, String)>, Arc<PreparedNamespaces>>,
    pairs: Vec<(String, String)>,
) -> Arc<PreparedNamespaces> {
    if let Some(plan) = namespaces.get(&pairs) {
        return Arc::clone(plan);
    }
    let plan = Arc::new(PreparedNamespaces::new(pairs.clone()));
    namespaces.insert(pairs, Arc::clone(&plan));
    plan
}

#[derive(Default)]
pub(super) struct PreparedStylesheet {
    pub(super) namespace_plans: BTreeMap<Option<NodeHandle>, Arc<PreparedNamespaces>>,
    pub(super) empty_namespaces: Arc<PreparedNamespaces>,
    pub(super) template_index: super::shared_template_index::SharedTemplateIndex,
    pub(super) expressions: BTreeMap<Box<str>, Result<PreparedXPath>>,
    pub(super) variable_selects: BTreeMap<NodeHandle, super::transform::Operand>,
    pub(super) expression_slots: BTreeMap<Box<str>, usize>,
    pub(super) bindings: Vec<Result<crate::xpath::PreparedBinding>>,
    pub(super) fixed_functions: Option<super::fixed_functions::FixedFunctions>,
    pub(super) host_bindings: super::prepared_host_bindings::PreparedHostBindings,
    pub(super) avts: BTreeMap<Box<str>, Arc<[AvtSegment]>>,
    pub(super) patterns: BTreeMap<Box<str>, PatternExpressions>,
    pub(super) function_namespaces: BTreeMap<String, BTreeSet<String>>,
    pub(super) global_dependencies: BTreeMap<NodeHandle, Vec<String>>,
    pub(super) literal_globals: BTreeSet<NodeHandle>,
    pub(super) sorts: BTreeMap<NodeHandle, Arc<[super::prepared_sort::PreparedSort]>>,
    pub(super) number_formats: BTreeMap<Box<str>, super::number_format::NumberFormat>,
    pub(super) number_pictures: super::prepared_number_pictures::PreparedNumberPictures,
    /// The lowest import precedence that `xsl:apply-imports` considers from a template, by that
    /// template's import precedence.
    pub(super) import_lows: BTreeMap<i32, i32>,
}

impl PreparedStylesheet {
    #[expect(
        clippy::too_many_lines,
        reason = "one traversal prepares all supported instruction attributes and skips unsupported extension bodies"
    )]
    pub(super) fn compile(
        sheet: &Stylesheet,
        expressions: BTreeMap<Box<str>, Result<PreparedXPath>>,
    ) -> Result<Self> {
        let mut prepared = Self {
            expressions,
            template_index: super::shared_template_index::SharedTemplateIndex::compile(
                &sheet.templates,
                sheet.doc.as_ref(),
            ),
            ..Self::default()
        };
        for template in sheet.templates.iter() {
            prepared
                .import_lows
                .entry(template.import_precedence)
                .or_insert(template.import_low);
        }
        let mut namespaces = BTreeMap::new();
        let mut literal_elements = Vec::new();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The absent-format fallback plan only avoids reparsing number token 1; number_value's miss path renders the same format without work or materialization charges for parsing.")]
        prepared.number_formats.insert(
            // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "Moving the fallback plan to the empty key only turns format 1 into an unmetered parse miss; formats 1 and empty both render plain decimal numbers without affixes or padding.")]
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Moving the fallback number plan from key 1 to xyzzy only gives format 1 a fixed one-character parse miss and reuses a decimal plan for xyzzy. NumberFormat(\"1\") and NumberFormat(\"xyzzy\") both have one decimal-rendered token, no affixes and identical default separators; xyzzy is not one of a/A/i/I. Numeric width 1 adds no padding beyond the existing digits. Parsing is unmetered and bounded to five fixed characters; per-number i64 temporary capacity differs by at most the fixed 20-digit bound, and decimal-string rendering uses the same digit length.")]
            "1".into(),
            super::number_format::NumberFormat::new(
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Each picture has empty prefix/suffix and one unpadded decimal token: empty falls back to token 1, while xyzzy is an unrecognized alphanumeric token rendered as the same unpadded decimal. All production render callbacks are numeric token renderers; separators and exceptional numeric values also agree.")]
                "1",
            ),
        );
        let pairs = sheet.context_namespaces(None);
        let default = intern_namespaces(&mut namespaces, pairs);
        prepared.namespace_plans.insert(None, default);
        for node in sheet.doc.root().descendants() {
            if node.as_element().is_some() {
                // #[gamma::skip(cond.always_true, cond.always_false, cond.negate, unary.remove_not, relational.eq_to_ne, option.some_to_none, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, literal.str_to_empty, literal.str_to_xyzzy, literal.char_to_nul, literal.char_to_distinct, collection.reverse_array, stmt.delete_call, tag = "equivalent", reason = "This block only prepopulates number_formats. number_value evaluates the actual format first, looks up that exact complete string, and on a miss constructs NumberFormat::new from the same string without changing work/materialization charges. Every inserted entry is built from its own complete key, even when the candidate owner, attribute name, fallback spelling, or brace test changes. Missing/extra plans therefore only change unmetered compile-time preparation and bounded lookup-hit timing, never the chosen number format or rendered bytes.")]
                if node.namespace_uri() == Some(XSL_NS) && node.local_name() == Some("number") {
                    let format = node.stylesheet_attribute("format").unwrap_or("1");
                    if !format.contains(['{', '}']) {
                        prepared
                            .number_formats
                            .entry(format.into())
                            .or_insert_with(|| super::number_format::NumberFormat::new(format));
                    }
                }
                let sorts: Vec<_> = node
                    .child_elements()
                    .filter(|child| {
                        child.namespace_uri() == Some(XSL_NS) && child.local_name() == "sort"
                    })
                    .map(|child| super::prepared_sort::PreparedSort::new(child.as_node()))
                    .collect();
                if !sorts.is_empty() {
                    prepared.sorts.insert(node.handle(), sorts.into());
                }
                let pairs = sheet.context_namespaces(Some(node));
                let plan = intern_namespaces(&mut namespaces, pairs);
                prepared.namespace_plans.insert(Some(node.handle()), plan);
            }
            for ns in node
                .as_element()
                .into_iter()
                .flat_map(crate::dom::ElementRef::namespaces)
            {
                if let Some((Some(prefix), uri)) = ns.as_node().raw_namespace_binding() {
                    prepared
                        .function_namespaces
                        .entry(sheet.doc.interner().resolve(prefix).to_string())
                        .or_default()
                        .insert(sheet.doc.interner().resolve(uri).to_string());
                }
            }
        }
        // Defaults used when an instruction omits an optional expression.
        for source in
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Each distinct default is inserted into a BTreeMap and expression slots are assigned later from sorted keys. Reversing these three successful constant parses changes neither expressions, slots, error propagation nor evaluation charges.")]
            [".", "false()", "node()"]
        {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The closed preceding array contains only ., false() and node(), all valid tiny XPath syntax under every feature set. PreparedXPath::compile cannot return a syntax/depth/retention error for these defaults, so this propagation is always Ok.")]
            prepared.expression(
                source,
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The loop compiles only the three known-valid defaults ., false() and node(). deferred only chooses whether an existing Err is propagated; these parses are always Ok.")]
                false,
            )?;
        }
        for decl in sheet.doc.declarations().filter(|node| {
            node.namespace_uri() == Some(XSL_NS)
                && matches!(
                    node.local_name(),
                    Some("template" | "attribute-set" | "variable" | "param" | "key")
                )
        }) {
            let mut pending = vec![decl];
            while let Some(node) = pending.pop() {
                let on_xsl = node.namespace_uri() == Some(XSL_NS);
                let extension = !on_xsl && sheet.is_extension_element(node);
                let unknown = on_xsl
                    && !matches!(
                        node.local_name(),
                        Some(
                            "template"
                                | "attribute-set"
                                | "key"
                                | "variable"
                                | "param"
                                | "with-param"
                                | "value-of"
                                | "text"
                                | "apply-templates"
                                | "apply-imports"
                                | "for-each"
                                | "sort"
                                | "fallback"
                                | "if"
                                | "choose"
                                | "when"
                                | "otherwise"
                                | "element"
                                | "attribute"
                                | "copy-of"
                                | "copy"
                                | "number"
                                | "call-template"
                                | "message"
                                | "comment"
                                | "processing-instruction"
                        )
                    );
                if extension || unknown {
                    pending.extend(
                        node.child_elements()
                            .filter(|child| {
                                child.as_node().namespace_uri() == Some(XSL_NS)
                                    && child.local_name() == "fallback"
                            })
                            .map(crate::dom::ElementRef::as_node),
                    );
                    continue;
                }
                if !on_xsl {
                    literal_elements.push(node);
                }
                let deferred = forward_compatible_at(node);
                for attr in node
                    .as_element()
                    .into_iter()
                    .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                {
                    let source = attr
                        .stylesheet_text()
                        .expect("attribute nodes are stylesheet leaves");
                    if is_avt_attribute(node, attr) {
                        if !source.contains(
                            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "str::contains tests membership in the brace set, whose order cannot change its answer for any string.")]
                            ['{', '}'],
                        ) {
                            continue;
                        }
                        let segments = Arc::clone(
                            prepared
                                .avts
                                .entry(source.into())
                                .or_insert_with(|| parse_avt(source).into()),
                        );
                        for segment in segments.iter() {
                            if let AvtSegment::Expr { source, .. } = segment {
                                prepared.expression(source, deferred)?;
                                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When source is already trimmed, the immediately preceding expression(source,deferred) inserted that identical key. Calling expression with the same key/deferred flag again only repeats its unmetered cache lookup, compilation/error decision and return; no new entry, charge or callback occurs.")]
                                if source.trim_ascii() != source {
                                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding expression(source,deferred) already succeeded. Removing only surrounding ASCII whitespace cannot introduce a parse failure; if deferred is true both calls intentionally return Ok even for cached syntax errors. Thus this second propagation cannot receive Err.")]
                                    prepared.expression(source.trim_ascii(), deferred)?;
                                }
                            }
                        }
                    } else if
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "For a non-XSLT owner every unnamespaced attribute is already an AVT attribute and was handled by the preceding if (including its literal continue). The added !on_xsl && namespace-is-none state is therefore unreachable here. XSLT owners retain the same namespace check.")]
                    on_xsl && attr.namespace_uri().is_none() {
                        if attr.local_name() == Some("select")
                            && matches!(
                                node.local_name(),
                                Some("variable" | "param" | "with-param")
                            )
                        {
                            prepared.variable_selects.insert(
                                node.handle(),
                                super::transform::Operand::new(source, None),
                            );
                        }
                        match (node.local_name(), attr.local_name()) {
                            (Some("key"), Some("match"))
                            | (Some("number"), Some("count" | "from")) => {
                                prepared.pattern(source, deferred)?;
                            }
                            (
                                Some(
                                    "apply-templates" | "value-of" | "for-each" | "copy-of"
                                    | "sort" | "variable" | "param" | "with-param",
                                ),
                                Some("select"),
                            )
                            | (Some("if" | "when"), Some("test"))
                            | (Some("number"), Some("value"))
                            | (Some("key"), Some("use")) => {
                                prepared.expression(source, deferred)?;
                            }
                            _ => {}
                        }
                    }
                }
                pending.extend(node.child_elements().map(crate::dom::ElementRef::as_node));
            }
        }
        for template in sheet.templates.iter().filter(|template| template.uses_key) {
            prepared.pattern(
                &template.pattern,
                forward_compatible_at(crate::dom::NodeRef::new(sheet.doc.as_ref(), template.body)),
            )?;
        }
        prepared.expression_slots = prepared
            .expressions
            .keys()
            .enumerate()
            .map(|(slot, source)| (source.clone(), slot))
            .collect();
        for operand in prepared.variable_selects.values_mut() {
            operand.link(prepared.expression_slots.get(&**operand).copied());
        }
        for alternatives in prepared.patterns.values_mut() {
            for operand in alternatives.iter_mut().flatten() {
                operand.link(prepared.expression_slots.get(&**operand).copied());
            }
        }
        for sorts in prepared.sorts.values_mut() {
            for sort in Arc::get_mut(sorts).expect("compiled sort descriptors remain unshared") {
                sort.select_slot = prepared.expression_slots.get(&sort.select).copied();
            }
        }
        for segments in prepared.avts.values_mut() {
            let segments = Arc::get_mut(segments).expect("compiled AVT segments remain unshared");
            for segment in segments {
                if let AvtSegment::Expr { source, slot } = segment {
                    *slot = prepared.expression_slots.get(source.trim_ascii()).copied();
                }
            }
        }
        // The plans share the parsed templates, so they are built once the slots are linked.
        for node in literal_elements {
            sheet.literal_info_with(node, &prepared.avts);
        }
        for &global in sheet.globals.iter() {
            if prepared
                .variable_selects
                .get(&global)
                .and_then(|select| prepared.expressions.get(&**select))
                .and_then(|expression| expression.as_ref().ok())
                .is_some_and(PreparedXPath::is_literal)
            {
                prepared.literal_globals.insert(global);
            }
        }
        Ok(prepared)
    }

    fn expression(&mut self, source: &str, deferred: bool) -> Result<()> {
        if let Some(result) = self.expressions.get(source) {
            return if deferred {
                Ok(())
            } else {
                result.as_ref().map(|_| ()).map_err(Clone::clone)
            };
        }
        let result = self
            .expressions
            .entry(source.into())
            .or_insert_with(|| PreparedXPath::compile(source));
        if !deferred && let Err(error) = result {
            return Err(error.clone());
        }
        Ok(())
    }

    fn pattern(&mut self, pattern: &str, deferred: bool) -> Result<()> {
        let alternatives = Self::pattern_expressions(pattern);
        for expression in alternatives.iter().flatten() {
            self.expression(expression, deferred)?;
        }
        self.patterns.insert(pattern.into(), alternatives);
        Ok(())
    }

    pub(super) fn pattern_expressions(pattern: &str) -> PatternExpressions {
        split_pattern_alternatives(pattern)
            .into_iter()
            .map(|part| {
                let part = part.trim();
                if part == "/" {
                    None
                } else if part.starts_with('/')
                    || part.starts_with("id(")
                    || part.starts_with("key(")
                {
                    Some(super::transform::Operand::new(part, None))
                } else {
                    Some(super::transform::Operand::new(&format!("//{part}"), None))
                }
            })
            .collect()
    }

    pub(super) fn prepare_globals(sheet: &Stylesheet) -> BTreeMap<NodeHandle, Vec<String>> {
        sheet
            .global_index
            .values()
            .map(|&decl| {
                (
                    decl,
                    Transform::global_dependencies(
                        sheet,
                        crate::dom::NodeRef::new(sheet.doc.as_ref(), decl),
                    ),
                )
            })
            .collect()
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::dom::{Document, Navigator, NavigatorExt};
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{MaterializationBudget, XPath};
    use crate::xslt::test_support::{collected::CollectTransform as _, compile};
    use alloc::vec;
    use core::ptr;
    use std::thread;

    fn document(xml: &str) -> Document {
        Document::parse(StringEventReader::from_str(xml)).unwrap()
    }

    #[test]
    fn interrupted_campaign_pattern_operands_keep_roots_allocation_free_and_other_anchors_intact() {
        let plans = PreparedStylesheet::pattern_expressions("/ | //item | row");
        assert_eq!(
            plans.iter().map(Option::as_deref).collect::<Vec<_>>(),
            vec![None, Some("//item"), Some("//row")],
        );
    }

    #[test]
    fn interrupted_campaign_prepared_sort_flags_distinguish_default_text_from_dynamic_attributes() {
        for (attributes, expected) in [("", Some(false)), ("data-type='{@type}'", None)] {
            let doc = super::super::stylesheet_document::StylesheetDocument::parse(
                StringEventReader::from_str(&format!(
                    "<xsl:sort xmlns:xsl='http://www.w3.org/1999/XSL/Transform' {attributes}/>"
                )),
            )
            .unwrap();
            let sort = super::super::prepared_sort::PreparedSort::new(
                doc.document_element().unwrap().as_node(),
            );
            assert_eq!(sort.flags[0].1, expected);
        }
    }

    #[test]
    fn fixed_binding_preserves_deferred_arity_errors_in_unused_instructions() {
        let sheet = stylesheet(
            "<xsl:template match='/'><xsl:if test='r/@run'><xsl:value-of select='generate-id(., .)'/>\
         </xsl:if><xsl:text>ok</xsl:text></xsl:template>",
        );
        for _ in 0..2 {
            assert_eq!(
                sheet.collect_transform(&document("<r/>")).unwrap().output(),
                "ok"
            );
            sheet
                .collect_transform(&document("<r run='yes'/>"))
                .unwrap_err();
        }
    }

    fn stylesheet(body: &str) -> Stylesheet {
        compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
           xmlns:dyn="http://exslt.org/dynamic"><xsl:output method="text"/>{body}</xsl:stylesheet>"#
        ))
        .unwrap()
    }

    #[test]
    fn prepared_storage_retains_only_needed_plans_and_shares_default_namespaces() {
        let sheet = stylesheet(
            "<xsl:param name='p' select=\"'P'\"/>\
             <xsl:variable name='g' select=\"concat($p, '!')\"/>\
             <xsl:template match='/'><result plain='literalx' left='{{' right='}}' \
             value='{ $g }'><xsl:text>retained-text</xsl:text><xsl:value-of select='$g'/><xsl:copy-of select='$p'/></result>\
             </xsl:template>",
        );
        let prepared = &sheet.prepared;
        let mut interning = BTreeMap::new();
        let pairs = sheet.context_namespaces(None);
        let first = intern_namespaces(&mut interning, pairs.clone());
        let second = intern_namespaces(&mut interning, pairs.clone());
        assert_eq!(first.pairs, pairs);
        assert!(Arc::ptr_eq(&first, &second));
        let elements: Vec<_> = sheet
            .doc
            .root()
            .descendants()
            .filter(|node| node.as_element().is_some())
            .collect();
        assert_eq!(prepared.namespace_plans.len(), elements.len() + 1);
        assert_eq!(
            prepared
                .avts
                .keys()
                .map(AsRef::as_ref)
                .collect::<Vec<&str>>(),
            ["{ $g }", "{{", "}}"]
        );
        for node in &elements {
            let cached = sheet.literal_cache.get(node.position());
            if node.namespace_uri() == Some(XSL_NS) {
                assert!(
                    cached.is_none(),
                    "XSLT instructions must not retain literal plans"
                );
            } else if node.local_name() == Some("result") {
                let info = cached.expect("literal plan must already own its attribute data");
                assert!(ptr::eq(Arc::as_ptr(info), sheet.literal_info(*node)));
            }
        }
        assert_eq!(prepared.variable_selects.len(), 2);
        let globals = &sheet.globals;
        assert_eq!(globals.len(), 2);
        assert!(prepared.literal_globals.contains(&globals[0]));
        assert!(!prepared.literal_globals.contains(&globals[1]));
        assert_eq!(
            sheet.collect_transform(&document("<r/>")).unwrap().output(),
            "retained-textP!P"
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn dec10_late_only_xsl_sort_children_allocate_sort_rows() {
        use crate::xslt::helpers::campaign_probe::measure;
        let sheet = stylesheet(
            "<xsl:template match='/'>\
             <xsl:for-each select='r/i'><sort select='@n'/>\
             <xsl:value-of select='@n'/></xsl:for-each></xsl:template>",
        );
        let (output, reservations) = measure("sort-keys", || {
            sheet
                .collect_transform(&document("<r><i n='2'/><i n='1'/></r>"))
                .unwrap()
        });
        assert_eq!(output.output(), "21");
        assert_eq!(reservations, [] as [usize; 0]);
    }

    #[test]
    fn dec10_prepared_number_plans_execute_only_static_xsl_pictures() {
        let sheet = stylesheet(
            "<xsl:template match='/'>\
             <xsl:number value='7' format='A'/>\
             <xsl:number value='7' format='001'/>\
             <xsl:number value='7' format=\"{'I'}\"/>\
             <number format='not-a-number-picture'/>\
             </xsl:template>",
        );
        assert_eq!(
            sheet
                .prepared
                .number_formats
                .keys()
                .map(AsRef::as_ref)
                .collect::<Vec<&str>>(),
            ["001", "1", "A"]
        );
        for (picture, expected) in [("001", "007"), ("1", "7"), ("A", "G")] {
            assert_eq!(
                super::super::decimal_format::format_number_list_prepared(
                    &[7],
                    sheet.prepared.number_formats.get(picture).unwrap(),
                ),
                expected
            );
        }
        assert_eq!(
            sheet.collect_transform(&document("<r/>")).unwrap().output(),
            "G007VII"
        );
    }

    #[test]
    fn dec10_prepared_graph_links_trimmed_avts_sorts_and_nonliteral_globals() {
        let body = "<xsl:param name='p' select=\"'P'\"/>\
             <xsl:variable name='g' select=\"concat($p, '!')\"/>\
             <xsl:template match='/'><result>\
               <xsl:for-each select='r/i'>\
                 <xsl:sort select='@n' order=\"{'descending'}\"/>\
                 <sort select='@wrong'/>\
                 <xsl:variable name='local' select='$g'/>\
                 <xsl:if xmlns:e='urn:ignored' e:test='[' test='true()'>\
                 <out first='plainx' later='{ $local }' escaped='{{literal}}' left='{{' right='}}'/>\
                 <xsl:value-of select='$local'/>\
                 </xsl:if>\
               </xsl:for-each>\
             </result></xsl:template>";
        let sheet = compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{XSL_NS}' xmlns:e='urn:ignored' \
             extension-element-prefixes='xsl' exclude-result-prefixes='e'>\
             <xsl:output method='xml' omit-xml-declaration='yes'/>{body}</xsl:stylesheet>"
        ))
        .unwrap();
        let before = XPath::compilation_count();
        let output = sheet
            .collect_transform(&document("<r><i n='1'/><i n='2'/></r>"))
            .unwrap();
        let output = document(output.output());
        let root = output.document_element().unwrap();
        assert_eq!(root.as_node().string_value(), "P!P!");
        assert_eq!(
            root.as_node()
                .child_elements()
                .map(crate::dom::ElementRef::local_name)
                .collect::<Vec<_>>(),
            ["sort", "out", "sort", "out"]
        );
        for element in root
            .as_node()
            .child_elements()
            .filter(|node| node.local_name() == "out")
        {
            for (name, value) in [
                ("first", "plainx"),
                ("later", "P!"),
                ("escaped", "{literal}"),
                ("left", "{"),
                ("right", "}"),
            ] {
                assert_eq!(element.attribute(name).as_deref(), Some(value));
            }
        }
        assert_eq!(XPath::compilation_count(), before);
    }

    #[test]
    fn dec10_ignored_top_level_data_does_not_compile_nested_xpath() {
        let make = |ignored: &str| {
            compile(format!(
            "<xsl:stylesheet version='2.0' xmlns:xsl='{XSL_NS}' xmlns:e='urn:data'>\
            <xsl:output method='text'/>{ignored}<xsl:template match='/'>ok</xsl:template></xsl:stylesheet>"
        )).unwrap()
        };
        let before = XPath::compilation_count();
        let baseline = make("");
        let expected = XPath::compilation_count() - before;
        let before = XPath::compilation_count();
        let extra = make(
            "<e:template><xsl:value-of select=\"'foreign-secret'\"/></e:template>\
             <xsl:future><xsl:fallback><xsl:value-of select=\"'future-secret'\"/></xsl:fallback></xsl:future>",
        );
        assert_eq!(XPath::compilation_count() - before, expected);
        for sheet in [baseline, extra] {
            assert_eq!(
                sheet.collect_transform(&document("<r/>")).unwrap().output(),
                "ok"
            );
        }
    }

    #[test]
    fn dec10_prepared_patterns_return_the_original_nested_xpath_error() {
        for (body, expression) in [
            ("<xsl:template match='key('/>", "key("),
            (
                "<xsl:template match='/'><xsl:number count='1'/></xsl:template>",
                "//1",
            ),
            (
                "<xsl:key name='k' match='1' use='.'/><xsl:template match='/'/>",
                "//1",
            ),
        ] {
            let expected = PreparedXPath::compile(expression).err().unwrap();
            let error = compile(format!(
                "<xsl:stylesheet version='1.0' xmlns:xsl='{XSL_NS}'>{body}</xsl:stylesheet>"
            ))
            .err()
            .unwrap();
            assert_eq!(error.context(), expected.context(), "{body}");
        }
    }

    #[test]
    fn dec10_extension_scanner_validates_only_real_fallback_bodies() {
        let wrap = |body: &str| {
            format!(
                "<xsl:stylesheet version='1.0' xmlns:xsl='{XSL_NS}' xmlns:e='urn:extension' \
                 extension-element-prefixes='e'><xsl:output method='text'/>\
                 <xsl:template match='/'>{body}</xsl:template></xsl:stylesheet>"
            )
        };
        let ignored = compile(wrap(
            "<e:instruction>\
               <e:fallback><xsl:fallback><xsl:value-of select='['/></xsl:fallback></e:fallback>\
               <xsl:value-of select='['/>\
               <xsl:fallback><xsl:text>fallback</xsl:text></xsl:fallback>\
             </e:instruction>",
        ))
        .unwrap();
        assert_eq!(
            ignored
                .collect_transform(&document("<r/>"))
                .unwrap()
                .output(),
            "fallback"
        );
        assert_eq!(
            compile(wrap(
                "<e:instruction><xsl:fallback><xsl:value-of select='['/></xsl:fallback>\
                 </e:instruction>"
            ))
            .err()
            .unwrap()
            .context(),
            PreparedXPath::compile("[").err().unwrap().context()
        );
        let before = XPath::compilation_count();
        let future = compile(wrap(
            "<xsl:future xsl:version='2.0'>\
             <xsl:fallback><xsl:text>future</xsl:text></xsl:fallback></xsl:future>",
        ))
        .unwrap();
        let expected = XPath::compilation_count() - before;
        let before = XPath::compilation_count();
        let ignored_future = compile(wrap(
            "<xsl:future xsl:version='2.0'><xsl:value-of select=\"'must-not-compile'\"/>\
             <xsl:fallback><xsl:text>future</xsl:text></xsl:fallback></xsl:future>",
        ))
        .unwrap();
        assert_eq!(XPath::compilation_count() - before, expected);
        for sheet in [future, ignored_future] {
            assert_eq!(
                sheet.collect_transform(&document("<r/>")).unwrap().output(),
                "future"
            );
        }
    }

    #[test]
    fn decimal_picture_plans_preserve_identity_unicode_and_dynamic_arguments() {
        let sheet = stylesheet(
            r#"<xsl:decimal-format name="arabic" zero-digit="٠" decimal-separator="," grouping-separator="."/>
        <xsl:template match="/">
          <xsl:for-each select="r/item">
            <xsl:value-of select="format-number(@v, '0.00')"/><xsl:text>|</xsl:text>
            <xsl:value-of select="format-number(@v, '٠,٠٠', 'arabic')"/><xsl:text>|</xsl:text>
            <xsl:value-of select="format-number(@v, @picture)"/><xsl:text>;</xsl:text>
          </xsl:for-each>
        </xsl:template>"#,
        );
        sheet
            .prepared
            .number_pictures
            .get(None, "0.00")
            .unwrap()
            .unwrap();
        sheet
            .prepared
            .number_pictures
            .get(Some("arabic"), "٠,٠٠")
            .unwrap()
            .unwrap();
        assert!(sheet.prepared.number_pictures.get(None, "000").is_none());
        for (input, expected) in [
            ("<r><item v='7.25' picture='000'/></r>", "7.25|٧,٢٥|007;"),
            (
                "<r><item v='-2.5' picture='00.0'/></r>",
                "-2.50|-٢,٥٠|-02.5;",
            ),
        ] {
            assert_eq!(
                sheet.collect_transform(&document(input)).unwrap().output(),
                expected
            );
        }
    }

    #[test]
    fn decimal_picture_errors_stay_deferred_and_follow_argument_evaluation() {
        for expression in [
            "format-number(1, '0.0.0')",
            "format-number(1, '0', 'absent')",
        ] {
            let sheet = stylesheet(&format!(
                r#"<xsl:template match="/"><xsl:if test="r/@run"><xsl:value-of select="{expression}"/></xsl:if><xsl:text>ok</xsl:text></xsl:template>"#
            ));
            assert_eq!(
                sheet.collect_transform(&document("<r/>")).unwrap().output(),
                "ok"
            );
            let actual = sheet
                .collect_transform(&document("<r run='yes'/>"))
                .unwrap_err()
                .to_string();
            let dynamic_expression = expression
                .replace("'0.0.0'", "r/@picture")
                .replace("'absent'", "r/@format");
            let dynamic = stylesheet(&format!(
                r#"<xsl:template match="/"><xsl:value-of select="{dynamic_expression}"/></xsl:template>"#
            ));
            assert_eq!(
                actual,
                dynamic
                    .collect_transform(&document("<r picture='0.0.0' format='absent'/>"))
                    .unwrap_err()
                    .to_string()
            );
        }
        let sheet = stylesheet(
            r#"<xsl:template match="/"><xsl:value-of select="format-number($missing, '0.0.0')"/></xsl:template>"#,
        );
        assert!(
            sheet
                .collect_transform(&document("<r/>"))
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
    }

    #[test]
    fn namespace_environments_cover_owners_and_share_equivalent_scopes() {
        let sheet = stylesheet(
            "<xsl:template match='/' xmlns:p='urn:outer'>\
         <xsl:value-of select='p:a'/><xsl:value-of select='p:b'/>\
         <xsl:for-each select='*' xmlns:p='urn:inner'><xsl:value-of select='p:c'/></xsl:for-each>\
         </xsl:template>",
        );
        let mut previous = None;
        for owner in sheet
            .doc
            .root()
            .descendants()
            .filter(|node| node.as_element().is_some())
        {
            let (plan, context) = sheet
                .xpath_context_parts(
                    Some(owner),
                    &crate::xslt::vars::Vars::new(),
                    &MaterializationBudget::default(),
                )
                .unwrap();
            assert_eq!(plan.pairs, sheet.context_namespaces(Some(owner)));
            for (prefix, uri) in &plan.pairs {
                assert_eq!(context.namespace(prefix), Some(uri.as_str()));
            }
            if owner.local_name() == Some("value-of") && context.namespace("p") == Some("urn:outer")
            {
                if let Some(previous) = &previous {
                    assert!(Arc::ptr_eq(previous, &plan));
                }
                previous = Some(plan);
            }
        }
        assert!(previous.is_some());
    }

    #[test]
    fn all_static_operand_kinds_are_prepared_before_any_execution() {
        let sheet = stylesheet(
            r#"
        <xsl:param name="p" select="'P'"/>
        <xsl:variable name="g" select="concat($p, '!')"/>
        <xsl:key name="k" match="item" use="@n"/>
        <xsl:template match="/">
          <xsl:for-each select="r/item">
            <xsl:sort select="@n" order="{'descending'}"/>
            <xsl:variable name="v" select="$g"/>
            <xsl:if test="@n != ''">
              <xsl:element name="{'out'}"><xsl:attribute name="{'a'}"><xsl:value-of select="$v"/></xsl:attribute></xsl:element>
              <xsl:number value="number(@n)" format="{'01'}"/>
              <xsl:number count="item[@n]" from="r"/>
              <xsl:value-of select="key('k', @n)/@n"/>
              <out a="{$g}"/>
              <xsl:call-template name="named"><xsl:with-param name="q" select="'Q'"/></xsl:call-template>
            </xsl:if>
          </xsl:for-each>
        </xsl:template>
        <xsl:template name="named"><xsl:param name="q" select="'default'"/><xsl:value-of select="$q"/></xsl:template>
    "#,
        );
        for expr in [
            "'P'",
            "concat($p, '!')",
            "@n",
            "r/item",
            "'descending'",
            "$g",
            "@n != ''",
            "'out'",
            "'a'",
            "$v",
            "number(@n)",
            "'01'",
            "//item[@n]",
            "//r",
            "key('k', @n)/@n",
            "'Q'",
            "'default'",
            "$q",
            "//item",
        ] {
            assert!(
                sheet
                    .prepared
                    .expressions
                    .get(expr)
                    .is_some_and(Result::is_ok),
                "{expr}"
            );
        }
        let before = XPath::compilation_count();
        for (input, expected) in [
            ("<r><item n='2'/><item n='1'/></r>", "0212Q0121Q"),
            ("<r><item n='3'/></r>", "0313Q"),
        ] {
            for _ in 0..2 {
                let result = sheet.collect_transform(&document(input)).unwrap();
                assert_eq!(result.output(), expected);
            }
        }
        assert_eq!(
            XPath::compilation_count(),
            before,
            "static execution parsed XPath"
        );
    }

    #[test]
    fn global_dependency_analysis_preserves_references_in_extension_content() {
        let sheet = stylesheet(
            r#"
      <xsl:variable name="g">
        <ext:ignored xmlns:ext="urn:extension" xsl:extension-element-prefixes="ext">
          <out a="{$h}"/>
          <xsl:fallback><xsl:text>g</xsl:text></xsl:fallback>
        </ext:ignored>
      </xsl:variable>
      <xsl:variable name="h" select="'h'"/>
      <xsl:template match="/"><xsl:value-of select="concat($g, $h)"/></xsl:template>
    "#,
        );
        assert_eq!(
            sheet.prepared.global_dependencies[&sheet.global_index["g"]],
            vec!["h".to_string()]
        );
        let before = XPath::compilation_count();
        assert_eq!(
            sheet.collect_transform(&document("<r/>")).unwrap().output(),
            "gh"
        );
        assert_eq!(XPath::compilation_count(), before);
    }

    #[test]
    fn dynamic_expressions_remain_execution_local() {
        let sheet = stylesheet(
            r#"<xsl:template match="/"><xsl:value-of select="dyn:evaluate(string(/r/@expression))"/></xsl:template>"#,
        );
        let before = XPath::compilation_count();
        for (expression, expected) in [("1+2", "3"), ("2+5", "7"), ("1+2", "3")] {
            let input = document(&format!("<r expression='{expression}'/>"));
            assert_eq!(sheet.collect_transform(&input).unwrap().output(), expected);
        }
        assert_eq!(XPath::compilation_count() - before, 3);
        assert!(!sheet.prepared.expressions.contains_key("1+2"));
    }

    #[test]
    fn forward_compatible_errors_are_retained_but_only_reported_when_executed() {
        let sheet = compile(r#"
      <xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="text"/>
        <xsl:template match="/">
          <xsl:if test="/r/@run"><xsl:value-of select="("/></xsl:if>
          <xsl:future><xsl:value-of select="also invalid ("/><xsl:fallback>ok</xsl:fallback></xsl:future>
        </xsl:template>
      </xsl:stylesheet>"#).unwrap();
        sheet.prepared.expressions["("].as_ref().unwrap_err();
        let before = XPath::compilation_count();
        assert_eq!(
            sheet.collect_transform(&document("<r/>")).unwrap().output(),
            "ok"
        );
        sheet
            .collect_transform(&document("<r run='yes'/>"))
            .unwrap_err();
        assert_eq!(XPath::compilation_count(), before);
    }

    #[test]
    fn split_key_patterns_are_prepared_and_reused() {
        let sheet = stylesheet(
            r#"
      <xsl:key name="k" match="item" use="@n"/>
      <xsl:template match="/"><xsl:apply-templates select="r/item"/></xsl:template>
      <xsl:template match="key('k','1') | key('k','2')"><xsl:value-of select="@n"/></xsl:template>
    "#,
        );
        let before = XPath::compilation_count();
        assert_eq!(
            sheet
                .collect_transform(&document("<r><item n='1'/><item n='2'/></r>"))
                .unwrap()
                .output(),
            "12"
        );
        assert_eq!(XPath::compilation_count(), before);
    }

    #[test]
    fn concurrent_reuse_keeps_globals_and_document_context_separate() {
        let sheet = stylesheet(
            r#"
      <xsl:variable name="g" select="/r/@value"/>
      <xsl:template match="/"><xsl:value-of select="concat($g, $g)"/></xsl:template>
    "#,
        );
        thread::scope(|scope| {
            for value in ["a", "b", "c", "d"] {
                let sheet = &sheet;
                scope.spawn(move || {
                    for _ in 0..4 {
                        let doc = document(&format!("<r value='{value}'/>"));
                        assert_eq!(
                            sheet.collect_transform(&doc).unwrap().output(),
                            value.repeat(2)
                        );
                    }
                });
            }
        });
    }

    #[test]
    fn reuse_does_not_capture_host_declarations_ids_or_state() {
        use crate::SyncCell;
        use crate::xpath::{Arity, Value};
        use crate::xslt::{ExtensionFunction, ExtensionFunctions, TransformationOptions};

        struct Host {
            declarations: [ExtensionFunction<'static>; 1],
            value: &'static str,
            calls: SyncCell<usize>,
        }
        impl ExtensionFunctions for Host {
            fn declarations(&self) -> &[ExtensionFunction<'_>] {
                &self.declarations
            }

            fn call(
                &self,
                id: usize,
                args: &[Value],
                _: crate::dom::NodeRef<'_, dyn Navigator + '_>,
            ) -> Result<Option<Value>> {
                assert_eq!(id, self.declarations[0].id);
                assert_eq!(args, Vec::<crate::xpath::Value>::new());
                self.calls.set(self.calls.get() + 1);
                Ok(Some(Value::Str(self.value.into())))
            }
        }
        let sheet = stylesheet(
            r#"<xsl:template match="/" xmlns:h="urn:host"><xsl:value-of select="h:value()"/></xsl:template>"#,
        );
        let doc = document("<r/>");
        let before = XPath::compilation_count();
        for (id, value) in [(7, "first"), (31, "second"), (9, "third")] {
            let host = Host {
                declarations: [ExtensionFunction {
                    namespace: "urn:host",
                    local: "value",
                    arity: Arity::Exactly(0),
                    id,
                }],
                value,
                calls: SyncCell::new(0),
            };
            let options = TransformationOptions::new().with_functions(&host);
            assert_eq!(
                sheet
                    .collect_transform_with_options(&doc, &options)
                    .unwrap()
                    .output(),
                value
            );
            assert_eq!(host.calls.get(), 1);
        }
        sheet.collect_transform(&doc).unwrap_err();
        assert_eq!(XPath::compilation_count(), before);
    }

    #[test]
    fn compile_reuses_precompiled_expressions_and_handles_cached_deferred_errors() {
        let sheet =
            stylesheet(r#"<xsl:key name="k" match="item" use="@id"/><xsl:template match="/"/>"#);
        let mut precompiled = BTreeMap::new();
        precompiled.insert(
            Box::<str>::from("preseeded"),
            PreparedXPath::compile("1 + 1"),
        );
        precompiled.insert(Box::<str>::from("@id"), PreparedXPath::compile("@id"));
        let prepared = PreparedStylesheet::compile(&sheet, precompiled).unwrap();
        assert!(prepared.expressions.contains_key("preseeded"));
        assert!(prepared.expressions.contains_key("@id"));

        // Repeated invalid expression in forward-compatible deferred context hits cached Err with deferred=true.
        let repeated_deferred = compile(format!(
            "<xsl:stylesheet version='2.0' xmlns:xsl='{XSL_NS}'>\
             <xsl:output method='text'/>\
             <xsl:template match='/'>\
               <xsl:if test='false()'><xsl:value-of select='['/><xsl:value-of select='['/></xsl:if>\
             </xsl:template></xsl:stylesheet>"
        ))
        .unwrap();
        assert_eq!(
            repeated_deferred
                .collect_transform(&document("<r/>"))
                .unwrap()
                .output(),
            ""
        );

        // Invalid expression cached under deferred=true must still fail when encountered with deferred=false.
        let mut cached_err = PreparedStylesheet::default();
        cached_err.expression("[", true).unwrap();
        cached_err.expression("[", false).unwrap_err();
        compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{XSL_NS}'>\
             <xsl:template match='/'>\
               <out xsl:version='2.0'><xsl:if test='false()'><xsl:value-of select='['/></xsl:if></out>\
               <xsl:value-of select='['/>\
             </xsl:template></xsl:stylesheet>"
        ))
        .unwrap_err();
    }
}
