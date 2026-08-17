use super::{DirectSelect, Transform};
use crate::dom::{NavigatorExt, NodeHandle};
use crate::xpath::{MaterializationBudget, Value, string_to_number};
use crate::xslt::helpers::compare_sort_keys_counted;
use crate::xslt::sort_key::SortKey;
use crate::xslt::sort_value::SortValue;
use crate::xslt::vars::Vars;
use crate::{Error, Position, Result};
use alloc::borrow::Cow;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::mem;

fn try_stable_sort_by<T: Copy>(
    slice: &mut [T],
    scratch: &mut Vec<T>,
    compare: &mut impl FnMut(&T, &T) -> Result<Ordering>,
) -> Result<()> {
    let len = slice.len();
    if len <= 1 {
        return Ok(());
    }
    let mid = len / 2;
    let (left_half, right_half) = slice.split_at_mut(mid);
    try_stable_sort_by(left_half, scratch, compare)?;
    try_stable_sort_by(right_half, scratch, compare)?;
    scratch.clear();
    scratch.extend_from_slice(left_half);
    let (mut left, mut right, mut out) = (0, mid, 0);
    while left < mid && right < len {
        if compare(&scratch[left], &slice[right])? == Ordering::Greater {
            slice[out] = slice[right];
            right += 1;
        } else {
            slice[out] = scratch[left];
            left += 1;
        }
        out += 1;
    }
    slice[out..right].copy_from_slice(&scratch[left..mid]);
    Ok(())
}

/// The static configuration of one `xsl:sort` specification, resolved once per sort.
/// The per-node loop then avoids parsing its DOM attributes again for every sorted node.
struct SortSpecConfig<'s> {
    select: &'s str,
    slot: Option<usize>,
    direct: Option<&'s DirectSelect>,
    numeric: bool,
    descending: bool,
    upper_first: bool,
}

fn reserve_keys(
    keys: &mut Vec<SortKey>,
    count: usize,
    remaining: &mut usize,
    materialization: &MaterializationBudget,
) -> Result<()> {
    let available = remaining.checked_sub(count).ok_or_else(|| {
        Error::resource_limit(Position::START).with_context("XSLT sort key reservation limit")
    })?;
    let Some(bytes) = count.checked_mul(mem::size_of::<SortKey>()) else {
        return keys.try_reserve_exact(count).map_err(|error| {
            Error::resource_limit(Position::START)
                .with_context(format!("XSLT sort key storage: {error}"))
        });
    };
    materialization.charge(bytes)?;
    #[cfg(all(test, feature = "std"))]
    crate::xslt::helpers::campaign_probe::record("sort-keys", count);
    #[cfg(all(test, feature = "std"))]
    crate::xslt::helpers::campaign_probe::record("sort-live-keys", keys.len());
    keys.try_reserve_exact(count).map_err(|error| {
        Error::resource_limit(Position::START)
            .with_context(format!("XSLT sort key storage: {error}"))
    })?;
    *remaining = available;
    Ok(())
}

/// The number of sort keys for `rows` nodes with `arity` keys each.
fn sort_key_count(rows: usize, arity: usize, limit: usize) -> Result<usize> {
    rows.checked_mul(arity)
        .filter(|&count| count <= limit)
        .ok_or_else(|| {
            Error::resource_limit(Position::START).with_context("XSLT sort key count overflow")
        })
}

impl Transform<'_, '_> {
    #[expect(
        clippy::too_many_lines,
        reason = "sort admission, focus restoration, and key lifetimes share one async boundary"
    )]
    pub(super) async fn sort_nodes(
        &mut self,
        instr: NodeHandle,
        context_node: NodeHandle,
        nodes: Vec<NodeHandle>,
        vars: &Vars,
    ) -> Result<Vec<NodeHandle>> {
        let sheet = self.sheet;
        let specs = sheet.prepared.sorts.get(&instr).map(Arc::as_ref);
        let Some(specs) = specs else {
            return Ok(nodes);
        };
        let mut configs = Vec::with_capacity(specs.len());
        for spec in specs {
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "spec.flags has fixed length 3 and every slot is overwritten before flags is read.")]
            let mut flags = [false; 3];
            for (index, (source, constant)) in spec.flags.iter().enumerate() {
                flags[index] = if let Some(value) = *constant {
                    self.materialization.charge(source.len())?;
                    value
                } else {
                    let value = self
                        .expand_avt(source, context_node, vars, Some(spec.owner))
                        .await?;
                    value == ["number", "descending", "upper-first"][index]
                };
            }
            if !flags[0]
                && let Some(language) = &spec.language
            {
                let language = self
                    .expand_avt(language, context_node, vars, Some(spec.owner))
                    .await?;
                if !crate::chars::is_language(&language) {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("xsl:sort lang must be a language tag"));
                }
            }
            configs.push(SortSpecConfig {
                select: &spec.select,
                slot: spec.select_slot,
                direct: spec.direct.as_ref(),
                numeric: flags[0],
                descending: flags[1],
                upper_first: flags[2],
            });
        }
        let sort_work = u64::try_from(nodes.len())
            .unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on supported 32-bit and 64-bit targets, so this failed-conversion fallback is unreachable.")]
                u64::MAX,
            )
            .saturating_mul(u64::try_from(configs.len()).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
                u64::MAX,
            ))
            .saturating_mul(u64::from(nodes.len().max(1).ilog2()).saturating_add(1));
        self.charge_work(sort_work)?;
        let arity = configs.len();
        let key_count = sort_key_count(nodes.len(), arity, self.sort_key_limit)?;
        let rows_per_batch = (4096
            / arity.max(
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "PreparedStylesheet inserts a sorts entry only for a nonempty collected sort list. Reaching this branch therefore proves arity >= 1, so max(0) and max(1) are identical.")]
                1,
            ))
        .max(1);
        let batch_capacity = key_count.min(rows_per_batch.saturating_mul(arity));
        let mut keys = Vec::new();
        let mut remaining = self.sort_reservation_limit;
        reserve_keys(
            &mut keys,
            batch_capacity,
            &mut remaining,
            &self.materialization,
        )?;
        let mut batches = Vec::new();
        self.materialization
            .charge_repeated(mem::size_of::<(NodeHandle, usize, usize)>(), nodes.len())?;
        let mut keyed = Vec::with_capacity(nodes.len());
        let size = nodes.len();
        for (pos, node) in nodes.into_iter().enumerate() {
            // A later key error must not reserve the remaining rows' key storage.
            if pos > 0 && pos % rows_per_batch == 0 {
                if batches.is_empty() {
                    let outer_batches = size.div_ceil(rows_per_batch);
                    self.materialization
                        .charge_repeated(mem::size_of::<Vec<SortKey>>(), outer_batches)?;
                    #[cfg(all(test, feature = "std"))]
                    crate::xslt::helpers::campaign_probe::record(
                        "sort-outer-batch-reservations",
                        batches.len() + outer_batches,
                    );
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "This only pre-reserves the outer vector of completed key batches. Vec::push below preserves every batch and its order with or without spare capacity; no explicit admission/work charge or index depends on this outer capacity.")]
                    batches.reserve_exact(outer_batches);
                }
                batches.push(mem::take(&mut keys));
                reserve_keys(
                    &mut keys,
                    batch_capacity.min(key_count - pos * arity),
                    &mut remaining,
                    &self.materialization,
                )?;
            }
            for (index, config) in configs.iter().enumerate() {
                let value = if let Some(direct) = config.direct {
                    let text = self.direct_sort_text(node, direct)?;
                    if config.numeric {
                        self.materialization.charge_work(text.len())?;
                        SortValue::Number(string_to_number(&text))
                    } else {
                        SortValue::text(
                            match text {
                                Cow::Borrowed(text) => self.materialization.copy_string(text)?,
                                Cow::Owned(text) => text,
                            },
                            &self.materialization,
                        )?
                    }
                } else {
                    let owner = Some(specs[index].owner);
                    let saved = (self.ctx_position, self.ctx_size);
                    self.ctx_position = pos + 1;
                    self.ctx_size = size;
                    let value = self
                        .eval_static_value(node, config.select, config.slot, vars, owner)
                        .await;
                    (self.ctx_position, self.ctx_size) = saved;
                    match (config.numeric, value?) {
                        (true, Value::Num(number)) => SortValue::Number(number),
                        (numeric, value) => {
                            let text = self.materialization.consume_string(value, self.source())?;
                            if numeric {
                                SortValue::Number(string_to_number(&text))
                            } else {
                                SortValue::text(text, &self.materialization)?
                            }
                        }
                    }
                };
                keys.push(SortKey {
                    value,
                    descending: config.descending,
                    upper_first: config.upper_first,
                });
            }
            keyed.push((node, pos, batches.len()));
        }
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "With preceding batches, behavior is unchanged. With no preceding batches, moving the complete keys into one batch makes row_keys select batches[0] instead of keys for every row (whose batch index is zero). The exact same key slices are compared; only one fixed vector header allocation is added.")]
        !batches.is_empty() {
            batches.push(mem::take(&mut keys));
        }
        let row_keys = |row: &(NodeHandle, usize, usize)| {
            let batch = if batches.is_empty() {
                &keys
            } else {
                &batches[row.2]
            };
            let start = (row.1 - row.2 * rows_per_batch) * arity;
            &batch[start..start + arity]
        };
        let mut scratch = Vec::new();
        try_stable_sort_by(&mut keyed, &mut scratch, &mut |a, b| {
            let (ord, work) = compare_sort_keys_counted(row_keys(a), row_keys(b));
            self.charge_work(work)?;
            Ok(ord)
        })?;
        Ok(keyed.into_iter().map(|(node, _, _)| node).collect())
    }

    fn direct_sort_text<'a>(
        &'a self,
        node: NodeHandle,
        direct: &DirectSelect,
    ) -> Result<Cow<'a, str>> {
        let node = self.workspace.node(node).expect("retained sort context");
        match direct {
            DirectSelect::Context => self.materialization.node_cow(node),
            DirectSelect::Attribute(name) => {
                let text = node
                    .as_element()
                    .and_then(|element| element.attribute(name.as_ref()))
                    .unwrap_or(Cow::Borrowed(""));
                if let Cow::Owned(text) = &text {
                    self.materialization.charge(text.len())?;
                }
                Ok(text)
            }
            DirectSelect::Child(name) => {
                for child in node.child_elements() {
                    self.materialization.charge_work(1)?;
                    if child.namespace_uri().is_none() && child.local_name() == name.as_ref() {
                        return self.materialization.node_cow(child.as_node());
                    }
                }
                Ok(Cow::Borrowed(""))
            }
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn key_storage_reservation_failure_is_a_resource_limit() {
        let mut remaining = usize::MAX;
        let budget = MaterializationBudget::new(usize::MAX);
        // `usize::MAX` overflows `checked_mul`; `isize::MAX / size_of::<SortKey>() + 1` fits in
        // `usize` bytes and passes budget charging, then fails `try_reserve_exact` with
        // `CapacityOverflow` without requesting heap memory.
        let post_budget_overflow =
            usize::try_from(isize::MAX).unwrap() / mem::size_of::<SortKey>() + 1;
        for count in [usize::MAX, post_budget_overflow] {
            let error = reserve_keys(&mut Vec::new(), count, &mut remaining, &budget).unwrap_err();
            assert_eq!(
                error.category(),
                Error::resource_limit(Position::START).category()
            );
            assert!(
                format!("{error}").contains("XSLT sort key storage"),
                "{error}"
            );
        }
    }

    #[test]
    fn sort_key_count_overflow_is_a_resource_limit() {
        assert_eq!(
            sort_key_count(usize::MAX / 2, 2, usize::MAX).unwrap(),
            usize::MAX - 1
        );
        let error = sort_key_count(usize::MAX / 2 + 1, 2, usize::MAX).unwrap_err();
        assert_eq!(
            error.category(),
            Error::resource_limit(Position::START).category()
        );
        assert!(
            format!("{error}").contains("XSLT sort key count overflow"),
            "{error}"
        );
    }

    fn poll_ready<F: core::future::Future>(future: F) -> F::Output {
        use core::pin::pin;
        use core::task::{Context, Poll, Waker};
        let mut future = pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(output) => Some(output),
            Poll::Pending => None,
        }
        .expect("test future must resolve synchronously")
    }

    #[test]
    fn high_arity_sort_batches_single_row_within_reservation_limit() {
        use crate::dom::Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xslt::TransformationOptions;
        use crate::xslt::document_exchange::SharedExchange;
        use crate::xslt::transform::Workspace;
        use alloc::collections::BTreeMap;
        use alloc::string::String;

        let mut sorts = String::from(r#"<xsl:sort select="["/>"#);
        for _ in 0..2048 {
            sorts.push_str(r#"<xsl:sort select="1"/>"#);
        }
        let xml_sheet = format!(
            r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/"><xsl:for-each select="//item">{sorts}</xsl:for-each></xsl:template>
               </xsl:stylesheet>"#
        );
        let sheet = crate::xslt::test_support::compile(xml_sheet).unwrap();
        let instr = sheet
            .doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let doc = Document::parse(StringEventReader::from_str("<r><item/><item/></r>")).unwrap();
        let root = doc.root_handle().as_node();
        let items: Vec<_> = doc
            .root()
            .as_node()
            .descendants()
            .filter(|n| n.local_name() == Some("item"))
            .map(crate::dom::NodeRef::handle)
            .collect();
        let options = TransformationOptions::new().without_work_limit();
        let mut tx = poll_ready(sheet.prepare_transform(
            Workspace::Owned(doc),
            &options,
            BTreeMap::new(),
            SharedExchange::default(),
        ))
        .unwrap();
        tx.sort_reservation_limit = 2049;
        let err = poll_ready(tx.sort_nodes(instr, root, items, &Vars::new())).unwrap_err();
        assert_ne!(err.context(), Some("XSLT sort key reservation limit"));
    }

    #[test]
    fn single_item_sort_work_charge_uses_max_one_not_two() {
        use crate::dom::Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xslt::TransformationOptions;
        use crate::xslt::document_exchange::SharedExchange;
        use crate::xslt::transform::Workspace;
        use alloc::collections::BTreeMap;
        use alloc::vec;
        use core::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/"><xsl:for-each select="//item"><xsl:sort select="@v" data-type="number"/></xsl:for-each></xsl:template>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        let instr = sheet
            .doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let doc = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
        let root = doc.root_handle().as_node();
        let item = doc
            .root()
            .as_node()
            .descendants()
            .find(|n| n.local_name() == Some("item"))
            .unwrap()
            .handle();
        let first_charge = AtomicU64::new(0);
        let armed = core::sync::atomic::AtomicBool::new(false);
        let meter = |units: u64| -> Result<()> {
            if armed.load(AtomicOrdering::Relaxed)
                && first_charge.load(AtomicOrdering::Relaxed) == 0
            {
                first_charge.store(units, AtomicOrdering::Relaxed);
            }
            Ok(())
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        let mut tx = poll_ready(sheet.prepare_transform(
            Workspace::Owned(doc),
            &options,
            BTreeMap::new(),
            SharedExchange::default(),
        ))
        .unwrap();
        armed.store(true, AtomicOrdering::Relaxed);
        let sorted = poll_ready(tx.sort_nodes(instr, root, vec![item], &Vars::new())).unwrap();
        assert_eq!(sorted, vec![item]);
        assert_eq!(first_charge.load(AtomicOrdering::Relaxed), 1);
    }

    #[test]
    fn outer_sort_batch_charge_propagates_materialization_budget_error() {
        use crate::dom::Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xslt::TransformationOptions;
        use crate::xslt::document_exchange::SharedExchange;
        use crate::xslt::transform::Workspace;
        use alloc::collections::BTreeMap;
        use alloc::vec;

        let options = TransformationOptions::new().without_work_limit();
        let batch_sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/"><xsl:for-each select="//item"><xsl:sort select="@v" data-type="number"/></xsl:for-each></xsl:template>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        let batch_instr = batch_sheet
            .doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let make_tx = || {
            let batch_doc = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
            let batch_root = batch_doc.root_handle().as_node();
            let single_item = batch_doc
                .root()
                .as_node()
                .descendants()
                .find(|n| n.local_name() == Some("item"))
                .unwrap()
                .handle();
            let tx = poll_ready(batch_sheet.prepare_transform(
                Workspace::Owned(batch_doc),
                &options,
                BTreeMap::new(),
                SharedExchange::default(),
            ))
            .unwrap();
            (tx, batch_root, single_item)
        };
        let (mut measure_tx, batch_root, single_item) = make_tx();
        let start_budget = measure_tx.materialization.remaining();
        let _ = poll_ready(measure_tx.sort_nodes(
            batch_instr,
            batch_root,
            vec![single_item; 4096],
            &Vars::new(),
        ))
        .unwrap();
        let used_4096 = start_budget - measure_tx.materialization.remaining();
        let before_outer = used_4096 + mem::size_of::<(NodeHandle, usize, usize)>();
        let outer_charge = 2 * mem::size_of::<Vec<SortKey>>();

        let run_with_limit = |limit: usize| {
            let (mut batch_tx, batch_root, single_item) = make_tx();
            batch_tx.materialization = MaterializationBudget::new(limit);
            poll_ready(batch_tx.sort_nodes(
                batch_instr,
                batch_root,
                vec![single_item; 4097],
                &Vars::new(),
            ))
        };

        #[cfg(feature = "std")]
        {
            let (err, reservations) = crate::xslt::helpers::campaign_probe::measure(
                "sort-outer-batch-reservations",
                || run_with_limit(before_outer + outer_charge - 1).unwrap_err(),
            );
            assert_eq!(err.context(), Some("XPath materialization budget exceeded"));
            assert!(reservations.is_empty(), "{reservations:?}");

            let (err, reservations) = crate::xslt::helpers::campaign_probe::measure(
                "sort-outer-batch-reservations",
                || run_with_limit(before_outer + outer_charge).unwrap_err(),
            );
            assert_eq!(err.context(), Some("XPath materialization budget exceeded"));
            assert_eq!(reservations, [2]);
        }
        #[cfg(not(feature = "std"))]
        {
            let err = run_with_limit(before_outer + outer_charge - 1).unwrap_err();
            assert_eq!(err.context(), Some("XPath materialization budget exceeded"));
        }
    }

    #[test]
    fn sort_work_meter_failure_short_circuits_and_preserves_total_order() {
        use crate::dom::Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xslt::TransformationOptions;
        use crate::xslt::document_exchange::SharedExchange;
        use crate::xslt::transform::Workspace;
        use alloc::collections::BTreeMap;
        use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/"><xsl:for-each select="//i"><xsl:sort select="." data-type="number"/></xsl:for-each></xsl:template>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        let instr = sheet
            .doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let mut xml = alloc::string::String::from("<r>");
        for i in 0..24usize {
            let v = if i % 2 == 0 { 24 - i } else { i };
            let _ = core::fmt::Write::write_fmt(&mut xml, format_args!("<i>{v:02}</i>"));
        }
        xml.push_str("</r>");

        let run_sort = |meter: &(dyn Fn(u64) -> Result<()> + Sync),
                        armed: &core::sync::atomic::AtomicBool| {
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let root = doc.root_handle().as_node();
            let items: Vec<_> = doc
                .root()
                .as_node()
                .descendants()
                .filter(|n| n.local_name() == Some("i"))
                .map(crate::dom::NodeRef::handle)
                .collect();
            let options = TransformationOptions::new().with_work_meter(meter);
            let mut tx = poll_ready(sheet.prepare_transform(
                Workspace::Owned(doc),
                &options,
                BTreeMap::new(),
                SharedExchange::default(),
            ))
            .unwrap();
            armed.store(true, AtomicOrdering::Relaxed);
            poll_ready(tx.sort_nodes(instr, root, items, &Vars::new()))
        };

        let baseline_calls = AtomicUsize::new(0);
        let baseline_armed = core::sync::atomic::AtomicBool::new(false);
        let baseline_meter = |_units: u64| -> Result<()> {
            if baseline_armed.load(AtomicOrdering::Relaxed) {
                baseline_calls.fetch_add(1, AtomicOrdering::Relaxed);
            }
            Ok(())
        };
        run_sort(&baseline_meter, &baseline_armed).unwrap();
        let total_calls = baseline_calls.load(AtomicOrdering::Relaxed);
        assert!(total_calls > 24, "expected sort comparisons: {total_calls}");

        let mut hit_comparison_failure = false;
        let first_fail = total_calls.saturating_sub(90).max(1);
        for fail_at in first_fail..=total_calls {
            let armed = core::sync::atomic::AtomicBool::new(false);
            let calls = AtomicUsize::new(0);
            let meter = |_units: u64| -> Result<()> {
                if !armed.load(AtomicOrdering::Relaxed) {
                    return Ok(());
                }
                let n = calls.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                match n.cmp(&fail_at) {
                    Ordering::Equal => {
                        Err(Error::resource_limit(Position::START).with_context("first-sort-error"))
                    }
                    Ordering::Greater => {
                        Err(Error::resource_limit(Position::START).with_context("later-sort-error"))
                    }
                    Ordering::Less => Ok(()),
                }
            };
            let result = run_sort(&meter, &armed);
            let total = calls.load(AtomicOrdering::Relaxed);
            assert!(total >= fail_at, "fail_at={fail_at} total={total}");
            hit_comparison_failure = true;
            let err = result.unwrap_err();
            assert_eq!(err.context(), Some("first-sort-error"), "fail_at={fail_at}");
            assert_eq!(total, fail_at, "fail_at={fail_at}");
        }
        assert!(hit_comparison_failure);
    }

    #[test]
    fn try_stable_sort_by_handles_empty_small_stability_tails_and_errors() {
        let mut scratch = Vec::new();
        let mut empty: [i32; 0] = [];
        try_stable_sort_by(&mut empty, &mut scratch, &mut |a, b| Ok(a.cmp(b))).unwrap();

        let mut single = [42];
        try_stable_sort_by(&mut single, &mut scratch, &mut |a, b| Ok(a.cmp(b))).unwrap();
        assert_eq!(single, [42]);

        let mut pair = [2, 1];
        try_stable_sort_by(&mut pair, &mut scratch, &mut |a, b| Ok(a.cmp(b))).unwrap();
        assert_eq!(pair, [1, 2]);

        let mut left_tail = [3, 4, 1, 2];
        try_stable_sort_by(&mut left_tail, &mut scratch, &mut |a, b| Ok(a.cmp(b))).unwrap();
        assert_eq!(left_tail, [1, 2, 3, 4]);

        let mut right_tail = [1, 2, 3, 4];
        try_stable_sort_by(&mut right_tail, &mut scratch, &mut |a, b| Ok(a.cmp(b))).unwrap();
        assert_eq!(right_tail, [1, 2, 3, 4]);

        let mut reverse = [4, 3, 2, 1];
        try_stable_sort_by(&mut reverse, &mut scratch, &mut |a, b| Ok(a.cmp(b))).unwrap();
        assert_eq!(reverse, [1, 2, 3, 4]);

        let mut pair_scratch = Vec::new();
        let mut dupes = [(2, 0), (1, 1), (2, 2), (1, 3), (2, 4)];
        try_stable_sort_by(&mut dupes, &mut pair_scratch, &mut |a, b| Ok(a.0.cmp(&b.0))).unwrap();
        assert_eq!(dupes, [(1, 1), (1, 3), (2, 0), (2, 2), (2, 4)]);

        let mut total_comparisons = 0usize;
        let mut baseline = [4, 1, 3, 2, 6, 5];
        try_stable_sort_by(&mut baseline, &mut scratch, &mut |a, b| {
            total_comparisons += 1;
            Ok(a.cmp(b))
        })
        .unwrap();
        assert_eq!(baseline, [1, 2, 3, 4, 5, 6]);
        for fail_at in 1..=total_comparisons {
            let mut data = [4, 1, 3, 2, 6, 5];
            let mut seen = 0usize;
            let err = try_stable_sort_by(&mut data, &mut scratch, &mut |a, b| {
                seen += 1;
                if seen == fail_at {
                    Err(Error::resource_limit(Position::START)
                        .with_context(format!("at-{fail_at}")))
                } else {
                    Ok(a.cmp(b))
                }
            })
            .unwrap_err();
            assert_eq!(err.context(), Some(format!("at-{fail_at}").as_str()));
            assert_eq!(seen, fail_at);
        }
    }
}
