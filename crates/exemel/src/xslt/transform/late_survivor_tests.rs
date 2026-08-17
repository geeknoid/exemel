use super::*;
use crate::dom::{NodeAccessError, NodeStorage};
use crate::{Atom, ExpandedName, Interner, QName};
use core::cmp::Ordering;
use core::result;

fn sheet(body: &str) -> Stylesheet {
    crate::xslt::test_support::compile(format!(
        "{HEADER}<xsl:output method='text'/>{body}</xsl:stylesheet>"
    ))
    .unwrap()
}

fn document(source: &str) -> Document {
    Document::parse(crate::stream::adapters::StringEventReader::from_str(source)).unwrap()
}

struct OwnedText<'a>(&'a Document);

macro_rules! forward_owned_text {
    ($($method:ident($($arg:ident: $ty:ty),*) -> $result:ty;)*) => {$(
        fn $method(&self, $($arg: $ty),*) -> $result {
            self.0.$method($($arg),*)
        }
    )*};
}

impl NodeStorage for OwnedText<'_> {
    forward_owned_text! {
        local_len() -> usize;
        local_resolve(handle: NodeHandle) -> result::Result<usize, NodeAccessError>;
        local_handle(position: usize) -> NodeHandle;
        local_root() -> usize;
        local_kind(c: usize) -> NodeKind;
        local_parent(c: usize) -> Option<usize>;
        local_first_child(c: usize) -> Option<usize>;
        local_next_sibling(c: usize) -> Option<usize>;
        local_prev_sibling(c: usize) -> Option<usize>;
        local_first_attribute(c: usize) -> Option<usize>;
        local_next_attribute(c: usize) -> Option<usize>;
        local_first_namespace(c: usize) -> Option<usize>;
        local_next_namespace(c: usize) -> Option<usize>;
        local_same_node(a: usize, b: usize) -> bool;
        local_document_order(a: usize, b: usize) -> Ordering;
        local_expanded_name(c: usize) -> Option<ExpandedName>;
        local_qname(c: usize) -> Option<QName>;
        local_interner() -> &Interner;
        local_pi_target(c: usize) -> Option<&str>;
        local_namespace_node_name(c: usize) -> Option<&str>;
        local_namespace_binding(c: usize) -> Option<(Option<Atom>, Atom)>;
    }

    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        Cow::Owned(self.0.storage_string_value(c).into_owned())
    }
}

#[test]
fn dec12_owned_text_values_are_observed_by_xpath_and_transformation() {
    let source = document("<r><i>left</i><i>right</i></r>");
    let owned = OwnedText(&source);
    assert_eq!(
        owned.storage_string_value(owned.storage_root()),
        Cow::Owned::<str>("leftright".into())
    );
    let sheet = sheet(
        "<xsl:template match='/'><xsl:for-each select='r/i'>\
         <xsl:value-of select='.'/><xsl:text>|</xsl:text>\
         </xsl:for-each></xsl:template>",
    );
    assert_eq!(
        sheet.collect_transform(&owned).unwrap().output(),
        "left|right|"
    );
}

#[test]
fn dec10_late_sort_numeric_work_and_computed_text_admission_fail_at_each_step() {
    let source =
        document("<r><i v='234'><other/><v>234</v></i><i v='12'><other/><v>12</v></i></r>");
    let owned = OwnedText(&source);
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .map(|node| node.as_node().handle())
        .collect();
    for (select, kind) in [("@v", "number"), ("concat(@v, '!')", "text"), ("v", "text")] {
        let sheet = sheet(&format!(
            "<xsl:template match='/'><xsl:for-each select='r/i'>\
             <xsl:sort select=\"{select}\" data-type='{kind}'/>\
             </xsl:for-each></xsl:template>"
        ));
        let sort_instruction = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let params = BTreeMap::new();
        let mut baseline = new_tx(&sheet, &source, &params);
        baseline.workspace =
            Workspace::Borrowed(Box::new(CompositeNavigator::new(&owned, false).unwrap()));
        let work = Arc::new(U64Cell::new(100_000));
        baseline.materialization = crate::xpath::MaterializationBudget::new(100_000)
            .with_operation_work_budget(Arc::clone(&work), "sort step refused");
        let root = baseline.source().root_handle();
        let expected = vec![nodes[1], nodes[0]];
        assert_eq!(
            ready!(
                baseline,
                baseline.sort_nodes(sort_instruction, root, nodes.clone(), &Vars::new())
            )
            .unwrap(),
            expected
        );
        let used_work = 100_000 - work.get();
        let used_bytes = 100_000 - baseline.materialization.remaining();
        for allowance in 0..used_work {
            let mut tx = new_tx(&sheet, &source, &params);
            tx.workspace =
                Workspace::Borrowed(Box::new(CompositeNavigator::new(&owned, false).unwrap()));
            tx.materialization = crate::xpath::MaterializationBudget::new(100_000)
                .with_operation_work_budget(Arc::new(U64Cell::new(allowance)), "sort step refused");
            let root = tx.source().root_handle();
            assert_eq!(
                ready!(
                    tx,
                    tx.sort_nodes(sort_instruction, root, nodes.clone(), &Vars::new())
                )
                .unwrap_err()
                .context(),
                Some("sort step refused"),
                "{select}, {allowance}"
            );
        }
        for allowance in 0..used_bytes {
            let mut tx = new_tx(&sheet, &source, &params);
            tx.workspace =
                Workspace::Borrowed(Box::new(CompositeNavigator::new(&owned, false).unwrap()));
            tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
            let root = tx.source().root_handle();
            assert_eq!(
                ready!(
                    tx,
                    tx.sort_nodes(sort_instruction, root, nodes.clone(), &Vars::new())
                )
                .unwrap_err()
                .context(),
                Some("XPath materialization budget exceeded"),
                "{select}, {allowance}"
            );
        }
    }
}

#[test]
fn dec10_late_missing_sort_child_precedes_a_nonempty_child() {
    let sheet = sheet(
        "<xsl:template match='/'><xsl:for-each select='r/i'>\
         <xsl:sort select='v'/><xsl:value-of select='@id'/>\
         </xsl:for-each></xsl:template>",
    );
    assert_eq!(
        sheet
            .collect_transform(&document(
                "<r><i id='present'><other/><v>m</v></i><i id='missing'><other/></i></r>",
            ))
            .unwrap()
            .output(),
        "missingpresent"
    );
}

#[test]
fn dec10_late_preserved_whitespace_is_not_a_character_data_neighbor() {
    let sheet = sheet(
        "<xsl:template match='/' xml:space='preserve'> <xsl:text>|</xsl:text> </xsl:template>",
    );
    assert_eq!(
        sheet.collect_transform(&document("<r/>")).unwrap().output(),
        " | "
    );
}

#[cfg(target_pointer_width = "64")]
#[test]
fn dec10_late_trimmed_avt_slots_preserve_exact_retention_for_a_unique_expression() {
    let sheet = crate::xslt::test_support::compile(format!(
        "<xsl:stylesheet version='1.0' xmlns:xsl='{XSL_NS}'>\
         <xsl:output method='xml' omit-xml-declaration='yes'/>\
         <xsl:template match='/'><out v=\"{{ concat('unique-', string(7 + 4)) }}\"/>\
         </xsl:template></xsl:stylesheet>",
    ))
    .unwrap();
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.materialization = crate::xpath::MaterializationBudget::new(10_000);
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
    assert_eq!(
        tx.out.finish_checked().unwrap(),
        "<out v=\"unique-11\"></out>"
    );
    assert_eq!(10_000 - tx.materialization.remaining(), 432);
    for allowance in [431, 432] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
        let result = ready!(
            tx,
            tx.instantiate(
                sheet.templates[0].body,
                source.root_handle().as_node(),
                None,
                None,
                &mut Vars::new()
            )
        );
        if allowance == 431 {
            assert_eq!(
                result.unwrap_err().context(),
                Some("XPath materialization budget exceeded")
            );
        } else {
            result.unwrap();
            assert_eq!(
                tx.out.finish_checked().unwrap(),
                "<out v=\"unique-11\"></out>"
            );
            assert_eq!(tx.materialization.remaining(), 0);
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn dec10_late_empty_strip_rules_do_not_scan_source_descendants() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet("<xsl:template match='/'/>");
    let source = document("<r><a/><b/><c/></r>");
    let (result, visits) = measure("borrowed-whitespace-source-visit", || {
        sheet.prepare_navigator_workspace(&source, &TransformationOptions::new())
    });
    result.unwrap();
    assert_eq!(visits, [] as [usize; 0]);
}

#[test]
fn dec10_late_text_instruction_capture_returns_the_append_charge_failure() {
    let sheet = sheet(
        "<xsl:template match='/'><xsl:variable name='v'>\
         <xsl:text>payload</xsl:text></xsl:variable></xsl:template>",
    );
    let body = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("variable"))
        .unwrap()
        .handle();
    let source = document("<r/>");
    let remaining = U64Cell::new(1);
    let meter = |units| {
        if units > remaining.get() {
            Err(Error::cancelled(Position::START).with_context("literal capture refused"))
        } else {
            remaining.set(remaining.get() - units);
            Ok(())
        }
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&meter);
    assert_eq!(
        ready!(
            tx,
            tx.text_body_parts(body, source.root_handle().as_node(), &Vars::new())
        )
        .unwrap_err()
        .context(),
        Some("literal capture refused")
    );
    assert_eq!(remaining.get(), 0);
}

#[test]
fn dec10_late_recursive_parameter_defaults_return_the_variable_error() {
    let sheet =
        sheet("<xsl:template match='/'><xsl:param name='p' select='$missing'/></xsl:template>");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("param"))
        .unwrap()
        .handle();
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let error = ready!(
        tx,
        tx.xsl_instruction(
            instruction,
            source.root_handle().as_node(),
            &mut Vars::new()
        )
    )
    .unwrap_err();
    assert!(error.to_string().contains("missing"));
}

#[test]
fn dec10_late_rooted_patterns_return_context_admission_failure_before_evaluation() {
    let sheet = sheet(
        "<xsl:param name='payload' select=\"'retained-value'\"/>\
         <xsl:template match='/'/>",
    );
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    ready!(tx, tx.bind_globals()).unwrap();
    tx.materialization = crate::xpath::MaterializationBudget::new(0);
    assert_eq!(
        ready!(tx, tx.eval_pattern_rooted("/r", None, None))
            .unwrap_err()
            .context(),
        Some("XPath materialization budget exceeded")
    );
}

#[test]
fn dec10_late_copy_of_frames_return_the_existing_writer_failure() {
    let sheet = sheet("<xsl:template match='/'><xsl:copy-of select=\"'value'\"/></xsl:template>");
    let source = document("<r/>");
    let failure = Error::cancelled(Position::START).with_context("copy writer refused");
    let meter = |_| Err(failure.clone());
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.out = ResultWriter::with_meter(OutputSettings::default(), Some(&meter));
    tx.out.text("prior output");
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
    assert_eq!(ready!(tx, frames.step(&mut tx)).unwrap_err(), failure);
}

#[test]
fn dec10_late_global_binding_continues_after_an_alphabetically_first_local() {
    let sheet = sheet("<xsl:variable name='zzz' select='2'/><xsl:template match='/'/>");
    let source = document("<r/>");
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    // Match bind_globals immediately before it visits the declarations.
    tx.global_binding_ctx = Some(
        sheet
            .xpath_context_budgeted(None, &tx.globals, &Vars::new(), &tx.materialization)
            .unwrap(),
    );
    tx.global_state = Some(BTreeMap::new());
    let mut vars = Vars::new();
    vars.insert_binding("aaa".into(), VarBinding::value(Value::Num(1.0)));
    let xp = tx.compiled("$aaa + $zzz").unwrap();
    ready!(tx, tx.ensure_global_bindings(&xp, &vars, None)).unwrap();
    assert_eq!(
        ready!(
            tx,
            tx.eval_compiled_basic(source.root_handle().as_node(), &xp, &vars, None)
        )
        .unwrap(),
        Value::Num(3.0)
    );
}

#[test]
fn dec10_late_key_strings_charge_spare_capacity_after_split_text() {
    let sheet = sheet("<xsl:key name='k' match='i' use='.'/><xsl:template match='/'/>");
    let source = document("<r><i>a<!--one-->b<!--two-->c</i></r>");
    let params = BTreeMap::new();
    let mut baseline = new_tx(&sheet, &source, &params);
    baseline.materialization = crate::xpath::MaterializationBudget::new(100_000);
    let root = baseline.source().root_handle();
    ready!(baseline, baseline.ensure_key_index("k", root)).unwrap();
    let used = 100_000 - baseline.materialization.remaining();
    for allowance in 0..used {
        let mut tx = new_tx(&sheet, &source, &params);
        tx.materialization = crate::xpath::MaterializationBudget::new(allowance);
        assert_eq!(
            ready!(tx, tx.ensure_key_index("k", root))
                .unwrap_err()
                .context(),
            Some("XPath materialization budget exceeded"),
            "allowance {allowance}/{used}"
        );
    }
}

#[cfg(feature = "std")]
#[test]
fn dec10_late_sort_releases_the_completed_batch_before_reserving_the_next() {
    use crate::xslt::helpers::campaign_probe::measure;
    let sheet = sheet(
        "<xsl:template match='/'><xsl:for-each select='r/i'>\
             <xsl:sort select='@v' data-type='number'/></xsl:for-each></xsl:template>",
    );
    let owner = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("for-each"))
        .unwrap()
        .handle();
    let mut xml = String::from("<r>");
    for value in (0..8193).rev() {
        use core::fmt::Write as _;
        write!(&mut xml, "<i v='{value}'/>").unwrap();
    }
    xml.push_str("</r>");
    let source = document(&xml);
    let nodes: Vec<_> = source
        .document_element()
        .unwrap()
        .as_node().child_elements()
        .map(|node| node.as_node().handle())
        .collect();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = tx.source().root_handle();
    let (result, live) = measure("sort-live-keys", || {
        ready!(tx, tx.sort_nodes(owner, root, nodes.clone(), &Vars::new()))
    });
    let expected = nodes.iter().copied().rev().collect::<Vec<_>>();
    assert_eq!(result.unwrap(), expected);
    assert_eq!(live, [0, 0, 0]);
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let (result, reservations) = measure("sort-outer-batch-reservations", || {
        ready!(tx, tx.sort_nodes(owner, root, nodes, &Vars::new()))
    });
    assert_eq!(result.unwrap(), expected);
    assert_eq!(reservations, [3]);
}
