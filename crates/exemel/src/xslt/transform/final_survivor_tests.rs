use super::*;
use core::sync::atomic;

#[test]
fn dec10_default_expression_slots_preserve_the_full_transform_retention_boundary() {
    let sheet = xml_sheet(
        "<xsl:template match='/'><out first='plainx' value='{ count(xyzzy) }'>\
         <xsl:variable name='unused' select='xyzzy'/>\
         <xsl:value-of select='count(xyzzy)'/></out></xsl:template>",
    );
    let source = document("<xyzzy/>");
    let body = sheet.templates[0].body;
    let root = source.root_handle().as_node();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.materialization = crate::xpath::MaterializationBudget::new(10_000);
    ready!(tx, tx.instantiate(body, root, None, None, &mut Vars::new())).unwrap();
    let used = 10_000 - tx.materialization.remaining();
    assert_eq!(
        tx.out.finish_checked().unwrap(),
        "<out first=\"plainx\" value=\"1\">1</out>"
    );
    assert_eq!(used, 799);
    for allowance in 0..used {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
        assert_eq!(
            ready!(tx, tx.instantiate(body, root, None, None, &mut Vars::new()))
                .unwrap_err()
                .context(),
            Some("XPath materialization budget exceeded")
        );
    }
}

#[test]
fn dec10_secondary_fragment_roots_preserve_absolute_patterns_and_each_work_failure() {
    let sheet = sheet(
        r#"<xsl:variable name="v"><r xmlns:p="urn:p"><p:i>one</p:i></r></xsl:variable>
        <xsl:variable name="w"><r xmlns:p="urn:p"><p:i>two</p:i></r></xsl:variable>
        <xsl:template match="/" xmlns:p="urn:p" xmlns:e="http://exslt.org/common">
          <xsl:apply-templates select="/r/p:i" mode="m"/>
          <xsl:value-of select="count(document('')/xsl:stylesheet)"/>
          <xsl:apply-templates select="e:node-set($v)/r/p:i | e:node-set($w)/r/p:i" mode="m"/>
        </xsl:template>
        <xsl:template xmlns:p="urn:p" match="/r/p:i[/r/p:i]" mode="m">[<xsl:value-of select="."/>]</xsl:template>"#,
    );
    let source = document("<r xmlns:p='urn:p'><p:i>base</p:i></r>");
    let calls = U64Cell::new(0);
    let used = U64Cell::new(0);
    let count = |units| {
        calls.set(calls.get() + 1);
        used.set(used.get() + units);
        Ok(())
    };
    assert_eq!(
        sheet
            .collect_transform_with_options(
                &source,
                &TransformationOptions::new().with_work_meter(&count)
            )
            .unwrap()
            .output(),
        "[base]1[one][two]"
    );
    let total = calls.get();
    assert_eq!((total, used.get()), (113, 1585));
    for stop in 1..=total {
        calls.set(0);
        let meter = |_| {
            calls.set(calls.get() + 1);
            if calls.get() == stop {
                Err(Error::cancelled(Position::START).with_context("secondary root denied"))
            } else {
                Ok(())
            }
        };
        assert_eq!(
            sheet
                .collect_transform_with_options(
                    &source,
                    &TransformationOptions::new().with_work_meter(&meter)
                )
                .unwrap_err()
                .context(),
            Some("secondary root denied"),
            "{stop}/{total}"
        );
    }
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    ready!(tx, tx.bind_globals()).unwrap();
    tx.materialization = crate::xpath::MaterializationBudget::new(0);
    let owner = sheet
        .templates
        .iter()
        .find(|template| template.pattern.as_ref() == "/r/p:i[/r/p:i]")
        .unwrap()
        .body;
    assert_eq!(
        ready!(tx, tx.eval_pattern_rooted("/r/p:i", Some(owner), None))
            .unwrap_err()
            .context(),
        Some("XPath materialization budget exceeded")
    );
}

#[test]
fn dec10_builtin_id_splits_newlines_and_late_key_and_node_set_charges_return_errors() {
    let sheet = sheet("<xsl:key name='k' match='i' use='@xml:id'/><xsl:template match='/'/>");
    let source = document("<r><i xml:id='one'/><i xml:id='two'/></r>");
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .map(|node| node.as_node().handle())
        .collect();
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let context = NodeRef::new(tx.source().as_navigator(), tx.source().root_handle());
    assert_eq!(
        tx.call_builtin("id", &[Value::Str("one\ntwo".into())], context)
            .unwrap(),
        Value::Nodes(nodes)
    );
    for (allowance, args) in [
        (1, vec![Value::Str("k".into()), Value::Str("x".into())]),
        (
            2 + 2 * size_of::<usize>(),
            vec![Value::Str("k".into()), Value::Num(17.0)],
        ),
    ] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
        assert_eq!(
            tx.call_builtin(
                "key",
                &args,
                NodeRef::new(tx.source().as_navigator(), tx.source().root_handle())
            )
            .unwrap_err()
            .context(),
            Some("XPath materialization budget exceeded")
        );
    }
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.materialization = crate::xpath::MaterializationBudget::new(0);
    assert_eq!(
        tx.call_builtin(
            "node-set",
            &[Value::Rtf(String::new(), Some(tx.source().root_handle()))],
            NodeRef::new(tx.source().as_navigator(), tx.source().root_handle())
        )
        .unwrap_err()
        .context(),
        Some("XPath materialization budget exceeded")
    );
}

#[test]
fn dec10_character_data_neighbors_preserve_stylesheet_whitespace() {
    let sheet = sheet("<xsl:template match='/'>left<![CDATA[ ]]>right</xsl:template>");
    assert_eq!(
        sheet.collect_transform(&document("<r/>")).unwrap().output(),
        "left right"
    );
}

#[test]
fn dec10_global_dependencies_continue_past_locals_and_dynamic_cycles_return_errors() {
    let source = document("<r/>");
    for select in ["$z_later + $a_local", "$a_local + $z_later"] {
        let sheet = sheet(&format!(
            "<xsl:variable name='first'><xsl:variable name='a_local' select='1'/><xsl:value-of select='{select}'/></xsl:variable>\
             <xsl:variable name='z_later' select='2'/>\
             <xsl:template match='/'><xsl:value-of select='$first'/></xsl:template>"
        ));
        assert_eq!(sheet.collect_transform(&source).unwrap().output(), "3");
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        assert_eq!(
            ready!(tx, tx.bind_globals()).unwrap_err().context(),
            Some("XPath materialization budget exceeded")
        );
    }
    let sheet = sheet(
        r#"<xsl:variable xmlns:dyn="http://exslt.org/dynamic" name="g" select="dyn:evaluate('$g')"/>
        <xsl:template match="/"><xsl:value-of select="$g"/></xsl:template>"#,
    );
    assert_eq!(
        sheet.collect_transform(&source).unwrap_err().context(),
        Some("circular global variable reference: g")
    );
}

#[test]
fn dec10_text_and_fragment_bodies_preserve_copy_clone_and_append_errors() {
    let sheet = sheet(
        "<xsl:template match='/'><xsl:variable name='v'><xsl:value-of select='r'/></xsl:variable></xsl:template>",
    );
    let body = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("variable"))
        .unwrap()
        .handle();
    let source = document(&format!("<r>{}</r>", "x".repeat(600)));
    let root = source.root_handle().as_node();
    let required = 600 + size_of::<NodeHandle>();
    for allowance in [0, 599, required - 1, required] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
        let result = ready!(tx, tx.text_body_parts(body, root, &Vars::new()));
        if allowance == required {
            assert_eq!(result.unwrap(), "x".repeat(600));
        } else {
            assert_eq!(
                result.unwrap_err().context(),
                Some("XPath materialization budget exceeded")
            );
        }
    }
    let remaining = U64Cell::new(1);
    let meter = |units| {
        if units > remaining.get() {
            Err(Error::cancelled(Position::START).with_context("capture denied"))
        } else {
            remaining.set(remaining.get() - units);
            Ok(())
        }
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    assert_eq!(
        ready!(tx, tx.text_body_parts(body, root, &Vars::new()))
            .unwrap_err()
            .context(),
        Some("capture denied")
    );
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.materialization = crate::xpath::MaterializationBudget::new(0);
    let mut vars = Vars::new();
    vars.insert_binding(
        "retained".into(),
        VarBinding::Shared(Arc::new(Value::Bool(true))),
    );
    assert_eq!(
        ready!(tx, tx.body_to_rtf(body, root, &vars))
            .map(|_| ())
            .unwrap_err()
            .context(),
        Some("XPath materialization budget exceeded")
    );
    let mut owned = document("<r/>");
    let root = owned.root_handle().as_node();
    owned.limit_campaign_nodes(0);
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.workspace = Workspace::Owned(owned);
    assert_eq!(
        ready!(tx, tx.body_to_rtf(body, root, &Vars::new()))
            .map(|_| ())
            .unwrap_err()
            .category(),
        Error::capacity_exceeded(Position::START).category()
    );
}

#[test]
fn dec10_preparing_template_indexes_preserves_dispatch_and_each_work_failure() {
    let mut fixtures = Vec::new();
    for count in [8, 9] {
        let mut body = "<xsl:template match='/'><xsl:apply-templates select='r/*'/></xsl:template>"
            .to_string();
        for index in 1..count {
            write!(body, "<xsl:template match='a'>{index}</xsl:template>").unwrap();
        }
        fixtures.push((body, format!("{}{}", count - 1, count - 1)));
    }
    fixtures.push((
        "<xsl:template match='/'><xsl:apply-templates select='r/*'/></xsl:template>\
         <xsl:template match='a|b'>B</xsl:template>\
         <xsl:template match='a[/r/a]'>Z</xsl:template>"
            .into(),
        "ZBZ".into(),
    ));
    fixtures.push((
        "<xsl:key name='k' match='a' use='@n'/>\
         <xsl:template match='/'><xsl:apply-templates select='r/*'/></xsl:template>\
         <xsl:template match=\"key('k','x') | b\">K</xsl:template>"
            .into(),
        "KKK".into(),
    ));
    fixtures.push((
        "<xsl:variable name='a' select='1'/><xsl:variable name='b' select='$a + 2'/>\
          <xsl:template match='/'><xsl:value-of select='$b'/></xsl:template>"
            .into(),
        "3".into(),
    ));
    fixtures.push((
        "<xsl:variable name='module' select=\"document('')\"/>\
         <xsl:template match='/'><xsl:apply-templates select='$module/xsl:stylesheet/xsl:template' mode='peek'/></xsl:template>\
         <xsl:template xmlns:s='http://www.w3.org/1999/XSL/Transform' match='s:template[/s:stylesheet]' mode='peek'>T</xsl:template>".into(),
        "TT".into(),
    ));
    let source = document("<r><a n='x'/><b/><a n='x'/></r>");
    let mut observed = Vec::new();
    let mut retained = Vec::new();
    let mut callbacks = Vec::new();
    for (case, (body, expected)) in fixtures.into_iter().enumerate() {
        let sheet = sheet(&body);
        #[cfg(feature = "std")]
        let (output, lookups) =
            crate::xslt::helpers::campaign_probe::measure("lazy-template-name-lookup", || {
                sheet.collect_transform(&source).unwrap().output
            });
        #[cfg(not(feature = "std"))]
        let output = sheet.collect_transform(&source).unwrap().output;
        assert_eq!(output, expected, "{case}");
        #[cfg(feature = "std")]
        if case < 2 {
            assert!(lookups.is_empty(), "{lookups:?}");
        }
        let used = U64Cell::new(0);
        let calls = U64Cell::new(0);
        let meter = |units| {
            used.set(used.get() + units);
            calls.set(calls.get() + 1);
            Ok(())
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        #[cfg(feature = "std")]
        let (workspace, roots) = {
            let (workspace_roots, visits) =
                crate::xslt::helpers::campaign_probe::measure("whitespace-source-visit", || {
                    sheet
                        .prepare_navigator_workspace(&source, &options)
                        .unwrap()
                });
            assert!(visits.is_empty(), "{visits:?}");
            workspace_roots
        };
        #[cfg(not(feature = "std"))]
        let (workspace, roots) = sheet
            .prepare_navigator_workspace(&source, &options)
            .unwrap();
        let exchange = SharedExchange::default();
        let tx = super::resolve(
            sheet.prepare_transform(
                Workspace::Borrowed(Box::new(workspace)),
                &options,
                roots,
                Arc::clone(&exchange),
            ),
            &exchange,
            &|_| None,
        )
        .unwrap();
        retained.push(
            crate::xpath::MaterializationBudget::default().remaining()
                - tx.materialization.remaining(),
        );
        observed.push(used.get());
        callbacks.push(calls.get());
        for allowance in 0..used.get() {
            let remaining = U64Cell::new(allowance);
            let meter = |units| {
                if units > remaining.get() {
                    Err(Error::cancelled(Position::START).with_context("prepare denied"))
                } else {
                    remaining.set(remaining.get() - units);
                    Ok(())
                }
            };
            let options = TransformationOptions::new().with_work_meter(&meter);
            let (workspace, roots) = sheet
                .prepare_navigator_workspace(&source, &options)
                .unwrap();
            let exchange = SharedExchange::default();
            let result = super::resolve(
                sheet.prepare_transform(
                    Workspace::Borrowed(Box::new(workspace)),
                    &options,
                    roots,
                    Arc::clone(&exchange),
                ),
                &exchange,
                &|_| None,
            );
            let Err(error) = result else {
                panic!("insufficient preparation work");
            };
            assert_eq!(error.context(), Some("prepare denied"));
        }
    }
    assert_eq!(
        (observed, retained, callbacks),
        (
            vec![37, 26, 19, 21, 8, 379],
            vec![616, 0, 0, 4567, 201, 184],
            vec![23, 12, 16, 17, 8, 16]
        )
    );
}
use crate::xpath::Arity;
use crate::xpath::resumable::Host as XPathHost;
use crate::xslt::{ExtensionFunction, ExtensionFunctions, OutputFormat, StylesheetOptions};
use core::fmt::Write as _;

fn sheet(body: &str) -> Stylesheet {
    crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output method="text"/>{body}</xsl:stylesheet>"#
    ))
    .unwrap()
}

fn document(xml: &str) -> Document {
    Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap()
}

#[test]
fn dec10_resolved_key_names_charge_the_arc_header_and_exact_name_once() {
    let sheet = sheet("<xsl:template match='/'/>");
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let name = "key";
    let bytes = name.len() + 2 * size_of::<usize>();
    tx.materialization = crate::xpath::MaterializationBudget::new(bytes);
    assert_eq!(&*tx.resolved_key_name(name, None).unwrap(), name);
    assert_eq!(
        tx.materialization.charge(1).unwrap_err().context(),
        Some("XPath materialization budget exceeded")
    );
    tx.materialization = crate::xpath::MaterializationBudget::new(bytes - 1);
    assert_eq!(
        tx.resolved_key_name(name, None).unwrap_err().context(),
        Some("XPath materialization budget exceeded")
    );
}

#[cfg(target_pointer_width = "64")]
#[test]
fn dec10_key_indexes_refuse_each_insufficient_retention_allowance() {
    use core::sync::atomic::{AtomicU64, Ordering};
    let source = document("<r><i a='aa' b='A'/><i a='aa' b='B'/><i a='bb' b='C'/></r>");
    for (use_expr, expected_bytes, expected_work) in
        [("@a | @b", 6994, 31), ("string(@a)", 3907, 19)]
    {
        let sheet = sheet(&format!(
            "<xsl:key name='k' match='i' use='{use_expr}'/><xsl:template match='/'/>"
        ));
        let charged = AtomicU64::new(0);
        let meter = |units| {
            charged.fetch_add(units, Ordering::Relaxed);
            Ok(())
        };
        let mut baseline = new_tx(&sheet, &source, &BTreeMap::new());
        baseline.work_meter = Some(&meter);
        baseline.materialization = crate::xpath::MaterializationBudget::new(1_000_000);
        let root = baseline.source().root_handle();
        ready!(baseline, baseline.ensure_key_index("k", root)).unwrap();
        let used = 1_000_000 - baseline.materialization.remaining();
        assert_eq!(
            (used, charged.load(Ordering::Relaxed)),
            (expected_bytes, expected_work),
            "{use_expr}"
        );
        let rows: Vec<_> = source
            .document_element()
            .unwrap()
            .as_node().child_elements()
            .take(2)
            .collect();
        let values = rows
            .iter()
            .map(|row| {
                row.attributes()
                    .find(|attr| attr.local_name() == "a")
                    .unwrap()
                    .as_node()
                    .handle()
            })
            .collect();
        assert_eq!(
            baseline
                .lookup_key_value(root, "k", &Value::Nodes(values))
                .unwrap(),
            rows.iter()
                .map(|row| row.as_node().handle())
                .collect::<Vec<_>>()
        );
        for allowance in 0..used {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
            let root = tx.source().root_handle();
            assert_eq!(
                ready!(tx, tx.ensure_key_index("k", root))
                    .unwrap_err()
                    .context(),
                Some("XPath materialization budget exceeded"),
                "{use_expr}, allowance {allowance}/{used}"
            );
        }
        let mut exact = new_tx(&sheet, &source, &BTreeMap::new());
        exact.materialization = crate::xpath::MaterializationBudget::new(used);
        let root = exact.source().root_handle();
        ready!(exact, exact.ensure_key_index("k", root)).unwrap();
        let matches = exact.key_indexes.borrow();
        assert_eq!(matches[&root]["k"]["aa"].len(), 2);
        assert_eq!(matches[&root]["k"]["bb"].len(), 1);
    }
}

#[test]
fn dec10_nested_apply_and_for_each_restore_both_outer_focus_dimensions() {
    let sheet = sheet(
        "<xsl:template match='/'>\
         <xsl:for-each select='r/i'>\
           <xsl:value-of select='concat(position(), \"/\", last(), \":\")'/>\
           <xsl:apply-templates select='x'/>\
           <xsl:for-each select='x'><xsl:value-of select='position()'/></xsl:for-each>\
           <xsl:value-of select='concat(\":\", position(), \"/\", last(), \";\")'/>\
         </xsl:for-each></xsl:template>\
         <xsl:template match='x'><xsl:value-of select='last()'/></xsl:template>",
    );
    assert_eq!(
        sheet
            .collect_transform(&document("<r><i><x/></i><i><x/><x/></i><i/></r>"))
            .unwrap()
            .output(),
        "1/3:11:1/3;2/3:2212:2/3;3/3::3/3;"
    );
}

#[test]
fn dec10_builtin_coercions_and_optional_arguments_propagate_exact_failures() {
    let sheet = sheet("<xsl:template match='/'/>");
    let source = document("<r>17</r>");
    for (builtin, args) in [
        ("id", vec![Value::Num(17.0)]),
        ("key", vec![Value::Num(17.0), Value::Num(1.0)]),
        ("format-number", vec![Value::Num(17.0), Value::Num(1.0)]),
        (
            "format-number",
            vec![Value::Num(17.0), Value::Str("0".into()), Value::Num(1.0)],
        ),
        ("system-property", vec![Value::Num(17.0)]),
        ("unparsed-entity-uri", vec![Value::Num(17.0)]),
        ("function-available", vec![Value::Num(17.0)]),
        ("element-available", vec![Value::Num(17.0)]),
    ] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        assert_eq!(
            tx.call_builtin(
                builtin,
                &args,
                NodeRef::new(tx.source().as_navigator(), tx.source().root_handle())
            )
            .unwrap_err()
            .context(),
            Some("XPath materialization budget exceeded"),
            "{builtin:?}",
        );
    }
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let context = NodeRef::new(tx.source().as_navigator(), tx.source().root_handle());
    for malformed in ["", "a:b:c", "a b", ":a"] {
        assert_eq!(
            tx.call_builtin("system-property", &[Value::Str(malformed.into())], context,)
                .unwrap_err()
                .context(),
            Some("system-property() requires a QName"),
        );
    }
    for args in [
        vec![],
        vec![Value::Str("k".into())],
        vec![Value::Num(1.0); 3],
    ] {
        assert_eq!(
            tx.call_builtin("key", &args, context)
                .unwrap_err()
                .context(),
            Some("key() takes exactly two arguments"),
        );
    }
    let foreign = document("<foreign/>");
    let expected: Error = crate::dom::Navigator::resolve(&source, foreign.root_handle().as_node())
        .unwrap_err()
        .into();
    let error = tx
        .call_builtin(
            "generate-id",
            &[Value::Nodes(vec![foreign.root_handle().as_node()])],
            context,
        )
        .unwrap_err();
    assert_eq!(error.category(), expected.category());
    assert_eq!(error.context(), expected.context());
}

#[test]
fn dec10_prepared_sort_flags_evaluate_dynamic_keyword_values() {
    let sheet = sheet(
        r#"<xsl:template match="/"><xsl:for-each select="r/i"><xsl:sort data-type="{'number'}" order="{'descending'}" case-order="{'upper-first'}"/><xsl:value-of select="."/></xsl:for-each></xsl:template>"#,
    );
    assert_eq!(
        sheet
            .collect_transform(&document("<r><i>10</i><i>2</i></r>"))
            .unwrap()
            .output(),
        "102"
    );
}

#[test]
fn dec10_sorting_propagates_each_retention_failure_and_keeps_child_names_and_outer_focus() {
    let source = document(
        "<r><i id='a' v='2'><not>100</not><v>2</v></i><i id='b' v='11'><not>1</not><v>11</v></i></r>",
    );
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .map(|node| node.as_node().handle())
        .collect();
    let mut observed = Vec::new();
    for (select, kind, expected) in [
        ("v", "number", vec![nodes[0], nodes[1]]),
        ("number(@v)", "text", vec![nodes[1], nodes[0]]),
    ] {
        let sheet = sheet(&format!(
            "<xsl:template match='/'><xsl:for-each select='r/i'><xsl:sort select='{select}' data-type='{kind}'/></xsl:for-each></xsl:template>"
        ));
        let owner = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let work = Arc::new(U64Cell::new(u64::MAX));
        let mut baseline = new_tx(&sheet, &source, &BTreeMap::new());
        baseline.materialization = crate::xpath::MaterializationBudget::new(1_000_000)
            .with_operation_work_budget(Arc::clone(&work), "sort work");
        let root = baseline.source().root_handle();
        assert_eq!(
            ready!(
                baseline,
                baseline.sort_nodes(owner, root, nodes.clone(), &Vars::new())
            )
            .unwrap(),
            expected
        );
        let used = 1_000_000 - baseline.materialization.remaining();
        observed.push((used, u64::MAX - work.get()));
        for allowance in 0..used {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
            let root = tx.source().root_handle();
            assert_eq!(
                ready!(tx, tx.sort_nodes(owner, root, nodes.clone(), &Vars::new()))
                    .unwrap_err()
                    .context(),
                Some("XPath materialization budget exceeded"),
                "{select}, allowance {allowance}/{used}"
            );
        }
        let mut exact = new_tx(&sheet, &source, &BTreeMap::new());
        exact.ctx_position = 4;
        exact.ctx_size = 9;
        exact.materialization = crate::xpath::MaterializationBudget::new(used);
        let root = exact.source().root_handle();
        assert_eq!(
            ready!(
                exact,
                exact.sort_nodes(owner, root, nodes.clone(), &Vars::new())
            )
            .unwrap(),
            expected
        );
        exact.materialization = crate::xpath::MaterializationBudget::new(usize::MAX);
        assert_eq!(
            ready!(
                exact,
                exact.eval_string(root, "concat(position(), '/', last())", &Vars::new(), None)
            )
            .unwrap(),
            "4/9"
        );
    }
    assert_eq!(observed, [(234, 241), (934, 941)]);
}

#[cfg(feature = "std")]
#[test]
fn dec10_sort_batches_progress_when_the_sort_arity_exceeds_the_batch_target() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sorts = "<xsl:sort select='@v' data-type='number'/>".repeat(4097);
    let sheet = sheet(&format!(
        "<xsl:template match='/'><xsl:for-each select='r/i'>{sorts}</xsl:for-each></xsl:template>"
    ));
    let source = document("<r><i v='2'/><i v='1'/></r>");
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .map(|node| node.as_node().handle())
        .collect();
    let owner = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("for-each"))
        .unwrap()
        .handle();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = tx.source().root_handle();
    let (result, reservations) = measure("sort-keys", || {
        ready!(tx, tx.sort_nodes(owner, root, nodes.clone(), &Vars::new()))
    });
    assert_eq!(result.unwrap(), [nodes[1], nodes[0]]);
    assert_eq!(reservations, [4097, 4097]);
}

#[test]
fn dec10_local_qname_bindings_resolve_aliases_without_selecting_an_unrelated_prefix() {
    let sheet = sheet(
        "<xsl:template match='/' xmlns:p='urn:same' xmlns:q='urn:same' xmlns:z='urn:other'>\
         <xsl:variable name='p:v' select=\"'same'\"/>\
         <xsl:variable name='z:v' select=\"'other'\"/>\
         <xsl:value-of select='$q:v'/>\
         </xsl:template>",
    );
    assert_eq!(
        sheet.collect_transform(&document("<r/>")).unwrap().output(),
        "same"
    );
    let owner = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("template"))
        .unwrap();
    assert_eq!(
        XPath::compile("name(namespace::p)")
            .unwrap()
            .evaluate(owner)
            .unwrap(),
        Value::Str("p".into())
    );
    assert_eq!(
        XPath::compile("string(namespace::p)")
            .unwrap()
            .evaluate(owner)
            .unwrap(),
        Value::Str("urn:same".into())
    );
}

#[test]
fn dec10_non_element_stylesheet_owners_use_an_empty_namespace_environment() {
    let sheet = sheet("<xsl:template match='/' xmlns:p='urn:p'>sentinel</xsl:template>");
    let owner = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.kind() == NodeKind::Text && node.stylesheet_text() == Some("sentinel"))
        .unwrap();
    let context = sheet
        .xpath_context_budgeted(
            Some(owner),
            &Vars::new(),
            &Vars::new(),
            &crate::xpath::MaterializationBudget::new(usize::MAX),
        )
        .unwrap();
    let source = document("<r xmlns:p='urn:p'><p:item/></r>");
    assert_eq!(
        XPath::compile("count(/*)")
            .unwrap()
            .evaluate_with(source.root().as_node(), &context)
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("/r/p:item")
            .unwrap()
            .evaluate_with(source.root().as_node(), &context)
            .unwrap(),
        Value::Nodes(Vec::new())
    );
}

#[test]
fn dec10_nested_results_restore_an_ignored_attribute_target_before_evaluating_its_body() {
    let sheet = xml_sheet(
        r#"<xsl:template match="/"><xsl:element name="{'bad name'}"><inner/><xsl:attribute name="ignored"><xsl:value-of select="$must-not-be-read"/></xsl:attribute></xsl:element><after/></xsl:template>"#,
    );
    assert_eq!(
        sheet.collect_transform(&document("<r/>")).unwrap().output(),
        "<inner></inner><after></after>"
    );
}

#[test]
fn dec10_appending_a_detached_document_preserves_already_admitted_number_streams() {
    let sheet = sheet("<xsl:template match='/'><xsl:number/></xsl:template>");
    let source = document("<r/>");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("number"))
        .unwrap()
        .handle();
    let owned = document("<r><i/><i/><i/></r>");
    let target = owned
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .last()
        .unwrap()
        .as_node()
        .handle();
    let deny = U64Cell::new(0);
    let meter = |_units| {
        if deny.get() == 0 {
            Ok(())
        } else {
            Err(Error::cancelled(Position::START).with_context("cached count must not walk again"))
        }
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.workspace = Workspace::Owned(owned);
    tx.work_meter = Some(&meter);
    assert_eq!(
        ready!(tx, tx.sibling_position(instruction, target, None, None)).unwrap(),
        3
    );
    let before_append = tx.workspace.revision();
    let mut extra = document("<aux xmlns:p='urn:p'/>");
    extra.materialize_namespace_nodes().unwrap();
    tx.workspace.append_document(&extra).unwrap();
    assert_eq!(tx.workspace.revision(), before_append);
    deny.set(1);
    assert_eq!(
        ready!(tx, tx.sibling_position(instruction, target, None, None)).unwrap(),
        3
    );
    let Workspace::Owned(doc) = &mut tx.workspace else {
        panic!("owned source fixture");
    };
    doc.limit_campaign_nodes(0);
    assert_eq!(
        tx.append_detached_fragment(&[crate::xslt::result::RtfOp::Text("full".into())])
            .unwrap_err()
            .category(),
        Error::capacity_exceeded(Position::START).category()
    );
}

fn xml_sheet(body: &str) -> Stylesheet {
    crate::xslt::test_support::compile(format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL_NS}"><xsl:output method="xml" omit-xml-declaration="yes"/>{body}</xsl:stylesheet>"#
    )).unwrap()
}

#[test]
fn interrupted_campaign_copy_text_and_scalar_copy_of_keep_xml_escaping() {
    let sheet = xml_sheet(
        r#"<xsl:template match="/"><out><xsl:copy-of select="'&lt;&amp;&#13;'"/><xsl:for-each select="r/text()"><xsl:copy/></xsl:for-each></out></xsl:template>"#,
    );
    assert_eq!(
        sheet
            .collect_transform(&document("<r>&lt;&amp;&#13;</r>"))
            .unwrap()
            .into_output(),
        "<out>&lt;&amp;&#13;&lt;&amp;&#13;</out>",
    );
}

#[test]
fn interrupted_campaign_comment_text_capture_ignores_nested_comments_and_nontext_copies() {
    for instruction in ["comment", "copy"] {
        let sheet = xml_sheet(&format!(
            r#"<xsl:template match="/"><out><xsl:comment>A<xsl:{instruction}><xsl:message terminate="yes">must not run</xsl:message></xsl:{instruction}>B</xsl:comment></out></xsl:template>"#
        ));
        assert_eq!(
            sheet
                .collect_transform(&document("<r/>"))
                .unwrap()
                .into_output(),
            "<out><!--AB--></out>",
        );
    }
}

#[test]
fn interrupted_campaign_extension_fallback_filters_xslt_siblings_and_charges_one_step() {
    let sheet = crate::xslt::test_support::compile(format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL_NS}" xmlns:e="urn:e" extension-element-prefixes="e"><xsl:output method="text"/><xsl:template match="/"><e:unknown><xsl:text>not fallback</xsl:text><xsl:fallback>ok</xsl:fallback></e:unknown></xsl:template></xsl:stylesheet>"#)).unwrap();
    let source = document("<r/>");
    assert_eq!(
        sheet.collect_transform(&source).unwrap().into_output(),
        "ok"
    );
    let charges = LockCell::new(Vec::new());
    let meter = |units| {
        charges.borrow_mut().push(units);
        Ok(())
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    let mut frames = ContentFrames::new(Vars::new());
    frames
        .push(
            &mut tx,
            sheet.templates[0].body,
            source.root_handle().as_node(),
            None,
            None,
            None,
        )
        .unwrap();
    charges.borrow_mut().clear();
    assert!(matches!(
        ready!(tx, frames.step(&mut tx)).unwrap(),
        FrameProgress::Pending
    ));
    assert_eq!(*charges.borrow_mut(), [1]);
    frames.unwind(&mut tx);
}

#[test]
fn interrupted_campaign_pi_frames_charge_exact_lengths_and_partition_long_targets() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    let charges = LockCell::new(Vec::new());
    let meter = |units| {
        charges.borrow_mut().push(units);
        Ok(())
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.out = ResultWriter::with_meter(
        OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        },
        Some(&meter),
    );
    tx.out
        .enable_streaming_with_method(Some(OutputFormat::Xml.into()));
    let target = "a".repeat(1025);
    let data = "data";
    let mut frames = ContentFrames::new(Vars::new());
    frames
        .push_pi(&mut tx, target.clone(), data.into())
        .unwrap();
    assert_eq!(
        *charges.borrow_mut(),
        [target.len() as u64 + 2 * data.len() as u64 + 8]
    );
    while matches!(
        ready!(tx, frames.step(&mut tx)).unwrap(),
        FrameProgress::Pending
    ) {}
    assert_eq!(
        tx.out.finish_checked().unwrap(),
        format!("<?{target} {data}?>")
    );
}

#[test]
fn interrupted_campaign_attribute_set_batches_keep_name_order_and_exact_work() {
    let sheet = xml_sheet(
        r#"<xsl:attribute-set name="s"><xsl:attribute name="x">s1</xsl:attribute></xsl:attribute-set><xsl:attribute-set name="s"><xsl:attribute name="x">s2</xsl:attribute></xsl:attribute-set><xsl:attribute-set name="t"><xsl:attribute name="x">t</xsl:attribute></xsl:attribute-set><xsl:template match="/"><out xsl:use-attribute-sets="s t"/></xsl:template>"#,
    );
    let source = document("<r/>");
    let output = document(&sheet.collect_transform(&source).unwrap().into_output());
    assert_eq!(
        output.document_element().unwrap().attribute("x").as_deref(),
        Some("t")
    );
    let charges = LockCell::new(Vec::new());
    let meter = |units| {
        charges.borrow_mut().push(units);
        Ok(())
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    let mut pending = Vec::new();
    tx.push_attribute_sets(&mut pending, "s t", sheet.doc.root())
        .unwrap();
    assert_eq!(*charges.borrow_mut(), [1, 1, 1, 2]);
    let expected: Vec<_> = sheet.attribute_sets["s"]
        .iter()
        .copied()
        .chain(sheet.attribute_sets["t"].iter().copied())
        .collect();
    assert_eq!(
        pending
            .into_iter()
            .rev()
            .map(|(node, attribute)| {
                assert!(!attribute);
                node
            })
            .collect::<Vec<_>>(),
        expected
    );
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_selection_strips_before_focus_and_skips_empty_rule_probes() {
    use crate::xslt::helpers::campaign_probe::measure;
    for apply in [false, true] {
        let selection = if apply {
            r#"<xsl:apply-templates select="r/node()"/>"#.to_string()
        } else {
            r#"<xsl:for-each select="r/node()"/>"#.to_string()
        };
        let sheet = sheet(&format!(
            r#"<xsl:template match="/">{selection}</xsl:template>"#
        ));
        let source = document("<r> <i/> </r>");
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(
                &mut tx,
                sheet.templates[0].body,
                source.root_handle().as_node(),
                None,
                None,
                None,
            )
            .unwrap();
        let (result, probes) = measure("strip-rule-probe", || ready!(tx, frames.step(&mut tx)));
        result.unwrap();
        assert_eq!(probes, [] as [usize; 0]);
        frames.unwind(&mut tx);
    }
    let sheet = sheet(
        r#"<xsl:strip-space elements="*"/><xsl:template match="/"><xsl:apply-templates select="r/node()"/></xsl:template><xsl:template match="i"><xsl:value-of select="position()"/>/<xsl:value-of select="last()"/></xsl:template>"#,
    );
    let source = document("<r> <i/> </r>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    ready!(
        tx,
        tx.instantiate(
            sheet.templates[0].body,
            source.root_handle().as_node(),
            None,
            None,
            &mut Vars::new()
        )
    )
    .unwrap();
    assert_eq!(tx.out.finish_checked().unwrap(), "1/1");
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_empty_parameters_need_no_plan_and_unknown_supplied_names_are_filtered() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(r#"<xsl:template match="/"><xsl:param name="known"/></xsl:template>"#);
    let source = document("<r/>");
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let body = sheet.templates[0].body;
    let (result, plans) = measure("template-parameter-plan", || {
        tx.filter_params_for_template(body, &BTreeMap::new())
    });
    assert!(result.unwrap().is_empty());
    assert_eq!(plans, [] as [usize; 0]);
    let supplied = BTreeMap::from([
        (Arc::from("known"), VarBinding::value(Value::Num(1.0))),
        (Arc::from("unknown"), VarBinding::value(Value::Num(2.0))),
    ]);
    let filtered = tx.filter_params_for_template(body, &supplied).unwrap();
    assert_eq!(
        filtered.keys().map(AsRef::as_ref).collect::<Vec<&str>>(),
        ["known"]
    );
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_attribute_set_execution_scans_only_declarations_and_charges_each_item() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = xml_sheet(
        r#"<xsl:attribute-set name="s"><xsl:attribute name="x">s1</xsl:attribute></xsl:attribute-set><xsl:attribute-set name="s"><xsl:attribute name="x">s2</xsl:attribute></xsl:attribute-set><xsl:attribute-set name="t"><xsl:attribute name="x">t</xsl:attribute></xsl:attribute-set><xsl:template match="/"/>"#,
    );
    let source = document("<r/>");
    let charges = LockCell::new(Vec::new());
    let meter = |units| {
        charges.borrow_mut().push(units);
        Ok(())
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    tx.out.start_element("out");
    tx.out_ns.push(Vec::new());
    let (result, scans) = measure("attribute-set-declaration-scan", || {
        ready!(
            tx,
            tx.apply_attribute_sets(
                "s t",
                sheet.doc.root(),
                source.root_handle().as_node(),
                None,
                None,
                &mut Vars::new()
            )
        )
    });
    result.unwrap();
    assert_eq!(
        scans,
        sheet.attribute_sets["s"]
            .iter()
            .chain(&sheet.attribute_sets["t"])
            .map(|node| node.index())
            .collect::<Vec<_>>(),
    );
    assert_eq!(charges.borrow_mut().iter().sum::<u64>(), 535);
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_literal_attribute_fast_path_avoids_only_the_unqualified_copy() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = xml_sheet(
        r#"<xsl:template xmlns:p="urn:p" match="/"><xsl:for-each select="r"><out a="{@v}" p:a="{@v}"/></xsl:for-each></xsl:template>"#,
    );
    let value = "x".repeat(4096);
    let source = document(&format!("<r v='{value}'/>"));
    let (output, copies) = measure("literal-attribute-copy", || {
        sheet.collect_transform(&source).unwrap().into_output()
    });
    assert_eq!(copies, [value.len()]);
    assert!(output.contains(&format!(" a=\"{value}\"")));
    assert!(output.contains(&format!(" p:a=\"{value}\"")));
}

#[test]
fn interrupted_campaign_literal_namespace_aliases_never_rebind_the_xml_prefix() {
    let sheet = xml_sheet(
        r#"<xsl:namespace-alias xmlns:p="urn:alias" stylesheet-prefix="xml" result-prefix="p"/><xsl:template match="/"><out xml:lang="en"/></xsl:template>"#,
    );
    let output = sheet
        .collect_transform(&document("<r/>"))
        .unwrap()
        .into_output();
    assert!(!output.contains("xmlns:xml="), "{output}");
    assert!(output.contains("lang=\"en\""), "{output}");
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_literal_globals_need_no_bound_expression_allocation() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(r#"<xsl:variable name="g" select="'literal'"/><xsl:template match="/"/>"#);
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.globals = Vars::new();
    tx.base_ctx = None;
    let (result, bindings) = measure("shared-variable-bind", || ready!(tx, tx.bind_globals()));
    result.unwrap();
    assert_eq!(bindings, [1]);
    assert!(tx.bound_slots.borrow().is_empty());
    assert_eq!(tx.globals.get("g"), Some(&Value::Str("literal".into())));
}

#[test]
fn interrupted_campaign_document_base_uses_the_primary_and_exact_workspace_entry() {
    let sheet = sheet("<xsl:template match='/'/>");
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.documents.borrow_mut().source_uri = Some(String::from("https://example.test/primary.xml"));
    let a = tx.workspace.append_document(&document("<a/>")).unwrap();
    let b = tx.workspace.append_document(&document("<b/>")).unwrap();
    tx.workspace_docs
        .insert((false, String::from("https://example.test/a.xml")), a);
    tx.workspace_docs
        .insert((false, String::from("https://example.test/b.xml")), b);
    for (root, expected) in [
        (
            source.root_handle().as_node(),
            "https://example.test/primary.xml",
        ),
        (a, "https://example.test/a.xml"),
        (b, "https://example.test/b.xml"),
    ] {
        assert_eq!(tx.document_base(NodeRef::new(tx.source(), root)), expected);
    }
}

#[test]
fn interrupted_campaign_global_variable_bodies_preserve_space_and_declaration_namespaces() {
    let sheet = sheet(
        r#"<xsl:variable name="v" xml:space="preserve"> </xsl:variable><xsl:variable xmlns:p="urn:local" name="n" select="count(/r/p:i)"/><xsl:template match="/"><xsl:value-of select="concat('[',string($v),']:',string($n))"/></xsl:template>"#,
    );
    let output = sheet
        .collect_transform(&document("<r xmlns:p='urn:local'><p:i/></r>"))
        .unwrap()
        .into_output();
    assert_eq!(output, "[ ]:1");
}

#[test]
fn interrupted_campaign_template_pattern_dispatch_uses_global_phase_and_key_plans() {
    let sheet = sheet(
        r#"<xsl:key name="k" match="i" use="@v"/><xsl:template match="i"/><xsl:template match="key('k','x')"/>"#,
    );
    let source = document("<i v='x'/>");
    let node = source.document_element_handle().unwrap().as_node();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    assert_eq!(
        ready!(tx, tx.eval_template_pattern(0, None)).unwrap(),
        vec![node]
    );
    assert!(tx.bound_slots.borrow().is_empty());
    tx.global_state = Some(BTreeMap::new());
    assert_eq!(
        ready!(tx, tx.eval_template_pattern(0, None)).unwrap(),
        vec![node]
    );
    assert!(!tx.bound_slots.borrow().is_empty());
    tx.global_state = None;
    assert_eq!(
        ready!(tx, tx.eval_template_pattern(1, None)).unwrap(),
        vec![node]
    );
}

#[test]
fn interrupted_campaign_pattern_binding_errors_propagate_during_and_after_globals() {
    for during_initialization in [true, false] {
        let sheet = sheet(r#"<xsl:variable name="g" select="42"/><xsl:template match="/"/>"#);
        let source = document("<r/>");
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let _ = ready!(tx, tx.eval_pattern_rooted("id($g)", None, None));
        assert_eq!(tx.compiled("id($g)").unwrap().variable_references(), ["g"]);
        tx.base_ctx = None;
        if during_initialization {
            tx.globals = Vars::new();
            tx.global_state = Some(BTreeMap::new());
        } else {
            ready!(tx, tx.bind_globals()).unwrap();
        }
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        let error = ready!(tx, tx.eval_pattern_rooted("id($g)", None, None)).expect_err(
            if during_initialization {
                "initializing globals"
            } else {
                "completed globals"
            },
        );
        assert_eq!(
            error.context(),
            Some("XPath materialization budget exceeded")
        );
    }
}

#[test]
fn interrupted_campaign_dispatch_preparation_respects_import_intervals_modes_and_later_candidates()
{
    let root = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL_NS}"><xsl:import href="a.xsl"/><xsl:import href="b.xsl"/><xsl:template name="other" match="r" mode="other"/><xsl:template name="main" match="r"/></xsl:stylesheet>"#
    );
    let sheet = crate::xslt::test_support::compile_with_loader(
        root, &StylesheetOptions::default(),
        &|uri| Some(document(&format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL_NS}">{}<xsl:template name="{}" match="r"/></xsl:stylesheet>"#,
            if uri.ends_with("b.xsl") { r#"<xsl:import href="c.xsl"/>"# } else { "" },
            if uri.ends_with("a.xsl") { "a" } else if uri.ends_with("b.xsl") { "b" } else { "c" }
        ))),
    ).unwrap();
    let named = |name| {
        sheet
            .templates
            .iter()
            .position(|template| {
                sheet
                    .doc
                    .node(template.body)
                    .unwrap()
                    .stylesheet_attribute("name")
                    == Some(name)
            })
            .unwrap()
    };
    let c = named("c");
    let b = named("b");
    let source = document("<r/>");
    let node = source.document_element_handle().unwrap().as_node();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.global_state = Some(BTreeMap::new());
    let limit = Some(sheet.templates[b].import_precedence);
    ready!(tx, tx.prepare_dispatch(node, None, limit)).unwrap();
    assert_eq!(
        tx.node_index.get(tx.source().node_ordinal(node)),
        Some(&vec![u32::try_from(c).unwrap()])
    );
}

#[test]
fn interrupted_campaign_dispatch_preparation_propagates_match_and_index_errors() {
    let sheet = sheet(r#"<xsl:template match="key('missing','x')"/>"#);
    let source = document("<r/>");
    let node = source.document_element_handle().unwrap().as_node();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.global_state = Some(BTreeMap::new());
    let error = ready!(tx, tx.prepare_dispatch(node, None, None)).unwrap_err();
    assert_ne!(error.to_string(), "");

    let deny = |_| Err(Error::well_formedness(Position::START).with_context("dispatch meter"));
    for through_frame in [false, true] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.work_meter = Some(&deny);
        tx.unindexed_fragments
            .insert(source.root_handle().as_node());
        let error = if through_frame {
            let mut frames = ContentFrames::new(Vars::new());
            frames.push_apply(&tx, vec![node], None, None);
            ready!(tx, frames.step(&mut tx)).unwrap_err()
        } else {
            ready!(tx, tx.prepare_dispatch(node, None, None)).unwrap_err()
        };
        assert!(error.to_string().contains("dispatch meter"));
    }
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.global_state = Some(BTreeMap::new());
    tx.work_meter = Some(&deny);
    assert!(
        ready!(tx, tx.prepare_dispatch(node, None, None))
            .unwrap_err()
            .to_string()
            .contains("dispatch meter")
    );
}

#[test]
fn interrupted_campaign_numbering_propagates_from_and_sibling_admission_errors() {
    let sheet = sheet(r#"<xsl:template match="/"><xsl:number/></xsl:template>"#);
    let source = document("<r><i/></r>");
    let root = source.document_element_handle().unwrap().as_node();
    let instr = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("number"))
        .unwrap()
        .handle();
    let deny = |_| Err(Error::well_formedness(Position::START).with_context("number meter"));
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    ready!(
        tx,
        tx.multiple_numbers(instr, root, None, Some("r[$missing]"))
    )
    .unwrap_err();
    tx.work_meter = Some(&deny);
    assert!(
        ready!(tx, tx.multiple_numbers(instr, root, None, None))
            .unwrap_err()
            .to_string()
            .contains("number meter")
    );
    assert!(
        ready!(tx, tx.single_number(instr, root))
            .unwrap_err()
            .to_string()
            .contains("number meter")
    );
}

#[test]
fn interrupted_campaign_numbering_rechecks_dynamic_ancestor_and_sibling_patterns_fallibly() {
    struct Gate {
        calls: atomic::AtomicUsize,
        successes: usize,
    }
    impl ExtensionFunctions for Gate {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            &[ExtensionFunction {
                namespace: "urn:gate",
                local: "test",
                arity: Arity::Exactly(0),
                id: 0,
            }]
        }
        fn call(
            &self,
            _: usize,
            _: &[Value],
            _: NodeRef<'_, dyn crate::dom::Navigator + '_>,
        ) -> Result<Option<Value>> {
            if self
                .calls
                .fetch_add(1, atomic::Ordering::Relaxed)
                < self.successes
            {
                Ok(Some(Value::Bool(true)))
            } else {
                Err(Error::well_formedness(Position::START).with_context("number gate"))
            }
        }
    }
    for (count, from, successes) in [
        ("r", Some("r[h:test()]"), 0),
        ("r[h:test()]", None, 1),
        ("r[h:test()]", None, 2),
    ] {
        let body = format!(
            r#"<xsl:template match="/"><xsl:number xmlns:h="urn:gate" count="{count}" {}/></xsl:template>"#,
            from.map_or_else(String::new, |pattern| format!("from=\"{pattern}\""))
        );
        let sheet = sheet(&body);
        let source = document("<r><i/></r>");
        let node = source
            .root()
            .as_node().descendants()
            .find(|node| node.local_name() == Some("i"))
            .unwrap()
            .handle();
        let instr = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("number"))
            .unwrap()
            .handle();
        let gate = Gate {
            calls: atomic::AtomicUsize::new(0),
            successes,
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.host_functions = Some(&gate);
        tx.function_registry = Transform::declared_function_registry(&sheet, Some(&gate)).unwrap();
        let error = ready!(tx, tx.single_number(instr, node)).unwrap_err();
        assert!(
            error.to_string().contains("number gate"),
            "{count}: {error}"
        );
        assert_eq!(
            gate.calls.load(atomic::Ordering::Relaxed),
            successes + 1
        );
    }
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_lazy_dispatch_reads_names_only_when_the_index_omits_them() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(r#"<xsl:template match="r"/>"#);
    let source = document("<r/>");
    let node = source.document_element_handle().unwrap().as_node();
    for (lazy, active) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.lazy_name_dispatch = lazy;
        if active {
            tx.base_ctx = None;
            tx.global_state = Some(BTreeMap::new());
            ready!(tx, tx.prepare_dispatch(node, None, None)).unwrap();
        } else if lazy {
            tx.node_index = NodeIndex::default();
        }
        let position = tx.source().node_ordinal(node);
        let (found, lookups) = measure("lazy-template-name-lookup", || {
            tx.find_template_at(position, None, None)
        });
        assert_eq!(
            found.unwrap(),
            Some((
                sheet.templates[0].body,
                sheet.templates[0].import_precedence
            ))
        );
        assert_eq!(
            lookups,
            if lazy && !active {
                vec![position]
            } else {
                Vec::new()
            }
        );
    }
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_apply_imports_prepares_only_imported_patterns_and_propagates_both_errors() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = crate::xslt::test_support::compile_with_loader(
        format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL_NS}"><xsl:import href="lower.xsl"/><xsl:template match="r"><xsl:apply-imports/></xsl:template></xsl:stylesheet>"#),
        &StylesheetOptions::default(),
        &|_| Some(document(&format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL_NS}"><xsl:template match="r">lower</xsl:template></xsl:stylesheet>"#))),
    ).unwrap();
    let source = document("<r/>");
    let node = source.document_element_handle().unwrap().as_node();
    let current = &sheet.templates[1];
    let reject_bulk = |units| {
        if units == 2 {
            Err(Error::resource_limit(Position::START).with_context("import admission"))
        } else {
            Ok(())
        }
    };
    for (active, deny) in [(true, false), (true, true), (false, true)] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        if active {
            tx.base_ctx = None;
            tx.global_state = Some(BTreeMap::new());
        }
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(
                &mut tx,
                current.body,
                node,
                None,
                Some(current.import_precedence),
                None,
            )
            .unwrap();
        if deny {
            tx.work_meter = Some(&reject_bulk);
        }
        let (result, patterns) = measure("template-pattern-evaluation", || {
            ready!(tx, frames.step(&mut tx))
        });
        if deny {
            assert_eq!(result.unwrap_err().context(), Some("import admission"));
        } else {
            assert!(matches!(result.unwrap(), FrameProgress::Pending));
            assert_eq!(patterns, [0]);
        }
    }
}

#[test]
fn interrupted_campaign_instruction_capture_and_fragment_entry_propagate_drain_errors() {
    let sheet = sheet(
        r#"<xsl:template match="/"><xsl:variable name="v" select="$missing"/><xsl:message>message</xsl:message></xsl:template>"#,
    );
    let source = document("<r/>");
    let variable = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("variable"))
        .unwrap()
        .handle();
    let message = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("message"))
        .unwrap()
        .handle();
    let node = source.root_handle().as_node();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    ready!(tx, tx.xsl_instruction(variable, node, &mut Vars::new())).unwrap_err();
    let deny = |_| Err(Error::resource_limit(Position::START).with_context("capture drain"));
    for fragment in [false, true] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.out = ResultWriter::with_meter(
            OutputSettings {
                method: OutputMethod::Text,
                method_specified: true,
                omit_xml_declaration: true,
                ..OutputSettings::default()
            },
            Some(&deny),
        );
        tx.out
            .enable_streaming_with_method(Some(OutputFormat::Text.into()));
        tx.out.text("latch");
        let error = if fragment {
            ready!(tx, tx.body_to_rtf(message, node, &Vars::new()))
                .err()
                .expect("fragment capture must fail")
        } else {
            ready!(tx, tx.xsl_instruction(message, node, &mut Vars::new())).unwrap_err()
        };
        assert_eq!(error.context(), Some("capture drain"));
    }
}

#[test]
fn interrupted_campaign_copy_of_scalar_and_literal_body_entry_propagate_admission_errors() {
    for literal in [false, true] {
        let sheet = xml_sheet(if literal {
            r#"<xsl:template match="/"><out>text</out></xsl:template>"#
        } else {
            r#"<xsl:template match="/"><xsl:copy-of select="1"/></xsl:template>"#
        });
        let source = document("<r/>");
        let node = source.root_handle().as_node();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        if !literal {
            let mut warm = ContentFrames::new(Vars::new());
            warm.push(&mut tx, sheet.templates[0].body, node, None, None, None)
                .unwrap();
            ready!(tx, warm.step(&mut tx)).unwrap();
            warm.unwind(&mut tx);
        }
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, sheet.templates[0].body, node, None, None, None)
            .unwrap();
        if literal {
            tx.depth = MAX_INSTANTIATION_DEPTH;
        } else {
            tx.materialization = crate::xpath::MaterializationBudget::new(0);
        }
        let error = ready!(tx, frames.step(&mut tx)).unwrap_err();
        assert_eq!(
            error.context(),
            Some(if literal {
                "maximum XSLT instantiation depth exceeded"
            } else {
                "XPath materialization budget exceeded"
            })
        );
    }
}

#[test]
fn interrupted_campaign_key_pattern_indexing_propagates_pattern_and_final_set_charges() {
    let bad = sheet(r#"<xsl:template match="key('missing','x')"/>"#);
    let source = document("<r v='x'/>");
    let mut tx = new_tx(&bad, &source, &BTreeMap::new());
    ready!(tx, tx.index_key_patterns()).unwrap_err();

    let sheet =
        sheet(r#"<xsl:key name="k" match="r" use="@v"/><xsl:template match="key('k','x')"/>"#);
    let calls = atomic::AtomicUsize::new(0);
    let reject_at = atomic::AtomicUsize::new(usize::MAX);
    let meter = |_| {
        let call = calls.fetch_add(1, atomic::Ordering::Relaxed) + 1;
        if call == reject_at.load(atomic::Ordering::Relaxed) {
            Err(Error::resource_limit(Position::START).with_context("key final set charge"))
        } else {
            Ok(())
        }
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    ready!(tx, tx.index_key_patterns()).unwrap();
    calls.store(0, atomic::Ordering::Relaxed);
    ready!(tx, tx.index_key_patterns()).unwrap();
    let total = calls.swap(0, atomic::Ordering::Relaxed);
    assert!(total > 0);
    reject_at.store(total, atomic::Ordering::Relaxed);
    assert_eq!(
        ready!(tx, tx.index_key_patterns()).unwrap_err().context(),
        Some("key final set charge")
    );
    assert_eq!(calls.load(atomic::Ordering::Relaxed), total);
}

fn stopped_campaign_prepare<'a, 'r>(
    sheet: &'a Stylesheet,
    options: &TransformationOptions<'r>,
) -> Result<Box<Transform<'a, 'r>>> {
    let exchange = SharedExchange::default();
    resolve(
        sheet.prepare_transform(
            Workspace::Owned(document("<r><i k='0'/><i k='1'/></r>")),
            options,
            BTreeMap::new(),
            Arc::clone(&exchange),
        ),
        &exchange,
        &|_| None,
    )
}

#[test]
fn interrupted_campaign_value_strings_preserves_every_node_and_exact_string_storage() {
    let source = document("<r a='x' b='yz'/>");
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .attributes()
        .map(|attribute| attribute.handle().as_node())
        .collect();
    for (value, expected, bytes) in [
        (
            Value::Nodes(nodes),
            vec!["x", "yz"],
            2 * size_of::<String>() + 3,
        ),
        (Value::Nodes(Vec::new()), Vec::new(), 0),
        (
            Value::Str("abc".into()),
            vec!["abc"],
            size_of::<String>() + 3,
        ),
    ] {
        let budget = crate::xpath::MaterializationBudget::new(bytes);
        assert_eq!(value_strings(&value, &source, &budget).unwrap(), expected);
        assert_eq!(budget.remaining(), 0);
    }
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_global_shadowing_retains_earlier_and_namespace_equivalent_locals() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(
        r#"
        <xsl:variable name="g" select="1"/>
        <xsl:variable xmlns:p="urn:p" name="p:x" select="2"/>
        <xsl:template xmlns:p="urn:p" xmlns:q="urn:p" match="/"/>
    "#,
    );
    let source = document("<r/>");
    let owner = Some(sheet.templates[0].body);
    for (reference, local) in [("$g", "g"), ("$p:x", "{urn:p}x")] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.globals = Vars::new();
        tx.base_ctx = None;
        tx.global_state = Some(BTreeMap::new());
        let xp = tx.compiled(reference).unwrap();
        let mut locals = Vars::new();
        locals.insert(local.into(), Value::Num(7.0));
        locals.insert("z".into(), Value::Num(8.0));
        let (result, expansions) = measure("expanded-reference-name", || {
            ready!(tx, tx.ensure_global_bindings(&xp, &locals, owner))
        });
        result.unwrap();
        assert!(
            tx.globals.is_empty(),
            "a shadowed global must stay unevaluated"
        );
        assert!(tx.global_state.as_ref().unwrap().is_empty());
        if local == "g" {
            assert_eq!(
                expansions,
                [1],
                "the exact-name hit needs no second name allocation"
            );
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_global_binding_constant_contexts_skip_unused_local_walks() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.global_binding_ctx = Some(
        sheet
            .xpath_context_budgeted(None, &Vars::new(), &Vars::new(), &tx.materialization)
            .unwrap(),
    );
    let xp = tx.compiled("1 + 2").unwrap();
    assert!(!xp.may_read_variables());
    let mut locals = Vars::new();
    for i in 0..1024 {
        locals.insert(format!("v{i}").into(), Value::Num(i.into()));
    }
    let (result, visits) = measure("local-binding-visit", || {
        tx.fresh_eval_ctx(&xp, None, &locals)
    });
    result.unwrap();
    assert_eq!(visits, [] as [usize; 0]);
}

#[test]
fn interrupted_campaign_global_admission_skips_completed_state_and_propagates_active_errors() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    for active in [false, true] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let xp = tx.compiled("$missing").unwrap();
        tx.global_state = active.then(BTreeMap::new);
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        let result = ready!(tx, tx.ensure_global_bindings(&xp, &Vars::new(), None));
        if active {
            assert_eq!(
                result.unwrap_err().context(),
                Some("XPath materialization budget exceeded")
            );
            assert_eq!(
                ready!(
                    tx,
                    tx.eval_compiled_bool(source.root_handle().as_node(), &xp, &Vars::new(), None,)
                )
                .unwrap_err()
                .context(),
                Some("XPath materialization budget exceeded")
            );
        } else {
            result.unwrap();
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_navigator_and_owned_fragments_propagate_identity_exhaustion() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    let mut workspace = Workspace::Owned(document("<r/>"));
    crate::dom::DocTag::with_identity_exhausted(|| {
        assert_eq!(
            sheet
                .prepare_navigator_workspace(&source, &TransformationOptions::default())
                .err()
                .unwrap()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
        assert_eq!(
            workspace.append_fragment(&[]).unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit,
        );
    });
}

#[test]
fn interrupted_campaign_initial_root_focus_has_one_position_and_size() {
    let sheet = sheet(
        r#"<xsl:template match="/"><xsl:value-of select="position()"/>/<xsl:value-of select="last()"/></xsl:template>"#,
    );
    assert_eq!(
        sheet
            .collect_transform(&document("<r/>"))
            .unwrap()
            .into_output(),
        "1/1"
    );
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_absent_strip_and_forward_rules_skip_whole_tree_walks() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(r#"<xsl:template match="/"><a><b><c/></b></a></xsl:template>"#);
    let mut source = document("<r><i> </i><j> text </j></r>");
    let revision = source.revision();
    let ((), whitespace_visits) = measure("whitespace-source-visit", || {
        sheet.strip_source_whitespace(&mut source);
    });
    assert_eq!(whitespace_visits, [] as [usize; 0]);
    assert_eq!(source.revision(), revision);
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("c"))
        .unwrap();
    let (compatible, version_visits) = measure("forward-version-visit", || {
        crate::xslt::stylesheet::forward_compatible_at(instruction)
    });
    assert!(!compatible);
    assert_eq!(version_visits, [] as [usize; 0]);
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_null_namespace_literal_names_move_without_an_extra_copy() {
    use crate::xslt::helpers::campaign_probe::measure;
    let name = "long".repeat(256);
    let (sheet, copies) = measure("literal-local-copy", || {
        sheet(&format!(
            r#"<xsl:template match="/"><{name}/></xsl:template>"#
        ))
    });
    assert_eq!(copies, [] as [usize; 0]);
    assert_eq!(
        sheet
            .collect_transform(&document("<r/>"))
            .unwrap()
            .into_output(),
        "",
    );
}

#[test]
fn interrupted_campaign_pattern_roots_and_current_state_remain_isolated() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r><i id='primary'/></r>");
    let primary = source
        .document_element()
        .unwrap()
        .as_node()
        .first_child()
        .unwrap()
        .handle();
    let owner = Some(sheet.templates[0].body);
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let external = tx
        .workspace
        .append_document(&document("<r><i id='external'/></r>"))
        .unwrap();
    let expected = NodeRef::new(tx.source(), external)
        .first_child()
        .unwrap()
        .first_child()
        .unwrap()
        .handle();
    tx.current_node.set(primary);
    tx.current_owner.set(owner);
    assert_eq!(
        ready!(tx, tx.eval_pattern_rooted("r/i", None, Some(external))).unwrap(),
        [expected],
    );
    assert_eq!(tx.current_node.get(), primary);
    assert_eq!(tx.current_owner.get(), owner);
    let xp = tx.compiled("1").unwrap();
    assert_eq!(
        ready!(
            tx,
            tx.eval_compiled_basic(expected, &xp, &Vars::new(), None,)
        )
        .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(tx.current_node.get(), primary);
    ready!(tx, tx.eval_pattern_rooted("i[$missing]", None, None)).unwrap_err();
}

#[test]
fn interrupted_campaign_cached_keys_still_enforce_depth_and_borrow_string_names() {
    let sheet = sheet(r#"<xsl:key name="k" match="i" use="@v"/><xsl:template match="/"/>"#);
    let source = document("<r/>");
    let registry = Transform::declared_function_registry(&sheet, None).unwrap();
    let slot = registry
        .shared_declarations()
        .iter()
        .position(|declaration| declaration.name == "key")
        .unwrap();
    for depth in [0, 10] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let root = source.root_handle().as_node();
        tx.key_indexes
            .borrow_mut()
            .insert(root, BTreeMap::from([("k".into(), BTreeMap::new())]));
        tx.remember_key_name("k", None, &Arc::from("k")).unwrap();
        tx.materialization =
            crate::xpath::MaterializationBudget::new(0).with_evaluation_depth_limit(depth);
        let result = ready!(
            tx,
            XPathHost::call(
                &mut tx,
                slot,
                vec![Value::Str("k".into()), Value::Str("v".into())],
                root,
            )
        );
        if depth == 0 {
            assert_eq!(
                result.unwrap_err().context(),
                Some("maximum XPath evaluation depth exceeded")
            );
        } else {
            assert_eq!(result.unwrap(), Value::Nodes(Vec::new()));
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_reused_owner_contexts_share_name_and_cloned_step_resolutions() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(r#"<xsl:template xmlns:p="urn:p" match="/"/>"#);
    let source = document("<r xmlns:p='urn:p'><p:i/></r>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.base_ctx = Some(Context::new());
    let owner = Some(sheet.templates[0].body);
    let node = source.document_element().unwrap().as_node().handle();
    let xp = tx.compiled("p:i[position() = 1]").unwrap();
    tx.eval_ctx(&xp, owner, &Vars::new()).unwrap();
    tx.eval_ctx(&xp, owner, &Vars::new()).unwrap();
    let ((), resolutions) = measure("step-resolution", || {
        for _ in 0..8 {
            assert!(matches!(ready!(tx, tx.eval_compiled_basic(
                node, &xp, &Vars::new(), owner,
            )).unwrap(), Value::Nodes(nodes) if nodes.len() == 1));
        }
    });
    assert_eq!(resolutions, [1]);
    let ((), uncached) = measure("uncached-name-resolution", || {
        for position in 1..=8 {
            let xp = tx.compiled(&format!("p:i[{position}]")).unwrap();
            ready!(tx, tx.eval_compiled_basic(node, &xp, &Vars::new(), owner)).unwrap();
        }
    });
    assert_eq!(uncached, [] as [usize; 0]);
}

#[test]
fn interrupted_campaign_node_set_uses_the_first_of_multiple_admitted_arguments() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r a='first' b='last'/>");
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .attributes()
        .map(|attribute| attribute.handle().as_node())
        .collect();
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    assert_eq!(
        tx.workspace_call(
            "node-set",
            &[Value::Nodes(vec![nodes[0]]), Value::Nodes(vec![nodes[1]]),]
        )
        .unwrap(),
        Some(Value::Nodes(vec![nodes[0]])),
    );
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_key_hits_do_not_repeat_cache_probes_or_normalize_one_bucket() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(r#"<xsl:key name="k" match="i" use="@x"/><xsl:template match="/"/>"#);
    let source = document("<r><i x='v'/><i x='v'/></r>");
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node()
        .children()
        .map(NodeRef::handle)
        .collect();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = source.root_handle().as_node();
    tx.key_indexes.borrow_mut().insert(
        root,
        BTreeMap::from([("k".into(), BTreeMap::from([("v".into(), nodes.clone())]))]),
    );
    let (result, normalizations) = measure("key-result-order", || {
        tx.lookup_key_value(root, "k", &Value::Str("v".into()))
    });
    assert_eq!(result.unwrap(), nodes);
    assert_eq!(normalizations, [] as [usize; 0]);
    let registry = Transform::declared_function_registry(&sheet, None).unwrap();
    let slot = registry
        .shared_declarations()
        .iter()
        .position(|declaration| declaration.name == "key")
        .unwrap();
    let (result, probes) = measure("key-index-lookup", || {
        ready!(
            tx,
            XPathHost::call(
                &mut tx,
                slot,
                vec![Value::Str("k".into()), Value::Str("v".into())],
                root
            )
        )
    });
    assert_eq!(result.unwrap(), Value::Nodes(nodes));
    assert_eq!(probes, [1]);
}

#[test]
fn interrupted_campaign_key_indexes_charge_each_document_header_only_once() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = source.root_handle().as_node();
    let document_header = (size_of::<(NodeHandle, NamedKeyIndexes)>() + size_of::<usize>()) * 16;
    let named_header = (size_of::<(String, KeyValues)>() + size_of::<usize>()) * 16;
    tx.materialization =
        crate::xpath::MaterializationBudget::new(document_header + named_header + 1);
    ready!(tx, tx.ensure_key_index("a", root)).unwrap();
    assert_eq!(tx.materialization.remaining(), 0);
    assert!(tx.has_key_index("a", root));
    tx.materialization = crate::xpath::MaterializationBudget::new(named_header + 1);
    ready!(tx, tx.ensure_key_index("b", root)).unwrap();
    assert_eq!(tx.materialization.remaining(), 0);
    assert!(tx.has_key_index("a", root));
    assert!(tx.has_key_index("b", root));
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_secondary_indexes_skip_only_lazy_name_templates() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet =
        sheet(r#"<xsl:template match="i"/><xsl:template match="i[@x]"/><xsl:template match="j"/>"#);
    let source = document("<r><i x='1'/><j/></r>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.lazy_name_dispatch = true;
    let root = tx
        .workspace
        .append_document(&document("<r><i x='1'/><j/></r>"))
        .unwrap();
    let (result, evaluations) = measure("secondary-template-evaluation", || {
        ready!(tx, tx.index_templates_for_root(root))
    });
    result.unwrap();
    assert_eq!(evaluations, [1]);
    let child = NodeRef::new(tx.source(), root)
        .first_child()
        .unwrap()
        .first_child()
        .unwrap()
        .handle();
    assert_eq!(
        tx.node_index.get(tx.source().node_ordinal(child)),
        Some(&vec![1])
    );
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_global_dependency_scopes_do_not_copy_the_completed_root_name() {
    use crate::xslt::helpers::campaign_probe::measure;
    let name = "g".repeat(4096);
    let sheet = sheet(&format!(
        r#"<xsl:variable name="{name}"><xsl:variable name="local" select="1"/><xsl:value-of select="$local"/></xsl:variable><xsl:template match="/"/>"#
    ));
    let declaration = sheet
        .doc
        .root()
        .descendants()
        .find(|node| {
            node.local_name() == Some("variable")
                && node.stylesheet_attribute("name") == Some(name.as_str())
        })
        .unwrap();
    let (dependencies, scopes) = measure("global-scope-bind", || {
        Transform::global_dependencies(&sheet, declaration)
    });
    assert_eq!(dependencies, [] as [String; 0]);
    assert_eq!(scopes, ["local".len()]);
}

#[test]
fn interrupted_campaign_text_bodies_avoid_cloning_unused_locals_and_propagate_clone_errors() {
    let sheet = sheet(r#"<xsl:template match="/">ok</xsl:template>"#);
    let source = document("<r/>");
    let body = sheet.templates[0].body;
    let mut locals = Vars::new();
    locals.insert("unused".into(), Value::Str("x".repeat(4096)));
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = source.root_handle().as_node();
    tx.materialization = crate::xpath::MaterializationBudget::new(1024);
    assert_eq!(
        ready!(tx, tx.body_to_string(body, root, &locals)).unwrap(),
        "ok"
    );
    assert_eq!(
        ready!(tx, tx.capture_body_to_string(body, root, &locals))
            .unwrap_err()
            .context(),
        Some("XPath materialization budget exceeded"),
    );
    tx.depth = MAX_INSTANTIATION_DEPTH;
    assert_eq!(
        ready!(tx, tx.text_body_to_string(body, root, &Vars::new()))
            .unwrap_err()
            .context(),
        Some("maximum XSLT instantiation depth exceeded"),
    );
}

#[test]
fn interrupted_campaign_text_capture_debits_the_default_work_budget() {
    let sheet = sheet(r#"<xsl:template match="/">ok</xsl:template>"#);
    let source = document("<r/>");
    let body = sheet.templates[0].body;
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let remaining = Arc::new(U64Cell::new(1000));
    tx.default_remaining = Some(Arc::clone(&remaining));
    assert_eq!(
        ready!(
            tx,
            tx.text_body_to_string(body, source.root_handle().as_node(), &Vars::new(),)
        )
        .unwrap(),
        "ok"
    );
    assert_eq!(remaining.get(), 1000 - 1 - 1 - (2 * 6 + 32) - (2 + 128));
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_sorting_reserves_bounded_complete_batches_and_charges_empty_and_singleton_work()
 {
    use crate::xslt::helpers::campaign_probe::measure;
    use core::sync::atomic::{AtomicU64, Ordering};

    for (rows, arity, expected) in [
        (0, 1, vec![0]),
        (1, 1, vec![1]),
        (2, 1, vec![2]),
        (4096, 1, vec![4096]),
        (4097, 1, vec![4096, 1]),
        (4097, 2, vec![4096, 4096, 2]),
    ] {
        let sorts = r#"<xsl:sort select="@v" data-type="number"/>"#.repeat(arity);
        let sheet = sheet(&format!(
            r#"<xsl:template match="/"><xsl:for-each select="r/i">{sorts}</xsl:for-each></xsl:template>"#
        ));
        let source = document(&format!("<r>{}</r>", "<i v='1'/>".repeat(rows)));
        let nodes: Vec<_> = source
            .document_element()
            .unwrap()
            .as_node()
            .children()
            .map(NodeRef::handle)
            .collect();
        let owner = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let charged = AtomicU64::new(0);
        let meter = |units| {
            charged.fetch_add(units, Ordering::Relaxed);
            Ok(())
        };
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        tx.work_meter = Some(&meter);
        let (sorted, reservations) = measure("sort-keys", || {
            ready!(
                tx,
                tx.sort_nodes(
                    owner,
                    source.root_handle().as_node(),
                    nodes.clone(),
                    &Vars::new()
                )
            )
            .unwrap()
        });
        assert_eq!(sorted, nodes);
        assert_eq!(reservations, expected, "{rows} rows, {arity} keys");
        assert!(
            charged.load(Ordering::Relaxed)
                >= rows as u64 * arity as u64 * u64::from(rows.max(1).ilog2() + 1)
        );
    }
}

#[test]
fn interrupted_campaign_text_sort_missing_attributes_sort_before_nonempty_values() {
    let sheet = sheet(
        r#"<xsl:template match="/"><xsl:for-each select="r/i"><xsl:sort select="@v"/><xsl:value-of select="@id"/></xsl:for-each></xsl:template>"#,
    );
    let source = document("<r><i id='missing'/><i id='present' v='m'/></r>");
    assert_eq!(
        sheet.collect_transform(&source).unwrap().into_output(),
        "missingpresent"
    );
}

#[test]
fn interrupted_campaign_avts_keep_literal_fast_paths_slots_and_fallible_copy_boundaries() {
    use super::super::avt_segment::AvtSegment;

    let sheet = sheet(r#"<xsl:template match="/"><out a="{'abc'}"/></xsl:template>"#);
    let source = document("<r/>");
    let root = source.root_handle().as_node();
    let params = BTreeMap::new();
    let vars = Vars::new();
    let mut tx = new_tx(&sheet, &source, &params);
    assert_eq!(
        ready!(tx, tx.expand_avt("plain", root, &vars, None)).unwrap(),
        "plain"
    );
    assert!(tx.avt_cache.borrow().is_empty());

    let slot = sheet.prepared.expression_slots["'abc'"];
    for single in [true, false] {
        for allowance in [3, 6] {
            let mut tx = new_tx(&sheet, &source, &params);
            let expression = tx.compiled_slot(slot, "'abc'").unwrap();
            tx.eval_ctx(&expression, None, &vars).unwrap();
            tx.materialization
                .charge(tx.materialization.remaining() - allowance)
                .unwrap();
            let mut segments = Vec::new();
            if !single {
                segments.push(AvtSegment::Literal(String::new()));
            }
            segments.push(AvtSegment::Expr {
                source: "'abc'".into(),
                slot: Some(slot),
            });
            let result = ready!(tx, tx.expand_avt_segments(&segments, root, &vars, None));
            if allowance == 3 {
                assert_eq!(
                    result
                        .expect_err("copying the final value requires another three bytes")
                        .category(),
                    crate::ErrorCategory::ResourceLimit
                );
            } else {
                assert_eq!(result.unwrap(), "abc");
                assert_eq!(tx.materialization.remaining(), 0);
                assert!(tx.xpath_cache.borrow().is_empty());
            }
        }
    }

    let mut tx = new_tx(&sheet, &source, &params);
    tx.materialization
        .charge(tx.materialization.remaining())
        .unwrap();
    let segments = [AvtSegment::Literal("x".into())];
    assert_eq!(
        ready!(tx, tx.expand_avt_segments(&segments, root, &vars, None))
            .expect_err("literal copying must respect the exhausted allowance")
            .category(),
        crate::ErrorCategory::ResourceLimit
    );

    let mut tx = new_tx(&sheet, &source, &params);
    let segments = [
        AvtSegment::Literal(String::new()),
        AvtSegment::Expr {
            source: "(".into(),
            slot: None,
        },
    ];
    let expected = XPath::compile("(").expect_err("invalid XPath");
    assert_eq!(
        ready!(tx, tx.expand_avt_segments(&segments, root, &vars, None))
            .expect_err("an invalid runtime expression remains a normal error")
            .category(),
        expected.category()
    );
}

#[test]
fn interrupted_campaign_whitespace_cache_skips_inapplicable_nodes_and_retains_later_siblings() {
    let source = document("<r xml:space='preserve'><a> </a><b xml:space='default'> </b></r>");
    let root = source.document_element().unwrap().as_node();
    let texts: Vec<_> = root
        .descendants()
        .filter(|node| node.kind() == NodeKind::Text)
        .collect();
    let params = BTreeMap::new();
    let no_rules = sheet(r#"<xsl:template match="/"/>"#);
    let tx = new_tx(&no_rules, &source, &params);
    assert!(!tx.should_strip_source_text(texts[0]));
    assert!(tx.xml_space_cache.borrow().is_empty());

    let rules = sheet(r#"<xsl:strip-space elements="*"/><xsl:template match="/"/>"#);
    let tx = new_tx(&rules, &source, &params);
    assert!(!tx.should_strip_source_text(root));
    assert!(tx.xml_space_cache.borrow().is_empty());
    assert!(tx.should_strip_source_text(texts[1]));
    let last = texts[1].position();
    assert_eq!(tx.xml_space_cache.borrow().len(), last + 1);
    assert_eq!(tx.xml_space_cache.borrow()[last], Some(false));
    assert!(!tx.should_strip_source_text(texts[0]));
    assert_eq!(tx.xml_space_cache.borrow().len(), last + 1);
    assert_eq!(tx.xml_space_cache.borrow()[last], Some(false));
    assert_eq!(tx.xml_space_cache.borrow()[texts[0].position()], Some(true));
}

#[test]
fn interrupted_campaign_owner_contexts_share_only_variable_independent_frames() {
    let sheet = sheet(r#"<xsl:key name="k" match="i" use="@x"/><xsl:template match="/"/>"#);
    let source = document("<r/>");
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let literal = tx.compiled("1").unwrap();
    let variable = tx.compiled("$local").unwrap();
    let empty = Vars::new();
    let first = tx.eval_ctx(&literal, None, &empty).unwrap().0.unwrap();
    let second = tx.eval_ctx(&variable, None, &empty).unwrap().0.unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(tx.owner_ctx.borrow_mut().len(), 1);
    let mut locals = Vars::new();
    locals.insert(Arc::from("local"), Value::Num(7.0));
    let unused = tx.eval_ctx(&literal, None, &locals).unwrap().0.unwrap();
    assert!(Arc::ptr_eq(&first, &unused));
    let bound = tx.eval_ctx(&variable, None, &locals).unwrap().0.unwrap();
    assert!(!Arc::ptr_eq(&first, &bound));
    assert_eq!(
        variable
            .evaluate(source.root().as_node(), &bound, &tx)
            .unwrap(),
        Value::Num(7.0),
    );
}

#[test]
fn interrupted_campaign_legacy_bound_expression_cache_charges_header_map_and_key_exactly() {
    type Bound = BoundXPath<Transform<'static, 'static>>;
    let sheet =
        sheet(r#"<xsl:template match="/"><xsl:value-of select="position()"/></xsl:template>"#);
    let source = document("<r/>");
    let expression = "position()";
    let required = (size_of::<(String, Arc<Bound>)>() + size_of::<usize>()) * 16
        + size_of::<Bound>()
        + 2 * size_of::<usize>()
        + expression.len();
    for limit in [required - 1, required] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(limit);
        let result = tx.compiled(expression);
        if limit < required {
            assert_eq!(
                result
                    .err()
                    .expect("insufficient cache allowance")
                    .category(),
                crate::ErrorCategory::ResourceLimit
            );
            assert!(tx.xpath_cache.borrow().is_empty());
        } else {
            let first = result.unwrap();
            assert_eq!(tx.materialization.remaining(), 0);
            let second = tx.compiled(expression).unwrap();
            assert!(Arc::ptr_eq(&first, &second));
        }
    }
}

#[test]
fn interrupted_campaign_operand_slots_charge_shared_storage_once_and_reuse_each_binding() {
    type Bound = BoundXPath<Transform<'static, 'static>>;
    let sheet = sheet(
        r#"<xsl:template match="/"><xsl:value-of select="position()"/><xsl:value-of select="last()"/></xsl:template>"#,
    );
    let source = document("<r/>");
    let count = sheet.prepared.bindings.len();
    let position = sheet.prepared.expression_slots["position()"];
    let last = sheet.prepared.expression_slots["last()"];
    assert_ne!(position, last);
    let header = size_of::<Bound>() + 2 * size_of::<usize>();
    let required = count * size_of::<Option<Arc<Bound>>>() + header;
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.materialization = crate::xpath::MaterializationBudget::new(required);
    let first = tx.compiled_slot(position, "position()").unwrap();
    assert_eq!(tx.materialization.remaining(), 0);
    assert_eq!(tx.bound_slots.borrow().capacity(), count);
    tx.materialization = crate::xpath::MaterializationBudget::new(header);
    tx.compiled_slot(last, "last()").unwrap();
    assert_eq!(tx.materialization.remaining(), 0);
    let repeated = tx.compiled_slot(position, "position()").unwrap();
    assert!(Arc::ptr_eq(&first, &repeated));
}

#[test]
fn interrupted_campaign_expanded_key_names_reserve_only_the_complete_name() {
    let namespace = "urn:".to_string() + &"n".repeat(40);
    let local = "local".repeat(8);
    let sheet = sheet(&format!(
        "<xsl:template match='/'><box xmlns:p='{namespace}'/></xsl:template>",
    ));
    let source = document("<r/>");
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let owner = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("box"))
        .unwrap();
    let expanded = tx.key_name_expanded(&format!("p:{local}"), Some(owner));
    assert_eq!(expanded, format!("{{{namespace}}}{local}"));
    assert_eq!(expanded.capacity(), expanded.len());
}

#[test]
fn interrupted_campaign_cached_expression_and_rebinding_failures_remain_errors() {
    let expected = Error::well_formedness(Position::START).with_context("cached syntax failure");
    let source = document("<r/>");
    let host = Host;
    for prelinked in [true, false] {
        let mut sheet =
            sheet(r#"<xsl:template match="/"><xsl:value-of select="position()"/></xsl:template>"#);
        let slot = sheet.prepared.expression_slots["position()"];
        Arc::get_mut(&mut sheet.prepared).unwrap().bindings[slot] = Err(expected.clone());
        Arc::get_mut(&mut sheet.prepared).unwrap()
            .expressions
            .insert("position()".into(), Err(expected.clone()));
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        if !prelinked {
            tx.host_functions = Some(&host);
            assert_eq!(
                tx.compiled_slot(slot, "position()")
                    .err()
                    .expect("cached slot failure"),
                expected
            );
        }
        assert_eq!(
            tx.compiled("position()")
                .err()
                .expect("cached expression failure"),
            expected
        );
    }
    let mut sheet = sheet(r#"<xsl:template match="/"/>"#);
    Arc::get_mut(&mut sheet.prepared).unwrap().expressions.insert(
        "current(1)".into(),
        Ok(crate::xpath::PreparedXPath::compile("current(1)").unwrap()),
    );
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    assert_eq!(
        tx.compiled("current(1)")
            .err()
            .expect("invalid bound arity")
            .context(),
        Some("wrong number of arguments for host function 'current': got 1"),
    );
}

#[test]
fn interrupted_campaign_function_availability_requires_both_expanded_name_parts() {
    let sheet = registry_sheet();
    let source = document("<r/>");
    let host = Host;
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.host_functions = Some(&host);
    assert!(tx.function_available("f:evaluate"));
    assert!(!tx.function_available("a:evaluate"));
    assert!(!tx.function_available("f:absent"));
}

#[test]
fn interrupted_campaign_shared_fixed_callbacks_propagate_exslt_and_workspace_errors() {
    let sheet = registry_sheet();
    let source = document("<r>17</r>");
    for name in ["m:highest", "z:node-set"] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        let root = source.document_element_handle().unwrap().as_node();
        let slot = sheet
            .prepared
            .fixed_functions
            .as_ref()
            .unwrap()
            .declarations
            .iter()
            .position(|declaration| declaration.name == name)
            .unwrap();
        let context = NodeRef::new(tx.source().as_navigator(), root);
        assert_eq!(
            tx.function_registry
                .call_slot(slot, &tx, &[Value::Nodes(vec![root])], context)
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
    }
}

#[test]
fn interrupted_campaign_id_callback_splits_tabs_and_carriage_returns() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r><a xml:id='one'/><b xml:id='two'/></r>");
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = source.document_element().unwrap().as_node();
    let expected = Value::Nodes(root.children().map(NodeRef::handle).collect());
    let context = NodeRef::new(tx.source().as_navigator(), root.handle());
    for text in ["one\ttwo", "one\rtwo"] {
        assert_eq!(
            tx.call_builtin("id", &[Value::Str(text.into())], context)
                .unwrap(),
            expected
        );
    }
}

#[test]
fn interrupted_campaign_exslt_second_pass_and_concatenation_return_allocation_errors() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r>17</r>");
    let root = source.document_element_handle().unwrap().as_node();
    let one_read = size_of::<NodeHandle>() + 2;
    for (namespace, name) in [
        ("http://exslt.org/math", "highest"),
        ("http://exslt.org/strings", "concat"),
    ] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(one_read);
        let context = NodeRef::new(tx.source().as_navigator(), root);
        assert_eq!(
            tx.exslt_call(namespace, name, &[Value::Nodes(vec![root])], context)
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
    }
}

#[test]
fn interrupted_campaign_literal_direct_attributes_keep_namespaces_and_complete_local_names() {
    let mut sheet = sheet(
        r#"<xsl:template match="/"><xsl:for-each select="r"><out xmlns:p="urn:p" p:extra="{@id}" extra="{@id}"/></xsl:for-each></xsl:template>"#,
    );
    Arc::get_mut(&mut sheet.output).unwrap().method = OutputMethod::Xml;
    Arc::get_mut(&mut sheet.output).unwrap().omit_xml_declaration = true;
    assert_eq!(
        sheet
            .collect_transform(&document("<r id='7'/>"))
            .unwrap()
            .output,
        r#"<out xmlns:p="urn:p" p:extra="7" extra="7"></out>"#,
    );
}

#[test]
fn interrupted_campaign_prefixed_literals_copy_an_inherited_default_namespace() {
    let mut sheet = sheet(
        r#"<xsl:template match="/"><p:out xmlns:p="urn:p" xmlns="urn:inherited"/></xsl:template>"#,
    );
    Arc::get_mut(&mut sheet.output).unwrap().method = OutputMethod::Xml;
    Arc::get_mut(&mut sheet.output).unwrap().omit_xml_declaration = true;
    assert!(
        sheet
            .collect_transform(&document("<r/>"))
            .unwrap()
            .output
            .contains(r#"xmlns="urn:inherited""#)
    );
}

#[test]
fn interrupted_campaign_copy_plans_distinguish_undeclarations_and_already_active_bindings() {
    for (xml, undeclare) in [("<r/>", true), ("<p:r xmlns:p='urn:p'/>", false)] {
        let source = document(xml);
        let bindings =
            Transform::copied_namespace_bindings(source.document_element().unwrap().as_node());
        assert_eq!(
            bindings
                .iter()
                .any(|(prefix, uri)| prefix.is_none() && uri.is_empty()),
            undeclare
        );
    }
    let source = document("<p:r xmlns:p='urn:p' xmlns:q='urn:q'/>");
    let mut active = OutputNamespaces::default();
    active.push(vec![(Some("p".into()), "urn:p".into())]);
    let budget = crate::xpath::MaterializationBudget::new(usize::MAX);
    let CopyStep::Element { bindings, .. } = copy_step(
        source.document_element().unwrap().as_node(),
        &active,
        false,
        &budget,
    )
    .unwrap() else {
        panic!("element copy plan")
    };
    assert!(
        !bindings
            .iter()
            .any(|(prefix, _)| prefix.as_deref() == Some("p"))
    );
    assert!(
        bindings
            .iter()
            .any(|(prefix, uri)| prefix.as_deref() == Some("q") && uri == "urn:q")
    );
}

#[test]
fn interrupted_campaign_generated_attribute_prefixes_avoid_element_names_and_keep_valid_requests() {
    let mut sheet = sheet(r#"<xsl:template match="/"/>"#);
    Arc::get_mut(&mut sheet.output).unwrap().method = OutputMethod::Xml;
    Arc::get_mut(&mut sheet.output).unwrap().omit_xml_declaration = true;
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.out.start_element("ns0:result");
    tx.out_ns.push(Vec::new());
    assert_eq!(tx.generated_prefix().as_str(), "ns1");
    tx.declare_ns_borrowed(Some("xyzzy"), "urn:xyzzy");
    assert_eq!(tx.out_ns.uri(Some("xyzzy")), Some("urn:xyzzy"));
    for existing in [false, true] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.out.start_element("out");
        tx.out_ns.push(Vec::new());
        if existing {
            tx.declare_ns_borrowed(Some("p"), "urn:attribute");
            tx.declare_ns_borrowed(Some("q"), "urn:attribute");
        }
        tx.write_namespaced_attribute("p:extra", "7", "urn:attribute", "{urn:attribute}extra");
        tx.out.end_element("out");
        assert!(tx.out.finish().contains(r#" p:extra="7""#));
    }
}

#[test]
fn interrupted_campaign_copy_and_direct_text_keep_normal_xml_escaping() {
    let mut sheet = sheet(r#"<xsl:template match="/"/>"#);
    Arc::get_mut(&mut sheet.output).unwrap().method = OutputMethod::Xml;
    Arc::get_mut(&mut sheet.output).unwrap().omit_xml_declaration = true;
    let source = document("<r>&lt;&amp;</r>");
    let node = source
        .document_element()
        .unwrap()
        .as_node()
        .first_child()
        .unwrap()
        .handle();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.out.start_element("out");
    ContentFrames::new(Vars::new())
        .copy_one(&mut tx, node, None)
        .unwrap();
    tx.emit_text("<&", false);
    tx.out.end_element("out");
    assert_eq!(tx.out.finish(), "<out>&lt;&amp;&lt;&amp;</out>");
}

#[test]
fn interrupted_campaign_failed_literal_opening_and_content_restore_scopes_and_caller_variables() {
    let sheet = sheet(
        r#"<xsl:template match="/"><out xmlns:p="urn:p" p:extra="{$missing}"/></xsl:template>"#,
    );
    let source = document("<r/>");
    let literal = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("out"))
        .unwrap()
        .handle();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = source.root_handle().as_node();
    let error = ready!(
        tx,
        tx.open_literal_result(literal, root, None, None, &mut Vars::new())
    )
    .unwrap_err();
    assert_eq!(error.context(), Some("unbound variable '$missing'"));
    assert!(tx.out_ns.pop().is_none());
    let mut vars = Vars::new();
    vars.insert(Arc::from("outer"), Value::Num(9.0));
    let body = sheet.templates[0].body;
    let error = ready!(tx, tx.instantiate(body, root, None, None, &mut vars)).unwrap_err();
    assert_eq!(error.context(), Some("unbound variable '$missing'"));
    assert_eq!(vars.get("outer"), Some(&Value::Num(9.0)));
    assert_eq!(tx.depth, 0);
    assert_eq!(tx.scope_start.get(), 0);
}

#[test]
fn interrupted_campaign_text_body_fast_paths_charge_borrowed_boundaries_but_not_owned_values_twice()
{
    for (select, length) in [("name", 1), ("name", 512), ("name", 513), ("@name", 513)] {
        let sheet = sheet(&format!(
            "<xsl:template match='/'><xsl:value-of select='{select}'/></xsl:template>",
        ));
        let expected = "x".repeat(length);
        let source = document(&format!(
            "<r name='{expected}'><wrong>bad</wrong><name>{expected}</name></r>",
        ));
        let allowance = if select == "@name" {
            length
        } else {
            size_of::<NodeHandle>() + if length > 512 { length } else { 0 }
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
        let result = ready!(
            tx,
            tx.text_body_parts(
                sheet.templates[0].body,
                source.document_element().unwrap().handle().as_node(),
                &Vars::new(),
            )
        )
        .unwrap();
        assert_eq!(result, expected, "{select}, {length}");
        assert_eq!(tx.materialization.remaining(), 0, "{select}, {length}");
    }
}

#[test]
fn interrupted_campaign_global_dependencies_keep_only_lexically_free_xpath_and_avt_references() {
    let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:f="urn:f">
          <xsl:variable name="v">
            <xsl:if test="$test" f:select="$foreign_only" ignored="$metadata">
              <xsl:variable name="local" select="$initializer"/>
              <xsl:value-of select="$local"/>
            </xsl:if>
            <xsl:element name="shadowed"/>
            <out xsl:select="$literal_hidden" value="{$avt}"/>
            <xsl:value-of select="$local"/>
            <xsl:value-of select="$shadowed"/>
          </xsl:variable>
          <xsl:template match="/"/>
        </xsl:stylesheet>"#,
    ).unwrap();
    let declaration = NodeRef::new(sheet.doc.as_ref(), sheet.global_index["v"]);
    assert_eq!(
        Transform::global_dependencies(&sheet, declaration),
        ["avt", "initializer", "local", "shadowed", "test"],
    );
}

#[test]
fn interrupted_campaign_key_lookup_propagates_each_independent_work_charge() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r>x</r>");
    let root = source.document_element_handle().unwrap().as_node();
    let handle_bytes = size_of::<NodeHandle>() as u64;
    for (value, work) in [
        (Value::Str("x".into()), 0),
        (Value::Str("x".into()), 1),
        (Value::Num(1.0), 1),
        (Value::Nodes(vec![root]), 0),
        (Value::Nodes(vec![root]), 1),
        (Value::Nodes(vec![root]), 1 + handle_bytes),
    ] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(usize::MAX)
            .with_operation_work_budget(Arc::new(U64Cell::new(work)), "key work probe");
        let error = tx.lookup_key_value(root, "absent", &value).unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(error.context(), Some("key work probe"));
    }
    for (value, work) in [
        (Value::Str("x".into()), 2),
        (Value::Num(1.0), 329),
        (Value::Nodes(vec![root]), 2 + handle_bytes),
    ] {
        let remaining = Arc::new(U64Cell::new(work));
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(usize::MAX)
            .with_operation_work_budget(Arc::clone(&remaining), "key work probe");
        assert_eq!(tx.lookup_key_value(root, "absent", &value).unwrap(), [],);
        assert_eq!(remaining.get(), 0);
    }
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.materialization = crate::xpath::MaterializationBudget::new(usize::MAX)
        .with_operation_work_budget(Arc::new(U64Cell::new(0)), "key work probe");
    assert_eq!(
        tx.resolved_key_name("key", None).unwrap_err().context(),
        Some("key work probe")
    );
}

#[test]
fn interrupted_campaign_key_name_caches_reserve_maps_and_raw_names_before_insertion() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    let owner_map =
        (size_of::<(Option<NodeHandle>, BTreeMap<String, Arc<str>>)>() + size_of::<usize>()) * 16;
    let name_map = (size_of::<(String, Arc<str>)>() + size_of::<usize>()) * 16;
    let raw = "key";
    let name: Arc<str> = Arc::from(raw);
    for limit in [
        0,
        owner_map,
        owner_map + name_map,
        owner_map + name_map + raw.len(),
    ] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(limit);
        let result = tx.remember_key_name(raw, None, &name);
        if limit == owner_map + name_map + raw.len() {
            result.unwrap();
            assert_eq!(tx.materialization.remaining(), 0);
            assert!(Arc::ptr_eq(
                &tx.resolved_key_names.borrow()[&None][raw],
                &name
            ));
            tx.remember_key_name(raw, None, &name).unwrap();
        } else {
            assert_eq!(
                result.unwrap_err().category(),
                crate::ErrorCategory::ResourceLimit
            );
            assert!(tx.resolved_key_names.borrow().is_empty());
        }
    }
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.remember_key_name(raw, None, &name).unwrap();
    tx.materialization = crate::xpath::MaterializationBudget::new(name_map + "new".len());
    tx.remember_key_name("new", None, &Arc::from("new"))
        .unwrap();
    assert_eq!(tx.materialization.remaining(), 0);
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.materialization = crate::xpath::MaterializationBudget::new(0);
    let root = tx.source().root_handle();
    assert_eq!(
        ready!(tx, tx.ensure_key_index("absent", root))
            .unwrap_err()
            .category(),
        crate::ErrorCategory::ResourceLimit
    );
    assert_eq!(
        tx.workspace_call("node-set", &[Value::Nodes(vec![root])])
            .unwrap_err()
            .category(),
        crate::ErrorCategory::ResourceLimit
    );
    for name in ["", "other", "xyzzy", "node-sett"] {
        assert!(
            tx.workspace_call(name, &[Value::Nodes(vec![root])])
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn interrupted_campaign_key_host_propagates_depth_coercion_resolution_and_cache_errors() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    let registry = Transform::declared_function_registry(&sheet, None).unwrap();
    let slot = registry
        .shared_declarations()
        .iter()
        .position(|d| d.name == "key")
        .unwrap();
    for stage in 0..4 {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let root = tx.source().root_handle();
        let name = if stage == 1 {
            Value::Bool(true)
        } else {
            Value::Str("key".into())
        };
        tx.materialization = match stage {
            0 => crate::xpath::MaterializationBudget::new(0).with_evaluation_depth_limit(0),
            1 => crate::xpath::MaterializationBudget::new(0),
            2 => crate::xpath::MaterializationBudget::new(usize::MAX)
                .with_operation_work_budget(Arc::new(U64Cell::new(0)), "key work probe"),
            _ => {
                tx.key_indexes
                    .borrow_mut()
                    .insert(root, BTreeMap::from([("key".into(), BTreeMap::new())]));
                crate::xpath::MaterializationBudget::new("key".len() + 2 * size_of::<usize>())
            }
        };
        let error = ready!(
            tx,
            XPathHost::call(&mut tx, slot, vec![name, Value::Str("x".into())], root,)
        )
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some(match stage {
                0 => "maximum XPath evaluation depth exceeded",
                2 => "key work probe",
                _ => "XPath materialization budget exceeded",
            }),
            "stage {stage}",
        );
    }
}

#[test]
fn interrupted_campaign_copy_frames_propagate_normal_and_raw_output_failures() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document(&format!(
        "<r xmlns:i='{INTERNAL_NS}'><t>{}</t><i:{DOE_MARKER}>raw</i:{DOE_MARKER}></r>",
        "x".repeat(600),
    ));
    let root = source.document_element().unwrap().as_node();
    let children: Vec<_> = root
        .child_elements()
        .map(crate::dom::ElementRef::as_node)
        .collect();
    let normal_text = children[0].first_child().unwrap().handle();
    for (index, node) in [normal_text, children[1].handle()].into_iter().enumerate() {
        let reject = |_| Err(Error::resource_limit(Position::START).with_context("output probe"));
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        if index == 1 {
            tx.rtf_doe_nodes.insert(node);
        }
        tx.out = ResultWriter::with_work_limit(sheet.output.as_ref().clone(), Some(&reject), None);
        let mut frames = ContentFrames::new(Vars::new());
        let error = frames.copy_one(&mut tx, node, None).unwrap_err();
        assert_eq!(error.context(), Some("output probe"));
    }
}

#[test]
fn interrupted_campaign_exslt_padding_charges_utf8_cycles_and_partial_cycles_exactly() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    let root = source.root_handle().as_node();
    for limit in [10, 11] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(limit);
        let result = tx.exslt_call(
            "http://exslt.org/strings",
            "padding",
            &[Value::Num(5.0), Value::Str("éab".into())],
            crate::dom::NodeRef::new(tx.source().as_navigator(), root),
        );
        if limit == 11 {
            assert_eq!(result.unwrap(), Some(Value::Str("éabéa".into())));
            assert_eq!(tx.materialization.remaining(), 0);
        } else {
            assert_eq!(
                result.unwrap_err().category(),
                crate::ErrorCategory::ResourceLimit
            );
        }
    }
}

#[test]
fn interrupted_campaign_transform_propagates_each_injected_work_failure() {
    let mut sheet = sheet(
        r#"<xsl:variable name="g"><xsl:apply-templates select="r" mode="global"/></xsl:variable>
        <xsl:key name="by" match="i" use="@k"/>
        <xsl:template match="r" mode="global">G</xsl:template>
        <xsl:attribute-set name="a"><xsl:attribute name="x"><xsl:value-of select="$g"/></xsl:attribute></xsl:attribute-set>
        <xsl:template name="label"><xsl:param name="v"/><xsl:value-of select="$v"/></xsl:template>
        <xsl:template match="/">
          <out xsl:use-attribute-sets="a">
            <xsl:copy use-attribute-sets="a"/>
            <xsl:comment>note</xsl:comment>
            <xsl:processing-instruction name="p">data</xsl:processing-instruction>
            <xsl:for-each select="r/processing-instruction()"><xsl:copy/></xsl:for-each>
            <xsl:copy-of select="r/text()"/>
            <xsl:copy-of select="r/comment() | r/processing-instruction()"/>
            <xsl:copy-of select="r/long/text()"/>
            <xsl:apply-templates select="r/@a | r/long/text()"/>
            <xsl:variable name="captured"><xsl:apply-templates select="r/@a"/></xsl:variable>
            <xsl:future version="2.0"><xsl:fallback>F</xsl:fallback></xsl:future>
            <xsl:call-template name="label"><xsl:with-param name="v" select="$g"/></xsl:call-template>
            <xsl:apply-templates select="r/i"><xsl:sort select="@k" data-type="number"/></xsl:apply-templates>
          </out>
        </xsl:template>
        <xsl:template match="i">
          <xsl:value-of select="key('by', @k)/@v"/>
          <xsl:variable name="v"><xsl:value-of select="@v"/></xsl:variable>
          <xsl:value-of select="$v"/><xsl:number/>
        </xsl:template>"#,
    );
    Arc::get_mut(&mut sheet.output).unwrap().method = OutputMethod::Xml;
    Arc::get_mut(&mut sheet.output).unwrap().omit_xml_declaration = true;
    let source = document(&format!(
        "<r a='&amp;'>T<!--copied--><?p data?><i k='2' v='B'/><i k='1' v='A'/><long>{}</long></r>",
        "&amp;".repeat(600)
    ));
    let calls = U64Cell::new(0);
    let work = U64Cell::new(0);
    let count = |units| {
        calls.set(calls.get() + 1);
        work.set(work.get() + units);
        Ok(())
    };
    let output = sheet
        .collect_transform_with_options(
            &source,
            &TransformationOptions::new().with_work_meter(&count),
        )
        .unwrap()
        .output;
    assert!(output.contains("x=\"G\""), "{output}");
    assert!(
        output.contains("<!--note--><?p data?><?p data?>"),
        "{output}"
    );
    assert!(
        output.ends_with(&format!(
            "T<!--copied--><?p data?>{}FGAA2BB1</out>",
            "&amp;".repeat(1201)
        )),
        "{output}"
    );
    assert_eq!(work.get(), 8966);
    let total = calls.get();
    assert!(total > 0);
    for stop in 1..=total {
        calls.set(0);
        let fail = |_| {
            calls.set(calls.get() + 1);
            if calls.get() == stop {
                Err(Error::resource_limit(Position::START).with_context("injected work failure"))
            } else {
                Ok(())
            }
        };
        let error = sheet
            .collect_transform_with_options(
                &source,
                &TransformationOptions::new().with_work_meter(&fail),
            )
            .unwrap_err();
        assert_eq!(
            error.category(),
            crate::ErrorCategory::ResourceLimit,
            "{stop}/{total}"
        );
        assert_eq!(
            error.context(),
            Some("injected work failure"),
            "{stop}/{total}"
        );
    }
}

#[test]
fn stopped_campaign_preparation_preserves_focus_depth_slots_group_work_and_context_errors() {
    let focus =
        sheet(r#"<xsl:template match="/"><xsl:value-of select="position()"/></xsl:template>"#);
    assert_eq!(
        focus.collect_transform(&document("<r/>")).unwrap().output,
        "1"
    );
    let mut tx =
        stopped_campaign_prepare(&focus, &TransformationOptions::new().without_work_limit())
            .unwrap();
    let body = focus
        .templates
        .iter()
        .find(|t| t.pattern.as_ref() == "/")
        .unwrap()
        .body;
    let root = tx.workspace.root_handle();
    let mut frames = ContentFrames::new(Vars::new());
    for _ in 0..MAX_INSTANTIATION_DEPTH {
        frames.push(&mut tx, body, root, None, None, None).unwrap();
    }
    assert_eq!(
        frames
            .push(&mut tx, body, root, None, None, None)
            .unwrap_err()
            .category(),
        crate::ErrorCategory::ResourceLimit
    );
    frames.unwind(&mut tx);
    let mut patterns = String::new();
    for i in 0..8 {
        write!(patterns, "<xsl:template match=\"i[@k='{}']\"/>", i % 2).unwrap();
    }
    let grouped = sheet(&patterns);
    let charges = U64Cell::new(0);
    let meter = |units| {
        charges.set(charges.get() + units);
        Ok(())
    };
    let _tx = stopped_campaign_prepare(
        &grouped,
        &TransformationOptions::new().with_work_meter(&meter),
    )
    .unwrap();
    assert_eq!(charges.get(), 16);
    let rtf = sheet(
        r#"<xsl:variable name="v"><out/></xsl:variable><xsl:template match="/"><copy-of/></xsl:template>"#,
    );
    let tx =
        stopped_campaign_prepare(&rtf, &TransformationOptions::new().without_work_limit()).unwrap();
    assert!(matches!(tx.globals.get("v"), Some(Value::Rtf(_, None))));
    let keyed = sheet(r#"<xsl:key name="k" match="i" use="@k"/><xsl:template match="/"/>"#);
    let mut tx =
        stopped_campaign_prepare(&keyed, &TransformationOptions::new().without_work_limit())
            .unwrap();
    let root = tx.workspace.root_handle();
    ready!(tx, tx.ensure_key_index("k", root)).unwrap();
    assert!(!tx.xpath_cache.borrow().contains_key("@k"));
    assert_eq!(tx.key_indexes.borrow()[&root]["k"]["0"].len(), 1);
    let parameters = sheet(r#"<xsl:param name="p"/><xsl:template match="/"/>"#);
    let options = TransformationOptions::new().with_param(
        "p",
        "x".repeat((crate::xslt::transformation_options::DEFAULT_WORK_LIMIT / 2) as usize),
    );
    assert_eq!(
        stopped_campaign_prepare(&parameters, &options)
            .err()
            .unwrap()
            .context(),
        Some("XSLT default work limit exceeded")
    );
}

#[test]
fn stopped_campaign_host_effects_and_key_indexes_have_exact_admission_boundaries() {
    let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:key name="k" match="absent" use="."/><xsl:template match="/" xmlns:d="http://exslt.org/dynamic"/></xsl:stylesheet>"#
    ))
    .unwrap();
    let source = document("<r/>");
    let charges = LockCell::new(Vec::new());
    let meter = |units| {
        charges.borrow_mut().push(units);
        Ok(())
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    let root = tx.workspace.root_handle();
    let declarations = Transform::declared_function_registry(&sheet, None)
        .unwrap()
        .shared_declarations();
    let current = declarations
        .iter()
        .position(|d| d.name == "current")
        .unwrap();
    ready!(tx, XPathHost::call(&mut tx, current, Vec::new(), root)).unwrap();
    assert!(charges.borrow_mut().is_empty());
    for name in ["key", "d:evaluate"] {
        let slot = declarations.iter().position(|d| d.name == name).unwrap();
        charges.borrow_mut().clear();
        let args = if name == "key" {
            vec![Value::Str("k".into()), Value::Str("x".into())]
        } else {
            vec![Value::Str("''".into())]
        };
        ready!(tx, XPathHost::call(&mut tx, slot, args, root)).unwrap();
        assert_eq!(charges.borrow_mut()[0], 1, "{name}");
        if name == "key" {
            assert_eq!(&charges.borrow_mut()[..2], [1, 1]);
            assert!(tx.has_key_index("k", root));
        }
    }
    let deny = |_| Err(Error::resource_limit(Position::START).with_context("key admission denied"));
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&deny);
    let root = tx.workspace.root_handle();
    assert_eq!(
        ready!(tx, tx.ensure_key_index("k", root))
            .unwrap_err()
            .context(),
        Some("key admission denied")
    );
    let key_slot = declarations.iter().position(|d| d.name == "key").unwrap();
    assert_eq!(
        ready!(
            tx,
            XPathHost::call(
                &mut tx,
                key_slot,
                vec![Value::Str("k".into()), Value::Str("x".into())],
                root
            )
        )
        .unwrap_err()
        .context(),
        Some("key admission denied")
    );
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.materialization =
        crate::xpath::MaterializationBudget::default().with_evaluation_depth_limit(0);
    let root = tx.workspace.root_handle();
    assert_eq!(
        ready!(tx, tx.ensure_key_index("k", root))
            .unwrap_err()
            .category(),
        crate::ErrorCategory::ResourceLimit
    );
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    charges.borrow_mut().clear();
    let root = tx.workspace.root_handle();
    ready!(tx, tx.ensure_key_index("missing", root)).unwrap();
    assert_eq!(*charges.borrow_mut(), [1]);
}

#[test]
fn stopped_campaign_extension_directives_distinguish_defaults_bound_and_foreign_attributes() {
    for (attributes, body, expected) in [
        (
            r#"xmlns:p="urn:p" extension-element-prefixes="p""#,
            "<p:e/>",
            true,
        ),
        (
            r#"xmlns:p="urn:p" extension-element-prefixes="missing p""#,
            "<p:e/>",
            false,
        ),
        (
            r##"xmlns="urn:p" extension-element-prefixes="#default""##,
            "<e/>",
            true,
        ),
        (
            r#"xmlns:p="urn:p" xmlns:f="urn:f" f:extension-element-prefixes="p""#,
            "<p:e/>",
            false,
        ),
        (
            r##"xmlns="" extension-element-prefixes="#default""##,
            r#"<e xmlns=""/>"#,
            true,
        ),
    ] {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="2.0" xmlns:xsl="{XSL_NS}" {attributes}><xsl:template match="/">{body}</xsl:template></xsl:stylesheet>"#
        )).unwrap();
        let element = sheet
            .doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("e"))
            .unwrap();
        assert_eq!(
            sheet.is_extension_element(element),
            expected,
            "{attributes}"
        );
    }
    let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:element name="xml:ok"/><xsl:element name="xml:also" namespace="{XML_NS}"/></xsl:template></xsl:stylesheet>"#
    )).unwrap();
    let source = document("<r/>");
    assert_eq!(
        sheet.collect_transform(&source).unwrap().output,
        "<xml:ok></xml:ok><xml:also></xml:also>"
    );
    let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:template match="/"><outer xmlns="urn:outer"><inner xmlns=""/></outer></xsl:template></xsl:stylesheet>"#
    )).unwrap();
    let inner = sheet
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("inner"))
        .unwrap();
    assert!(
        sheet
            .inherited_ns_bindings(inner)
            .contains(&(None, CompactString::default()))
    );
}

#[test]
fn stopped_campaign_imported_namespace_directives_stop_at_source_roots() {
    let imported = format!(
        r#"{HEADER}<xsl:template name="imported"><p:e xmlns:p="urn:p"/></xsl:template></xsl:stylesheet>"#
    );
    let main = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL_NS}" xmlns:p="urn:p" xmlns:m="urn:main" extension-element-prefixes="p" exclude-result-prefixes="p"><xsl:import href="import.xsl"/><xsl:template match="/"/></xsl:stylesheet>"#
    );
    let sheet =
        crate::xslt::test_support::compile_with_loader(main, &StylesheetOptions::new(), &|_| {
            Some(document(&imported))
        })
        .unwrap();
    let element = sheet
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("e"))
        .unwrap();
    assert!(!sheet.is_extension_element(element));
    assert!(sheet.excluded_result_prefixes(element).is_empty());
    let bindings = sheet.inherited_ns_bindings(element);
    assert!(bindings.contains(&(Some("p".into()), "urn:p".into())));
    assert!(
        !bindings
            .iter()
            .any(|(prefix, _)| prefix.as_deref() == Some("m"))
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "Shared source and cached documents exercise related URI selection, diagnostics, and syntax branches"
)]
fn stopped_campaign_document_selection_diagnostics_and_bare_rtf_syntax_are_exact() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document(
        "<r><a xml:base='https://a.test/'/><b xml:base='https://b.test/'/><empty/><uri>loaded.xml</uri></r>",
    );
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let loaded = tx.workspace.append_document(&document("<loaded/>")).unwrap();
    let other = tx.workspace.append_document(&document("<other/>")).unwrap();
    for (uri, root) in [
        ("https://a.test/chosen.xml", loaded),
        ("https://b.test/chosen.xml", other),
        ("loaded.xml", loaded),
        ("\0xslt-module:0", other),
    ] {
        tx.workspace_docs.insert((false, uri.into()), root);
    }
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .map(|e| e.as_node().handle())
        .collect();
    assert_eq!(
        ready!(
            tx,
            tx.document_value(&[
                Value::Str("chosen.xml".into()),
                Value::Nodes(vec![nodes[1], nodes[0]])
            ])
        )
        .unwrap(),
        Value::Nodes(vec![loaded])
    );
    let primary = tx.workspace.root_handle();
    assert_eq!(
        ready!(
            tx,
            tx.document_value(&[Value::Nodes(vec![nodes[2], nodes[3]])])
        )
        .unwrap(),
        Value::Nodes(vec![primary, loaded])
    );
    assert_eq!(
        ready!(
            tx,
            tx.document_value(&[Value::Str("\0xslt-module:0".into())])
        )
        .unwrap(),
        Value::Nodes(vec![other])
    );
    assert_eq!(
        ready!(
            tx,
            tx.document_value(&[Value::Str("x".into()), Value::Num(1.0)])
        )
        .unwrap_err()
        .context(),
        Some("document() second argument must be a node-set")
    );
    assert_eq!(
        tx.format_number(1.0, "0", Some("missing"))
            .unwrap_err()
            .context(),
        Some("format-number() references an undeclared decimal-format")
    );
    let mut vars = Vars::new();
    vars.insert("a+b".into(), Value::Rtf("text".into(), Some(loaded)));
    assert_eq!(tx.rtf_nodes_of_bare_variable("$a+b", &vars), None);
    let mut odd_source = document("<r/>");
    let odd_element = odd_source.document_element_handle().unwrap();
    odd_source
        .edit_element(odd_element)
        .unwrap()
        .set_attribute_ns(Some(XML_NS), Some("xml"), "base", "\0xslt-module:0")
        .unwrap();
    let mut odd = new_tx(&sheet, &odd_source, &BTreeMap::new());
    let external = odd
        .workspace
        .append_document(&document("<external/>"))
        .unwrap();
    odd.workspace_docs
        .insert((false, "\0xslt-module:0".into()), external);
    assert_eq!(
        ready!(
            odd,
            odd.document_value(&[
                Value::Str(String::new()),
                Value::Nodes(vec![odd_element.as_node()])
            ])
        )
        .unwrap(),
        Value::Nodes(vec![external])
    );
    let deny_index = |units| {
        if units == 1 {
            Err(Error::resource_limit(Position::START).with_context("secondary indexing denied"))
        } else {
            Ok(())
        }
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&deny_index);
    assert_eq!(
        ready!(tx, tx.fold_uri("")).unwrap_err().context(),
        Some("secondary indexing denied")
    );
}

#[test]
fn stopped_campaign_value_of_borrowed_threshold_has_exact_copy_admission() {
    let sheet = sheet(r#"<xsl:template match="/"><xsl:value-of select="."/></xsl:template>"#);
    let body = sheet
        .templates
        .iter()
        .find(|t| t.pattern.as_ref() == "/")
        .unwrap()
        .body;
    for len in [1, 2, 511, 512, 513] {
        let source = document(&format!("<r v='{}'/>", "x".repeat(len)));
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let root = source
            .document_element()
            .unwrap()
            .as_node()
            .attribute_nodes()
            .next()
            .unwrap()
            .handle();
        let mut frames = ContentFrames::new(Vars::new());
        frames.push(&mut tx, body, root, None, None, None).unwrap();
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        let result = ready!(tx, frames.step(&mut tx));
        if len <= 512 {
            result.unwrap();
            assert_eq!(tx.out.finish_checked().unwrap(), "x".repeat(len));
        } else {
            assert_eq!(
                result.unwrap_err().category(),
                crate::ErrorCategory::ResourceLimit
            );
        }
    }
}

#[test]
fn stopped_campaign_content_frames_preserve_exact_error_operands_and_capture_escaping() {
    let source = document("<r v='&lt;&amp;'/>");
    let deny = |_| Err(Error::resource_limit(Position::START).with_context("writer denied"));
    for body in [
        "literal",
        &"x".repeat(513),
        "<!--ignored-->",
        r#"<xsl:value-of select="1"/>"#,
        r#"<xsl:value-of select="r/@v"/>"#,
        "<xsl:text>x</xsl:text>",
        &format!("<xsl:text>{}</xsl:text>", "x".repeat(513)),
        "<xsl:comment>abc</xsl:comment>",
        r#"<xsl:processing-instruction name="p">abc</xsl:processing-instruction>"#,
    ] {
        let sheet = sheet(&format!("<xsl:template match='/'>{body}</xsl:template>"));
        let template = sheet
            .templates
            .iter()
            .find(|t| t.pattern.as_ref() == "/")
            .unwrap()
            .body;
        for capture in [false, true] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.out = ResultWriter::with_meter(
                OutputSettings {
                    method_specified: true,
                    ..OutputSettings::default()
                },
                Some(&deny),
            );
            if capture {
                tx.out.capture_nodes();
            }
            if body.starts_with("<!--") {
                tx.out.text("poison");
            }
            let root = tx.workspace.root_handle();
            let mut frames = ContentFrames::new(Vars::new());
            frames
                .push(&mut tx, template, root, None, None, None)
                .unwrap();
            assert_eq!(
                ready!(tx, frames.step(&mut tx)).unwrap_err().context(),
                Some("writer denied"),
                "{body}/{capture}"
            );
        }
    }
    for body in [
        r#"<xsl:comment><xsl:value-of version="2.0" select="r["/></xsl:comment>"#,
        r#"<xsl:processing-instruction version="2.0" name="{r[}"/>"#,
        r#"<xsl:processing-instruction name="p"><xsl:value-of version="2.0" select="r["/></xsl:processing-instruction>"#,
        r#"<xsl:choose><xsl:when version="2.0" test="r[">x</xsl:when></xsl:choose>"#,
        r#"<xsl:element version="2.0" name="{r[}"/>"#,
        r#"<xsl:element version="2.0" name="out" namespace="{r[}"/>"#,
    ] {
        let sheet = crate::xslt::test_support::compile(format!(
            "<xsl:stylesheet version='2.0' xmlns:xsl='{XSL_NS}'><xsl:output method='text'/><xsl:template match='/'>{body}</xsl:template></xsl:stylesheet>"
        )).unwrap();
        assert_eq!(
            sheet.collect_transform(&source).unwrap_err().category(),
            crate::ErrorCategory::InvalidInput,
            "{body}"
        );
    }
    let xml = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:text>{}</xsl:text></out></xsl:template></xsl:stylesheet>"#,
        "&lt;&amp;".repeat(257)
    )).unwrap();
    assert_eq!(
        xml.collect_transform(&source).unwrap().output,
        format!("<out xmlns:p=\"urn:p\">{}</out>", "&lt;&amp;".repeat(257))
    );
    let literal = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out>{}</out></xsl:template></xsl:stylesheet>"#,
        "&lt;&amp;".repeat(257)
    )).unwrap();
    assert_eq!(
        literal.collect_transform(&source).unwrap().output,
        format!("<out xmlns:p=\"urn:p\">{}</out>", "&lt;&amp;".repeat(257))
    );
    let nested = sheet(
        r#"<xsl:template match="/"><xsl:comment><xsl:comment>ignored</xsl:comment><xsl:text>kept</xsl:text></xsl:comment></xsl:template>"#,
    );
    let mut tx = new_tx(&nested, &source, &BTreeMap::new());
    let root = tx.workspace.root_handle();
    let comment = nested
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("comment"))
        .unwrap()
        .handle();
    assert_eq!(
        ready!(tx, tx.body_to_string(comment, root, &Vars::new())).unwrap(),
        "kept"
    );
}

#[test]
fn stopped_campaign_generic_numbering_propagates_pattern_and_admission_failures() {
    let sheet = sheet(r#"<xsl:template match="/"><xsl:number/></xsl:template>"#);
    let source = document("<r><i/><i/><i/></r>");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("number"))
        .unwrap()
        .handle();
    let target = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .last()
        .unwrap()
        .as_node()
        .handle();
    for siblings in [false, true] {
        for (count, from) in [(Some("i["), None), (Some("i[true()]"), Some("r["))] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            let error = if siblings {
                ready!(tx, tx.sibling_position(instruction, target, count, from)).unwrap_err()
            } else {
                ready!(tx, tx.any_number(instruction, target, count, from)).unwrap_err()
            };
            assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
        }
        let deny =
            |_| Err(Error::resource_limit(Position::START).with_context("number walk denied"));
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.work_meter = Some(&deny);
        let error = if siblings {
            ready!(
                tx,
                tx.sibling_position(instruction, target, Some("i[true()]"), None)
            )
            .unwrap_err()
        } else {
            ready!(
                tx,
                tx.any_number(instruction, target, Some("i[true()]"), None)
            )
            .unwrap_err()
        };
        assert_eq!(error.context(), Some("number walk denied"));
    }
}

#[test]
fn stopped_campaign_global_binding_focus_memoization_and_dependency_scopes_remain_exact() {
    let sheet = sheet(
        r#"
        <xsl:param name="supplied"/>
        <xsl:variable name="position" select="position()"/>
        <xsl:variable name="literal" select="'abc'"/>
        <xsl:variable name="dependent"><variable name="position"/><param name="shadow"/><xsl:variable name="local" select="'local'"/><xsl:value-of select="$local"/><out><xsl:variable name="shadow" select="'local'"/></out><xsl:value-of select="$shadow"/><xsl:value-of select="$position"/></xsl:variable>
        <xsl:variable name="shadow" select="'global'"/>
        <xsl:template match="/"/>
    "#,
    );
    let source = document("<r/>");
    let declaration = sheet.global_index["dependent"];
    let deps = Transform::global_dependencies(&sheet, NodeRef::new(sheet.doc.as_ref(), declaration));
    assert_eq!(deps, ["position", "shadow"]);
    let self_reference = crate::xslt::test_support::compile(format!(
        "{HEADER}<xsl:variable name='self' select='$self'/><xsl:template match='/'/></xsl:stylesheet>"
    )).unwrap();
    let self_declaration = self_reference.global_index["self"];
    assert_eq!(
        Transform::global_dependencies(
            &self_reference,
            NodeRef::new(&self_reference.doc, self_declaration)
        ),
        ["self"]
    );
    for literal in [false, true] {
        let name = if literal { "literal" } else { "position" };
        let charges = LockCell::new(Vec::new());
        let meter = |units| {
            charges.borrow_mut().push(units);
            Ok(())
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.global_state = Some(BTreeMap::new());
        tx.globals = Vars::new();
        tx.ctx_position = 7;
        tx.ctx_size = 9;
        if literal {
            tx.materialization = crate::xpath::MaterializationBudget::new(
                3 + mem::size_of::<Value>() + 2 * mem::size_of::<usize>(),
            );
        }
        ready!(tx, tx.bind_global_named(name)).unwrap();
        assert_eq!(tx.ctx_position, 7);
        assert_eq!(tx.ctx_size, 9);
        let value = tx.globals.get(name).unwrap();
        assert_eq!(
            value,
            &if literal {
                Value::Str("abc".into())
            } else {
                Value::Num(1.0)
            }
        );
        tx.work_meter = Some(&meter);
        ready!(tx, tx.bind_global_named(name)).unwrap();
        assert_eq!(*charges.borrow_mut(), [1]);
        tx.global_state = None;
        ready!(tx, tx.bind_global_named(name)).unwrap();
        assert_eq!(*charges.borrow_mut(), [1, 1]);
    }
    let params = BTreeMap::from([("supplied".into(), "abc".into())]);
    let mut tx = new_tx(&sheet, &source, &params);
    tx.global_state = Some(BTreeMap::new());
    tx.globals = Vars::new();
    tx.materialization = crate::xpath::MaterializationBudget::new(2);
    assert_eq!(
        ready!(tx, tx.bind_global_named("supplied"))
            .unwrap_err()
            .category(),
        crate::ErrorCategory::ResourceLimit
    );
    let deny =
        |_| Err(Error::resource_limit(Position::START).with_context("global admission denied"));
    let mut tx = new_tx(&sheet, &source, &params);
    tx.work_meter = Some(&deny);
    assert_eq!(
        ready!(tx, tx.bind_global_named("position"))
            .unwrap_err()
            .context(),
        Some("global admission denied")
    );
}

#[test]
fn exslt_math_preserves_materialization_errors_for_each_operand() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r>17</r>");
    let node = source.document_element_handle().unwrap().as_node();
    let value = Value::Nodes(vec![node]);
    let math = "http://exslt.org/math";
    for name in [
        "abs", "sqrt", "power", "log", "exp", "sin", "cos", "tan", "asin", "acos", "atan", "atan2",
        "constant", "min", "max",
    ] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        let context = NodeRef::new(tx.source().as_navigator(), node);
        let error = tx
            .exslt_call(math, name, &[value.clone(), Value::Num(2.0)], context)
            .unwrap_err();
        assert_eq!(
            error.category(),
            crate::ErrorCategory::ResourceLimit,
            "{name}"
        );
        assert_eq!(
            error,
            Error::resource_limit(Position::START)
                .with_context("XPath materialization budget exceeded"),
            "{name}"
        );
    }

    for name in ["power", "atan2", "constant"] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization =
            crate::xpath::MaterializationBudget::new(if name == "constant" { 2 } else { 0 });
        let first = if name == "constant" {
            Value::Str("PI".into())
        } else {
            Value::Num(2.0)
        };
        let context = NodeRef::new(tx.source().as_navigator(), node);
        let error = tx
            .exslt_call(math, name, &[first, value.clone()], context)
            .unwrap_err();
        assert_eq!(
            error.category(),
            crate::ErrorCategory::ResourceLimit,
            "{name}: second operand"
        );
        assert_eq!(
            error,
            Error::resource_limit(Position::START)
                .with_context("XPath materialization budget exceeded"),
            "{name}: second operand"
        );
    }
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let context = NodeRef::new(tx.source().as_navigator(), node);
    assert_eq!(
        tx.exslt_call(math, "abs", &[value], context).unwrap(),
        Some(Value::Num(17.0))
    );
    assert_eq!(
        tx.exslt_call(math, "power", &[Value::Num(2.0), Value::Num(3.0)], context)
            .unwrap(),
        Some(Value::Num(8.0))
    );
}

struct Host;
std::thread_local! {
    static DEC12_HOST_CALLS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}
impl ExtensionFunctions for Host {
    fn declarations(&self) -> &[ExtensionFunction<'_>] {
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This provider has pairwise-distinct expanded function names. Registry EXSLT lookup selects the same unique match, host registration binds each lexical name to its own id, and alias exclusion is set membership. Reversal changes private slot order only; compiled XPath resolves slots from that same registry.")]
        &[
            ExtensionFunction {
                namespace: "urn:foreign",
                local: "evaluate",
                arity: Arity::Any,
                id: 1,
            },
            ExtensionFunction {
                namespace: "http://exslt.org/dynamic",
                local: "wrong",
                arity: Arity::Any,
                id: 2,
            },
            ExtensionFunction {
                namespace: "http://exslt.org/dynamic",
                local: "evaluate",
                arity: Arity::Any,
                id: 3,
            },
            ExtensionFunction {
                namespace: "http://exslt.org/dynamic",
                local: "after",
                arity: Arity::Any,
                id: 4,
            },
            ExtensionFunction {
                // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "The only changed declaration is common:object-type. Supported EXSLT object-type calls always return their builtin result (or arity error) before the host fallback, so this host id is unused. Moving it to the empty namespace creates no registration: prepared function namespaces contain nonempty prefixed bindings only. Other declarations are unchanged.")]
                namespace: "http://exslt.org/common",
                local: "object-type",
                arity: Arity::Any,
                // #[gamma::skip(literal.int_to_zero, literal.int_to_one, literal.int_increment, literal.int_decrement, tag = "equivalent", reason = "This is solely the fallback id for EXSLT common:object-type. exslt_call returns Some for every admitted one-argument value; invalid arities are rejected and errors propagate before host.call. Thus this id is never passed to Host::call, with unchanged declarations, work, errors and output.")]
                id: 9,
            },
            ExtensionFunction {
                namespace: "http://exslt.org/common",
                local: "extra",
                arity: Arity::Any,
                id: 5,
            },
            ExtensionFunction {
                namespace: "urn:host",
                local: "node-set",
                arity: Arity::Any,
                id: 6,
            },
            ExtensionFunction {
                namespace: "urn:alias",
                local: "other",
                arity: Arity::Any,
                id: 7,
            },
            ExtensionFunction {
                namespace: "urn:foreign",
                local: "document",
                arity: Arity::Any,
                id: 8,
            },
        ]
    }
    fn call(
        &self,
        id: usize,
        _: &[Value],
        _: NodeRef<'_, dyn crate::dom::Navigator + '_>,
    ) -> Result<Option<Value>> {
        DEC12_HOST_CALLS.with(|calls| calls.borrow_mut().push(id));
        Ok((id != 6).then_some(Value::Num(f64::from(u32::try_from(id).unwrap()))))
    }
}

fn registry_sheet() -> Stylesheet {
    crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:dyn="http://exslt.org/dynamic" xmlns:c="http://exslt.org/common"
            xmlns:m="http://exslt.org/math" xmlns:h="urn:host" xmlns:a="urn:alias" xmlns:z="urn:workspace" xmlns:f="urn:foreign">
            <xsl:template match="/"/>
        </xsl:stylesheet>"#
    ).unwrap()
}

#[test]
fn registry_matches_both_host_names_and_keeps_aliases_after_skips() {
    let sheet = registry_sheet();
    let source = document("<r/>");
    let host = Host;
    let registry = Transform::declared_function_registry(&sheet, Some(&host)).unwrap();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.host_functions = Some(&host);
    let root = tx.workspace.root_handle();
    let context = NodeRef::new(tx.source().as_navigator(), root);
    for (name, expected) in [
        ("f:evaluate", 1.0),
        ("dyn:wrong", 2.0),
        ("dyn:evaluate", 3.0),
        ("dyn:after", 4.0),
        ("c:extra", 5.0),
        ("a:other", 7.0),
        ("f:document", 8.0),
    ] {
        let args = if name == "c:extra" {
            vec![Value::Num(7.0)]
        } else {
            Vec::new()
        };
        let slot = registry
            .shared_declarations()
            .iter()
            .position(|d| d.name == name)
            .expect(name);
        assert_eq!(
            registry.call_slot(slot, &tx, &args, context).unwrap(),
            Value::Num(expected),
            "{name}"
        );
    }
    for name in [
        "a:document",
        "a:node-set",
        "z:document",
        "z:node-set",
        "m:abs",
        "f:node-set",
    ] {
        assert!(
            registry
                .shared_declarations()
                .iter()
                .any(|d| d.name == name),
            "{name}"
        );
    }
    for name in ["a:node-set", "f:node-set"] {
        let slot = registry
            .shared_declarations()
            .iter()
            .position(|d| d.name == name)
            .unwrap();
        assert_eq!(
            registry
                .call_slot(slot, &tx, &[Value::Rtf(String::new(), Some(root))], context)
                .unwrap(),
            Value::Nodes(vec![root])
        );
    }
}

#[test]
fn dec12_host_declarations_dispatch_through_compiled_xpath() {
    let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:dyn="http://exslt.org/dynamic" xmlns:c="http://exslt.org/common"
        xmlns:h="urn:host" xmlns:a="urn:alias" xmlns:f="urn:foreign" xmlns:x="xyzzy">
        <xsl:output method="text"/>
        <xsl:template match="/">
        <xsl:value-of select="concat(f:evaluate(), '|', dyn:wrong(), '|', dyn:evaluate('1'), '|',
        dyn:after(), '|', c:object-type(1), '|', c:extra(), '|', a:other(), '|',
        f:document(), '|', count(h:node-set(/)), '|', function-available('x:object-type'),
        '|', function-available('c:xyzzy'))"/>
        </xsl:template></xsl:stylesheet>"#,
    )
    .unwrap();
    DEC12_HOST_CALLS.with(|calls| calls.borrow_mut().clear());
    let result = sheet
        .collect_transform_with_options(
            &document("<r/>"),
            &TransformationOptions::new().with_functions(&Host),
        )
        .unwrap();
    assert_eq!(result.output(), "1|2|1|4|number|5|7|8|1|false|false");
    DEC12_HOST_CALLS.with(|calls| assert_eq!(*calls.borrow(), [1, 2, 4, 5, 7, 8, 6]));
}

#[test]
#[cfg(all(feature = "std", feature = "internal-bench"))]
fn dec12_preparation_honors_the_compiled_eager_fragment_policy() {
    let sheet = sheet("<xsl:template match='/'>retained</xsl:template>");
    assert!(!sheet.fragment_trees_required);
    let exchange = SharedExchange::default();
    let options = TransformationOptions::new();
    let mut tx = resolve(
        sheet.prepare_transform(
            Workspace::Owned(document("<r/>")),
            &options,
            BTreeMap::new(),
            Arc::clone(&exchange),
        ),
        &exchange,
        &|_| panic!("unexpected document request"),
    )
    .unwrap();
    let before = tx.workspace.storage_len();
    let root = tx.workspace.root_handle();
    let binding = ready!(
        tx,
        tx.body_to_rtf(sheet.templates[0].body, root, &Vars::new())
    )
    .unwrap();
    let Value::Rtf(text, host) = binding.as_value() else {
        panic!("fragment binding")
    };
    assert_eq!(text, "retained");
    assert!(host.is_none());
    assert_eq!(tx.workspace.storage_len(), before);
}

#[test]
fn dec12_format_number_groups_exact_multiples_without_a_leading_separator() {
    let sheet = sheet(
        r#"<xsl:template match="/"><xsl:value-of select="format-number(123, '#,##0')"/>
        <xsl:text>|</xsl:text><xsl:value-of select="format-number(123456, '#,##0')"/>
        <xsl:text>|</xsl:text><xsl:value-of select="format-number(1234, '#,##0')"/>
        </xsl:template>"#,
    );
    assert_eq!(
        sheet.collect_transform(&document("<r/>")).unwrap().output(),
        "123|123,456|1,234"
    );
}

#[test]
fn registry_callbacks_return_exslt_workspace_and_id_budget_errors() {
    let sheet = registry_sheet();
    let source = document("<r>17</r>");
    let host = Host;
    let registry = Transform::declared_function_registry(&sheet, Some(&host)).unwrap();
    for name in ["m:abs", "z:node-set", "h:node-set", "id"] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.host_functions = Some(&host);
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        let root = tx.workspace.root_handle();
        let args = if name.ends_with("node-set") {
            vec![Value::Rtf(String::new(), Some(root))]
        } else {
            vec![Value::Nodes(vec![root])]
        };
        let slot = registry
            .shared_declarations()
            .iter()
            .position(|d| d.name == name)
            .unwrap();
        let error = registry
            .call_slot(
                slot,
                &tx,
                &args,
                NodeRef::new(tx.source().as_navigator(), root),
            )
            .unwrap_err();
        assert_eq!(
            error.category(),
            crate::ErrorCategory::ResourceLimit,
            "{name}"
        );
        assert_eq!(
            error,
            Error::resource_limit(Position::START)
                .with_context("XPath materialization budget exceeded"),
            "{name}"
        );
    }
}

#[test]
fn number_boundaries_charge_cached_walks_and_preserve_from_resets() {
    let sheet = sheet(r#"<xsl:template match="/"><xsl:number/></xsl:template>"#);
    let source = document("<r><reset/><i/><i/><reset/><i/></r>");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("number"))
        .unwrap()
        .handle();
    let target = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .last()
        .unwrap()
        .as_node()
        .handle();
    for sibling in [false, true] {
        let cost = if sibling { 5 } else { 7 };
        let charges = LockCell::new(Vec::new());
        let remaining = U64Cell::new(cost);
        let exhaustion =
            Error::resource_limit(Position::START).with_context("number cache budget exhausted");
        let meter = |amount| {
            charges.borrow_mut().push(amount);
            if amount > remaining.get() {
                return Err(exhaustion.clone());
            }
            remaining.set(remaining.get() - amount);
            Ok(())
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.work_meter = Some(&meter);
        for _ in 0..2 {
            let result = if sibling {
                ready!(
                    tx,
                    tx.sibling_position(instruction, target, Some("i"), Some("reset"))
                )
            } else {
                ready!(
                    tx,
                    tx.any_number(instruction, target, Some("i"), Some("reset"))
                )
            };
            assert_eq!(result.unwrap(), 1);
            assert_eq!(*charges.borrow_mut(), [cost]);
            assert_eq!(remaining.get(), 0);
        }
        remaining.set(u64::MAX);
        let result = if sibling {
            ready!(
                tx,
                tx.sibling_position(instruction, target, None, Some("reset"))
            )
        } else {
            ready!(tx, tx.any_number(instruction, target, None, Some("reset")))
        };
        assert_eq!(result.unwrap(), 1);
    }
    let failure = Error::cancelled(Position::START).with_context("number walk rejected");
    let meter = |_units| Err(failure.clone());
    for sibling in [false, true] {
        for explicit in [false, true] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.work_meter = Some(&meter);
            let count = explicit.then_some("i");
            let result = if sibling {
                ready!(tx, tx.sibling_position(instruction, target, count, None))
            } else {
                ready!(tx, tx.any_number(instruction, target, count, None))
            };
            assert_eq!(result.unwrap_err(), failure);
        }
    }
}

#[test]
fn explicit_number_caches_follow_source_revisions() {
    let sheet = sheet(r#"<xsl:template match="/"><xsl:number/></xsl:template>"#);
    let source = document("<r><i/><i/><i/></r>");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("number"))
        .unwrap()
        .handle();
    for sibling in [false, true] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.workspace = Workspace::Owned(document("<r><i/><i/><i/></r>"));
        let nodes: Vec<_> = NodeRef::new(tx.source(), tx.workspace.root_handle())
            .descendants()
            .filter(|n| n.local_name() == Some("i"))
            .map(NodeRef::handle)
            .collect();
        let target = nodes[2];
        let first = if sibling {
            ready!(
                tx,
                tx.sibling_position(instruction, target, Some("i"), None)
            )
        } else {
            ready!(tx, tx.any_number(instruction, target, Some("i"), None))
        };
        assert_eq!(first.unwrap(), 3);
        let Workspace::Owned(doc) = &mut tx.workspace else {
            unreachable!()
        };
        doc.detach(nodes[0]);
        let second = if sibling {
            ready!(
                tx,
                tx.sibling_position(instruction, target, Some("i"), None)
            )
        } else {
            ready!(tx, tx.any_number(instruction, target, Some("i"), None))
        };
        assert_eq!(second.unwrap(), 2);
    }
}

#[test]
fn generic_number_walks_charge_the_prefix_and_return_pattern_errors() {
    let sheet = sheet(r#"<xsl:template match="/"><xsl:number/></xsl:template>"#);
    let source = document("<r><i/><i/><i/></r>");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("number"))
        .unwrap()
        .handle();
    let target = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .nth(1)
        .unwrap()
        .as_node()
        .handle();
    let first_charge = U64Cell::new(0);
    let meter = |units| {
        if first_charge.get() == 0 {
            first_charge.set(units);
        }
        Ok(())
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    assert_eq!(
        ready!(
            tx,
            tx.any_number(instruction, target, Some("i[true()]"), None)
        )
        .unwrap(),
        2
    );
    assert_eq!(first_charge.get(), 4);
    for (count, from) in [(Some("i["), None), (Some("i[true()]"), Some("reset["))] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let error = ready!(tx, tx.any_number(instruction, target, count, from)).unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
        assert!(error.context().is_some());
    }
}

#[test]
fn sort_configuration_avts_propagate_errors_and_use_the_sort_owner() {
    for field in ["case-order", "lang"] {
        let sheet = sheet(&format!(
            r#"<xsl:template match="/"><xsl:for-each select="r/i"><xsl:sort {field}="{{count(/r/i)}}"/></xsl:for-each></xsl:template>"#
        ));
        let source = document("<r><i/><i/></r>");
        let instruction = sheet
            .doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let nodes = source
            .document_element()
            .unwrap()
            .as_node().child_elements()
            .map(|n| n.as_node().handle())
            .collect();
        let failure = Error::cancelled(Position::START).with_context("sort configuration rejected");
        let meter = |_units| Err(failure.clone());
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.work_meter = Some(&meter);
        let root = tx.workspace.root_handle();
        assert_eq!(
            ready!(tx, tx.sort_nodes(instruction, root, nodes, &Vars::new())).unwrap_err(),
            failure,
            "{field}"
        );
    }

    let sheet = sheet(
        r#"<xsl:template match="/"><xsl:for-each select="r/i"><xsl:sort xmlns:p="urn:language" lang="{/r/p:lang}" case-order="{/r/@case}"/><xsl:value-of select="."/></xsl:for-each></xsl:template>"#,
    );
    for (case, expected) in [("upper-first", "Aa"), ("lower-first", "aA")] {
        let source = document(&format!(
            "<r case='{case}' xmlns:p='urn:language'><p:lang>en</p:lang><i>a</i><i>A</i></r>"
        ));
        assert_eq!(sheet.collect_transform(&source).unwrap().output, expected);
    }
}

#[test]
fn stopped_campaign_exslt_nodes_and_strings_preserve_budget_errors() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r>17</r>");
    let node = source.document_element_handle().unwrap().as_node();
    let value = Value::Nodes(vec![node]);
    for (namespace, name, args, limits) in [
        ("math", "highest", vec![value.clone()], vec![0, 2]),
        ("math", "lowest", vec![value.clone()], vec![0, 2]),
        ("sets", "distinct", vec![value.clone()], vec![0]),
        ("strings", "concat", vec![value.clone()], vec![0, 2]),
        ("strings", "padding", vec![value.clone()], vec![0]),
        ("strings", "padding", vec![Value::Num(1.0), value], vec![0]),
    ] {
        for limit in limits {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.materialization = crate::xpath::MaterializationBudget::new(limit);
            let context = NodeRef::new(tx.source().as_navigator(), node);
            let error = tx
                .exslt_call(
                    &format!("http://exslt.org/{namespace}"),
                    name,
                    &args,
                    context,
                )
                .unwrap_err();
            assert_eq!(
                error,
                Error::resource_limit(Position::START)
                    .with_context("XPath materialization budget exceeded"),
                "{namespace}:{name}, limit={limit}"
            );
        }
    }
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let context = NodeRef::new(tx.source().as_navigator(), node);
    for args in [vec![], vec![Value::Num(0.0)]] {
        assert_eq!(
            tx.exslt_call("http://exslt.org/strings", "padding", &args, context)
                .unwrap(),
            Some(Value::Str(String::new()))
        );
    }
    for (length, expected) in [(1.0, " "), (3.0, "   ")] {
        assert_eq!(
            tx.exslt_call(
                "http://exslt.org/strings",
                "padding",
                &[Value::Num(length)],
                context
            )
            .unwrap(),
            Some(Value::Str(expected.into()))
        );
    }
    let source = document("<r><n>9</n><n>2</n><n>7</n></r>");
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .map(|n| n.as_node().handle())
        .collect();
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = tx.workspace.root_handle();
    let context = NodeRef::new(tx.source().as_navigator(), root);
    for (name, expected) in [("highest", nodes[0]), ("lowest", nodes[1])] {
        assert_eq!(
            tx.exslt_call(
                "http://exslt.org/math",
                name,
                &[Value::Nodes(nodes.clone())],
                context
            )
            .unwrap(),
            Some(Value::Nodes(vec![expected])),
            "{name}"
        );
    }
}

#[test]
fn stopped_campaign_sort_work_and_default_flag_storage_have_exact_boundaries() {
    let sheet = sheet(
        r#"<xsl:template match="/"><xsl:for-each select="r/i"><xsl:sort/></xsl:for-each></xsl:template>"#,
    );
    let source = document("<r><i/><i/><i/></r>");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("for-each"))
        .unwrap()
        .handle();
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .map(|n| n.as_node().handle())
        .collect();
    let charges = LockCell::new(Vec::new());
    let meter = |units| {
        charges.borrow_mut().push(units);
        Ok(())
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    let root = tx.workspace.root_handle();
    assert_eq!(
        ready!(
            tx,
            tx.sort_nodes(instruction, root, nodes.clone(), &Vars::new())
        )
        .unwrap(),
        nodes
    );
    assert_eq!(*charges.borrow_mut(), [6, 1, 1]);
    let mut measure = new_tx(&sheet, &source, &BTreeMap::new());
    let root = measure.workspace.root_handle();
    let before = measure.materialization.remaining();
    assert_eq!(
        ready!(
            measure,
            measure.sort_nodes(instruction, root, nodes.clone(), &Vars::new())
        )
        .unwrap(),
        nodes
    );
    let exact = before - measure.materialization.remaining();
    for limit in [exact - 1, exact, exact + 1] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let remaining = Arc::new(U64Cell::new(100));
        tx.default_remaining = Some(Arc::clone(&remaining));
        tx.materialization = crate::xpath::MaterializationBudget::new(limit);
        let root = tx.workspace.root_handle();
        let result = ready!(
            tx,
            tx.sort_nodes(instruction, root, nodes.clone(), &Vars::new())
        );
        if limit < exact {
            assert_eq!(
                result.unwrap_err().context(),
                Some("XPath materialization budget exceeded")
            );
        } else {
            assert_eq!(result.unwrap(), nodes);
            assert_eq!(remaining.get(), 92);
        }
    }
}

#[test]
fn stopped_campaign_number_operands_propagate_errors_and_charge_default_format() {
    for attributes in [
        r#"value="/r[""#,
        r#"value="1" format="{/r[}""#,
        r#"value="1" grouping-size="{/r[}" grouping-separator=",""#,
        r#"value="1" grouping-size="1" grouping-separator="{/r[}""#,
        r#"level="multiple" count="n[""#,
        r#"level="any" count="n[""#,
        r#"level="single" count="n[""#,
    ] {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="2.0" xmlns:xsl="{XSL_NS}"><xsl:output method="text"/><xsl:template match="/"><xsl:number {attributes}/></xsl:template></xsl:stylesheet>"#
        )).unwrap();
        let source = document("<r><n/></r>");
        let instruction = sheet
            .doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("number"))
            .unwrap()
            .handle();
        let target = source
            .document_element()
            .unwrap()
            .as_node().child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let error = ready!(tx, tx.number_value(instruction, target, &Vars::new())).unwrap_err();
        assert_eq!(
            error.category(),
            crate::ErrorCategory::InvalidInput,
            "{attributes}"
        );
        assert!(error.context().is_some(), "{attributes}");
    }
    let ungrouped = sheet(
        r#"<xsl:template match="/"><xsl:number value="1" grouping-size="0" grouping-separator="{'::'}"/></xsl:template>"#,
    );
    let source = document("<r/>");
    assert_eq!(ungrouped.collect_transform(&source).unwrap().output, "1");
    let sheet = sheet(r#"<xsl:template match="/"><xsl:number value="1"/></xsl:template>"#);
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|n| n.local_name() == Some("number"))
        .unwrap()
        .handle();
    let mut measure = new_tx(&sheet, &source, &BTreeMap::new());
    let root = measure.workspace.root_handle();
    assert_eq!(
        ready!(
            measure,
            measure.number_value(instruction, root, &Vars::new())
        )
        .unwrap(),
        "1"
    );
    let before = measure.materialization.remaining();
    assert_eq!(
        ready!(
            measure,
            measure.number_value(instruction, root, &Vars::new())
        )
        .unwrap(),
        "1"
    );
    let exact = before - measure.materialization.remaining();
    assert_eq!(exact, 2);
    for limit in [0, exact - 1, exact, exact + 1] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let root = tx.workspace.root_handle();
        assert_eq!(
            ready!(tx, tx.number_value(instruction, root, &Vars::new())).unwrap(),
            "1"
        );
        tx.materialization = crate::xpath::MaterializationBudget::new(limit);
        let result = ready!(tx, tx.number_value(instruction, root, &Vars::new()));
        if limit < exact {
            assert_eq!(
                result.unwrap_err().context(),
                Some("XPath materialization budget exceeded")
            );
        } else {
            assert_eq!(result.unwrap(), "1");
        }
    }
}

#[test]
fn stopped_campaign_avts_keep_quoted_braces_and_recovered_closing_braces() {
    let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="text"/><xsl:template match="/"/>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = tx.workspace.root_handle();
    for (source, expected) in [
        (r#"prefix{"}"}tail"#, "prefix}tail"),
        (r#"{"}"}"#, "}"),
        ("}tail", "}tail"),
        ("}}tail", "}tail"),
    ] {
        assert_eq!(
            ready!(tx, tx.expand_avt(source, root, &Vars::new(), None)).unwrap(),
            expected,
            "{source}"
        );
    }
}

#[test]
fn stopped_campaign_copy_and_builtin_text_charge_exact_admission_work() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r>v</r>");
    let text = source
        .document_element()
        .unwrap()
        .as_node()
        .children()
        .next()
        .unwrap()
        .handle();
    for (case, copy, expected) in [
        ("builtin text", false, &[1, 0][..]),
        ("copy text", true, &[1][..]),
    ] {
        let charges = LockCell::new(Vec::new());
        let meter = |units| {
            charges.borrow_mut().push(units);
            Ok(())
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.work_meter = Some(&meter);
        let mut frames = ContentFrames::new(Vars::new());
        if copy {
            frames.copy_one(&mut tx, text, None).unwrap();
        } else {
            frames.apply_one(&mut tx, text, None, None, None).unwrap();
        }
        assert_eq!(charges.borrow_mut().as_slice(), expected, "{case}");
        assert_eq!(tx.out.finish_checked().unwrap(), "v", "{case}");
    }
}

#[test]
fn stopped_campaign_markup_utf8_cursors_make_progress_and_short_pi_targets_fit() {
    let sheet = sheet(r#"<xsl:template match="/"/>"#);
    let source = document("<r/>");
    let wide = format!("a{}", "😀".repeat(140));
    let bracketed = format!("a{}]{}", "😀".repeat(127), "😀".repeat(4));
    for operation in 0..6 {
        let mut settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        if operation == 1 {
            settings.cdata_section_elements.insert("out".into());
        }
        let mut eager = ResultWriter::with_settings(settings.clone());
        eager.start_element("out");
        match operation {
            0 => eager.text(&wide),
            1 => eager.text(&bracketed),
            2 => eager.comment(&wide),
            3 => eager.pi(&wide, ""),
            4 => eager.pi("p", &wide),
            _ => eager.pi("p", "x"),
        }
        eager.end_element("out");
        let expected = eager.finish_checked().unwrap();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.out = ResultWriter::with_settings(settings);
        tx.out.start_element("out");
        let mut frames = ContentFrames::new(Vars::new());
        match operation {
            0 => frames.push_text(&mut tx, wide.clone(), true).unwrap(),
            1 => frames.push_text(&mut tx, bracketed.clone(), true).unwrap(),
            2 => frames.push_comment(&mut tx, wide.clone()).unwrap(),
            3 => frames
                .push_pi(&mut tx, wide.clone(), String::new())
                .unwrap(),
            4 => frames.push_pi(&mut tx, "p".into(), wide.clone()).unwrap(),
            _ => frames.push_pi(&mut tx, "p".into(), "x".into()).unwrap(),
        }
        assert!(ready!(tx, frames.step(&mut tx)).unwrap().is_pending());
        match frames.current.as_ref().unwrap() {
            ExecutionFrame::Text(text) => assert!(text.offset > 0),
            ExecutionFrame::Markup(MarkupFrame::Comment { offset, .. }) => assert!(*offset > 0),
            ExecutionFrame::Markup(MarkupFrame::Pi { target_offset, .. }) => {
                assert!(*target_offset > 0);
            }
            _ => panic!("expected a text or markup cursor"),
        }
        if operation == 4 {
            assert!(ready!(tx, frames.step(&mut tx)).unwrap().is_pending());
            let Some(ExecutionFrame::Markup(MarkupFrame::Pi { data_offset, .. })) =
                frames.current.as_ref()
            else {
                panic!("expected PI data cursor");
            };
            assert!(*data_offset > 0);
        }
        let mut complete = false;
        for _ in 0..8 {
            if !ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
                complete = true;
                break;
            }
        }
        assert!(complete, "operation {operation}");
        tx.out.end_element("out");
        assert_eq!(
            tx.out.finish_checked().unwrap(),
            expected,
            "operation {operation}"
        );
    }
}

#[test]
fn stopped_campaign_prepared_function_namespaces_keep_exslt_bindings_callable() {
    let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:s="http://exslt.org/strings">
            <xsl:output method="text"/>
            <xsl:template match="/"><xsl:value-of select="s:padding(3, 'x')"/></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = document("<r/>");
    assert_eq!(sheet.collect_transform(&source).unwrap().output, "xxx");
}

#[test]
fn stopped_campaign_required_value_of_operands_and_id_space_delimiters_remain_observable() {
    for version in ["1.0", "2.0"] {
        let error = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="{version}" xmlns:xsl="{XSL_NS}"><xsl:template match="/"><xsl:value-of/></xsl:template></xsl:stylesheet>"#
        )).err().unwrap();
        assert_eq!(
            error.context(),
            Some("xsl:value-of requires a select attribute")
        );
    }
    let ids = sheet(r#"<xsl:template match="/"><xsl:value-of select="id(' a ')"/></xsl:template>"#);
    let source = document("<!DOCTYPE r [<!ATTLIST n id ID #REQUIRED>]><r><n id='a'>value</n></r>");
    assert_eq!(ids.collect_transform(&source).unwrap().output, "value");
}
