use alloc::borrow::Cow;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt;

use crate::dom::{Navigator, NodeHandle};
use crate::xpath::Value;
use crate::xpath::materialization_counters::MaterializationCounters;
use crate::xpath::value::string_to_number;
use crate::{Error, NodeKind, Position, Result, U64Cell, UsizeCell};
#[cfg(feature = "xslt")]
use core::mem;

/// Nested evaluations (AST descent plus reentrant host calls) that share one native stack.
/// Each level uses stack, so the cap prevents overflow; raising it needs larger thread stacks.
const MAX_EVALUATION_DEPTH: usize = 64;

/// Cumulative allocation/work allowance and stack headroom shared by related evaluations.
pub(crate) struct MaterializationBudget {
    counters: Arc<MaterializationCounters>,
    work_remaining: Option<Arc<U64Cell>>,
    operation_work_remaining: Option<Arc<U64Cell>>,
    operation_work_context: &'static str,
    evaluation_depth_limit: usize,
}

#[cfg(feature = "xslt")]
pub(crate) struct EvaluationDepthGuard(Arc<MaterializationCounters>);

#[cfg(feature = "xslt")]
impl Drop for EvaluationDepthGuard {
    #[inline]
    fn drop(&mut self) {
        self.0.evaluation_depth.decrement_one();
    }
}

/// An evaluation depth guard bound to the exact counter instance it incremented.
pub(crate) struct ScopedEvaluationDepthGuard<'a>(&'a MaterializationCounters);

impl Drop for ScopedEvaluationDepthGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        self.0.evaluation_depth.decrement_one();
    }
}

impl Default for MaterializationBudget {
    fn default() -> Self {
        Self::new(64 * 1024 * 1024)
    }
}

impl Clone for MaterializationBudget {
    fn clone(&self) -> Self {
        Self {
            counters: Arc::clone(&self.counters),
            work_remaining: self.work_remaining.clone(),
            operation_work_remaining: self.operation_work_remaining.clone(),
            operation_work_context: self.operation_work_context,
            evaluation_depth_limit: self.evaluation_depth_limit,
        }
    }
}

impl fmt::Debug for MaterializationBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaterializationBudget")
            .field("counters", &*self.counters)
            .field("work_remaining", &self.work_remaining)
            .field("operation_work_remaining", &self.operation_work_remaining)
            .field("operation_work_context", &self.operation_work_context)
            .field("evaluation_depth_limit", &self.evaluation_depth_limit)
            .finish()
    }
}

impl MaterializationBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            counters: Arc::new(MaterializationCounters {
                remaining: UsizeCell::new(limit),
                evaluation_depth: UsizeCell::new(0),
            }),
            work_remaining: None,
            operation_work_remaining: None,
            operation_work_context: "XPath operation work limit exceeded",
            evaluation_depth_limit: MAX_EVALUATION_DEPTH,
        }
    }

    /// Share native-stack headroom across AST descent and reentrant host evaluations.
    #[cfg(feature = "xslt")]
    pub(crate) fn enter_evaluation(&self) -> Result<EvaluationDepthGuard> {
        self.enter_depth()?;
        Ok(EvaluationDepthGuard(Arc::clone(&self.counters)))
    }

    /// Enter one evaluation level for a caller that keeps the budget borrowed until the guard
    /// drops.
    #[inline]
    pub(crate) fn enter_scoped_evaluation(&self) -> Result<ScopedEvaluationDepthGuard<'_>> {
        self.enter_depth()?;
        Ok(ScopedEvaluationDepthGuard(&self.counters))
    }

    #[inline]
    fn enter_depth(&self) -> Result<()> {
        if !self
            .counters
            .evaluation_depth
            .try_increment_below(self.evaluation_depth_limit)
        {
            // #[gamma::skip(result.err_to_ok, tag = "outofmem", reason = "Accepting exhausted depth permits unbounded native-stack recursion.")]
            return Err(evaluation_depth_exceeded());
        }
        Ok(())
    }

    #[cfg(all(test, any(feature = "xslt", feature = "xsd")))]
    pub(crate) fn with_evaluation_depth_limit(mut self, limit: usize) -> Self {
        self.evaluation_depth_limit = limit;
        self
    }

    /// Reserve a conservative B-tree node allowance before retaining a map entry.
    /// Charging a whole node per entry also covers sparsely populated maps.
    #[cfg(feature = "xslt")]
    pub(crate) fn charge_map_entry<K, V>(&self) -> Result<()> {
        self.charge_repeated(
            mem::size_of::<(K, V)>().saturating_add(mem::size_of::<usize>()),
            16,
        )
    }

    #[cfg(feature = "dsig")]
    pub(crate) fn with_work_budget(mut self, remaining: Option<Arc<U64Cell>>) -> Self {
        self.work_remaining = remaining;
        self
    }

    #[cfg(any(
        feature = "xslt",
        feature = "schematron",
        feature = "xsd",
        all(test, feature = "readwrite-dom")
    ))]
    pub(crate) fn with_operation_work_budget(
        mut self,
        remaining: Arc<U64Cell>,
        context: &'static str,
    ) -> Self {
        self.operation_work_remaining = Some(remaining);
        self.operation_work_context = context;
        self
    }

    #[inline]
    pub(crate) fn charge_work(&self, units: usize) -> Result<()> {
        if let Some(remaining) = &self.operation_work_remaining
            && !remaining.checked_sub_or_zero(units as u64)
        {
            return Err(operation_work_exceeded(self.operation_work_context));
        }
        if let Some(remaining) = &self.work_remaining
            && !remaining.checked_sub_or_zero(units as u64)
        {
            return Err(work_exhausted());
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn charge(&self, bytes: usize) -> Result<()> {
        self.charge_work(bytes)?;
        if self.counters.remaining.checked_sub(bytes).is_none() {
            return Err(materialization_exceeded());
        }
        Ok(())
    }

    pub(crate) fn remaining(&self) -> usize {
        self.counters.remaining.get()
    }

    pub(crate) fn charge_repeated(&self, bytes: usize, count: usize) -> Result<()> {
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "This mutation exceeds the test time limit.")]
        // #[gamma::skip(logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "When either factor is zero, checked_mul yields Some(0) and the batch path charges zero bytes without looping or changing any counter.")]
        if count == 0 || bytes == 0 {
            return Ok(());
        }
        if let Some(total) = bytes.checked_mul(count) {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When both work budgets are None, the else-if branch runs self.charge(total) when total <= remaining and replays otherwise, producing identical counter states and results.")]
            self.work_remaining.is_none() && self.operation_work_remaining.is_none() {
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Declining the fast path replays self.charge(bytes) count times with both work budgets None, deducting the same total bytes or failing at the same unit boundary.")]
                self.counters.remaining.checked_sub(total).is_some() {
                    return Ok(());
                }
            } else if
            // #[gamma::skip(cond.always_false, relational.le_to_lt, tag = "equivalent", reason = "Declining the batch shortcut or treating total == limit as non-batch replays self.charge(bytes) count times, producing identical counter states and results.")]
            total <= self.remaining()
                && self
                    .work_remaining
                    .as_ref()
                    .is_none_or(|remaining| total as u64 <= remaining.get())
                && self
                    .operation_work_remaining
                    .as_ref()
                    .is_none_or(|remaining| total as u64 <= remaining.get())
            {
                return self.charge(total);
            }
        }
        // A failed charge leaves different counters at different boundaries, so replay the
        // original units. The allowances only shrink, so the one that cannot cover the batch
        // rejects a unit.
        (0..count).try_for_each(|_| self.charge(bytes))
    }

    pub(crate) fn copy_string(&self, text: &str) -> Result<String> {
        self.charge(text.len())?;
        Ok(String::from(text))
    }

    pub(crate) fn push_str(&self, output: &mut String, text: &str) -> Result<()> {
        self.charge(text.len())?;
        output.push_str(text);
        Ok(())
    }

    pub(super) fn push_char(&self, output: &mut String, character: char) -> Result<()> {
        self.charge(character.len_utf8())?;
        output.push(character);
        Ok(())
    }

    pub(crate) fn clone_value(&self, value: &Value) -> Result<Value> {
        self.charge_clone(value)?;
        Ok(value.clone())
    }

    /// Charge what [`Self::clone_value`] charges, in the same order, without building the copy.
    pub(crate) fn charge_clone(&self, value: &Value) -> Result<()> {
        match value {
            Value::Str(text) | Value::Rtf(text, _) => self.charge(text.len()),
            Value::Nodes(nodes) => self.charge(nodes.len().saturating_mul(size_of::<NodeHandle>())),
            Value::Seq(items) => {
                self.charge(items.len().saturating_mul(size_of::<Value>()))?;
                items.iter().try_for_each(|item| self.charge_clone(item))
            }
            Value::Bool(_) | Value::Num(_) => Ok(()),
        }
    }

    pub(crate) fn string_value(
        &self,
        value: &Value,
        doc: &(impl Navigator + ?Sized),
    ) -> Result<String> {
        match self.string_cow(value, doc)? {
            Cow::Borrowed(text) => self.copy_string(text),
            Cow::Owned(text) => Ok(text),
        }
    }

    pub(crate) fn number(&self, value: &Value, doc: &(impl Navigator + ?Sized)) -> Result<f64> {
        self.number_metered(value, doc, None)
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn number_metered(
        &self,
        value: &Value,
        doc: &(impl Navigator + ?Sized),
        meter: Option<&dyn Fn(u64) -> Result<()>>,
    ) -> Result<f64> {
        match value {
            Value::Num(number) => Ok(*number),
            Value::Bool(boolean) => Ok(f64::from(*boolean)),
            Value::Seq(items) => items
                .first()
                .map_or(Ok(f64::NAN), |item| self.number_metered(item, doc, meter)),
            _ => {
                let text = self.string_cow_inner(value, doc, meter)?;
                if let Cow::Borrowed(borrowed) = &text
                    && !borrowed.is_empty()
                {
                    if let Some(meter) = meter {
                        meter(borrowed.len() as u64)?;
                    }
                    self.charge_work(borrowed.len())?;
                }
                Ok(string_to_number(text))
            }
        }
    }

    #[cfg(not(feature = "xslt"))]
    fn number_metered(
        &self,
        value: &Value,
        doc: &(impl Navigator + ?Sized),
        meter: Option<&dyn Fn(u64) -> Result<()>>,
    ) -> Result<f64> {
        match value {
            Value::Num(number) => Ok(*number),
            Value::Bool(boolean) => Ok(f64::from(*boolean)),
            Value::Seq(items) => items
                .first()
                .map_or(Ok(f64::NAN), |item| self.number_metered(item, doc, meter)),
            _ => Ok(string_to_number(self.string_cow_inner(value, doc, meter)?)),
        }
    }

    pub(crate) fn consume_string(
        &self,
        value: Value,
        doc: &(impl Navigator + ?Sized),
    ) -> Result<String> {
        match value {
            Value::Str(text) | Value::Rtf(text, _) => Ok(text),
            Value::Seq(items) => items
                .into_iter()
                .next()
                .map_or_else(|| Ok(String::new()), |item| self.consume_string(item, doc)),
            other => self.string_value(&other, doc),
        }
    }

    pub(crate) fn string_cow<'a>(
        &self,
        value: &'a Value,
        doc: &'a (impl Navigator + ?Sized),
    ) -> Result<Cow<'a, str>> {
        self.string_cow_inner(value, doc, None)
    }

    fn string_cow_inner<'a>(
        &self,
        value: &'a Value,
        doc: &'a (impl Navigator + ?Sized),
        meter: Option<&dyn Fn(u64) -> Result<()>>,
    ) -> Result<Cow<'a, str>> {
        match value {
            Value::Seq(items) => items.first().map_or(Ok(Cow::Borrowed("")), |first| {
                self.string_cow_inner(first, doc, meter)
            }),
            Value::Str(text) | Value::Rtf(text, _) => Ok(Cow::Borrowed(text)),
            Value::Bool(value) => Ok(Cow::Borrowed(if *value { "true" } else { "false" })),
            Value::Num(_) => {
                // Fixed-point f64 formatting has at most 327 bytes, including sign and point.
                // #[gamma::skip(literal.int_to_one, tag = "timeout", reason = "This mutation exceeds the test time limit.")]
                self.charge_with_meter(327, meter)?;
                Ok(Cow::Owned(value.to_string_value(doc)))
            }
            Value::Nodes(nodes) => nodes.first().map_or_else(
                || Ok(Cow::Borrowed("")),
                |&node| self.node_cow_inner(crate::dom::NodeRef::new(doc, node), meter),
            ),
        }
    }

    #[inline]
    fn charge_with_meter(
        &self,
        bytes: usize,
        meter: Option<&dyn Fn(u64) -> Result<()>>,
    ) -> Result<()> {
        if let Some(meter) = meter {
            meter(bytes as u64)?;
        }
        self.charge(bytes)
    }

    pub(crate) fn node_string(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Result<String> {
        match self.node_cow(node)? {
            Cow::Borrowed(text) => self.copy_string(text),
            Cow::Owned(text) => Ok(text),
        }
    }

    pub(crate) fn node_cow<'a>(
        &self,
        root: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
    ) -> Result<Cow<'a, str>> {
        self.node_cow_inner(root, None)
    }

    fn node_cow_inner<'a>(
        &self,
        root: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
        meter: Option<&dyn Fn(u64) -> Result<()>>,
    ) -> Result<Cow<'a, str>> {
        if !matches!(root.kind(), NodeKind::Element | NodeKind::Document) {
            let text = root.string_value();
            if let Cow::Owned(ref owned) = text {
                self.charge_with_meter(owned.len(), meter)?;
            }
            return Ok(text);
        }
        // Walk links instead of asking the navigator to allocate an entire subtree string.
        let mut output = Cow::Borrowed("");
        let mut next = root.first_child();
        while let Some(mut node) = next {
            self.charge_with_meter(size_of::<NodeHandle>(), meter)?;
            match node.kind() {
                NodeKind::Text | NodeKind::CData => {
                    let text = node.string_value();
                    if !text.is_empty() {
                        if output.is_empty() {
                            if let Cow::Owned(ref owned) = text {
                                self.charge_with_meter(owned.len(), meter)?;
                            }
                            output = text;
                        } else {
                            let mut owned = match output {
                                Cow::Borrowed(first) => {
                                    self.charge_with_meter(first.len(), meter)?;
                                    String::from(first)
                                }
                                Cow::Owned(owned) => owned,
                            };
                            self.charge_with_meter(text.len(), meter)?;
                            owned.push_str(&text);
                            output = Cow::Owned(owned);
                        }
                    }
                }
                NodeKind::Element => {
                    if let Some(child) = node.first_child() {
                        next = Some(child);
                        continue;
                    }
                }
                _ => {}
            }
            next = loop {
                if let Some(sibling) = node.next_sibling() {
                    break Some(sibling);
                }
                match node.parent() {
                    Some(parent) if parent != root => node = parent,
                    _ => {
                        break
                        // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "The selected expression is the absent Option value None (the quote state or traversal termination). Option::default() is None for every payload type, with no payload construction or side effects.")]
                        None;
                    }
                }
            };
        }
        Ok(output)
    }
}

#[cold]
#[inline(never)]
fn evaluation_depth_exceeded() -> Error {
    Error::depth_limit_exceeded(Position::START)
        .with_context("maximum XPath evaluation depth exceeded")
}

#[cold]
#[inline(never)]
fn operation_work_exceeded(context: &'static str) -> Error {
    Error::resource_limit(Position::START).with_context(context)
}

#[cold]
#[inline(never)]
fn work_exhausted() -> Error {
    Error::resource_limit(Position::START).with_context("signature transform budget exhausted")
}

#[cold]
#[inline(never)]
fn materialization_exceeded() -> Error {
    Error::resource_limit(Position::START).with_context("XPath materialization budget exceeded")
}

#[cfg(all(test, loom))]
mod loom_tests {
    use super::MaterializationBudget;
    use alloc::sync::Arc;
    use loom::sync::Arc as LoomArc;
    use loom::sync::atomic::{AtomicUsize, Ordering};
    use loom::thread;

    #[test]
    fn loom_budget_clones_share_one_materialization_allowance() {
        loom::model(|| {
            let budget = MaterializationBudget::new(1);
            let clone = budget.clone();
            let worker = thread::spawn(move || clone.charge(1).is_ok());
            let charged = budget.charge(1).is_ok();
            let other_charged = worker.join().expect("concurrent budget charge");
            assert_ne!(charged, other_charged);
            assert_eq!(budget.remaining(), 0);
        });
    }

    #[test]
    fn loom_budget_depth_guards_exclude_overlapping_evaluations_at_the_limit() {
        loom::model(|| {
            let budget = MaterializationBudget {
                evaluation_depth_limit: 1,
                ..MaterializationBudget::new(1)
            };
            let active = LoomArc::new(AtomicUsize::new(0));
            let clone = budget.clone();
            let other_active = LoomArc::clone(&active);
            let worker = thread::spawn(move || {
                if let Ok(_guard) = clone.enter_scoped_evaluation() {
                    assert_eq!(other_active.fetch_add(1, Ordering::SeqCst), 0);
                    assert_eq!(other_active.fetch_sub(1, Ordering::SeqCst), 1);
                }
            });
            if let Ok(_guard) = budget.enter_scoped_evaluation() {
                assert_eq!(active.fetch_add(1, Ordering::SeqCst), 0);
                assert_eq!(active.fetch_sub(1, Ordering::SeqCst), 1);
            }
            worker.join().expect("concurrent depth reservation");
            assert_eq!(budget.counters.evaluation_depth.get(), 0);
            assert!(budget.enter_scoped_evaluation().is_ok());
        });
    }

    #[test]
    fn loom_budget_overlapping_guards_release_the_exact_shared_counter() {
        loom::model(|| {
            let budget = MaterializationBudget {
                evaluation_depth_limit: 2,
                ..MaterializationBudget::new(1)
            };
            let clone = budget.clone();
            let (entered_tx, entered_rx) = loom::sync::mpsc::channel();
            let (release_tx, release_rx) = loom::sync::mpsc::channel();
            let worker = thread::spawn(move || {
                let guard = clone.enter_scoped_evaluation().expect("second depth slot");
                entered_tx.send(()).expect("waiting observer");
                release_rx.recv().expect("release guard");
                drop(guard);
            });
            let guard = budget.enter_scoped_evaluation().expect("first depth slot");
            entered_rx.recv().expect("both guards entered");
            assert_eq!(budget.counters.evaluation_depth.get(), 2);
            release_tx.send(()).expect("waiting guard");
            drop(guard);
            worker.join().expect("concurrent guard release");
            assert_eq!(budget.counters.evaluation_depth.get(), 0);
        });
    }

    #[test]
    fn loom_budget_clones_share_work_and_operation_allowances() {
        loom::model(|| {
            let work = Arc::new(crate::U64Cell::new(1));
            let operation = Arc::new(crate::U64Cell::new(1));
            let budget = MaterializationBudget {
                work_remaining: Some(Arc::clone(&work)),
                operation_work_remaining: Some(Arc::clone(&operation)),
                ..MaterializationBudget::new(1)
            };
            let clone = budget.clone();
            let worker = thread::spawn(move || clone.charge(1).is_ok());
            let charged = budget.charge(1).is_ok();
            let other_charged = worker.join().expect("concurrent work charge");
            assert_ne!(charged, other_charged);
            assert_eq!(budget.remaining(), 0);
            assert_eq!(work.get(), 0);
            assert_eq!(operation.get(), 0);
        });
    }
}

#[cfg(all(test, feature = "readwrite-dom", not(loom)))]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "valid test fixtures and expected resource errors"
    )]

    use super::MaterializationBudget;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{Context, Value, XPath};
    use alloc::borrow::Cow;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::mem;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn dec10_consuming_a_sequence_moves_its_first_string_without_a_copy_charge() {
        let document = Document::new().unwrap();
        let budget = MaterializationBudget::new(0);
        assert_eq!(
            budget
                .consume_string(
                    Value::Seq(vec![
                        Value::Str("first".into()),
                        Value::Str("second".into())
                    ]),
                    &document,
                )
                .unwrap(),
            "first"
        );
        assert_eq!(
            budget
                .consume_string(Value::Seq(vec![]), &document)
                .unwrap(),
            ""
        );
    }

    #[test]
    fn interrupted_campaign_empty_trailing_cdata_does_not_materialize_borrowed_text() {
        let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>a</r>",
        ))
        .unwrap();
        let element = doc.document_element_handle().unwrap().as_node();
        let empty = doc.create_cdata_handle("").unwrap();
        doc.append_child(element, empty);
        let root = doc.document_element().unwrap().as_node();
        assert_eq!(root.children().count(), 2);
        let budget = MaterializationBudget::new(2 * size_of::<crate::dom::NodeHandle>());
        let text = budget.node_cow(root).unwrap();
        assert!(matches!(text, Cow::Borrowed("a")));
        assert_eq!(budget.remaining(), 0);
    }

    #[test]
    fn interrupted_campaign_default_allowance_is_shared_and_exhausted_at_sixty_four_mib() {
        let budget = MaterializationBudget::default();
        let related = budget.clone();
        budget.charge(32 * 1024 * 1024).unwrap();
        related.charge(32 * 1024 * 1024).unwrap();
        assert_eq!(budget.remaining(), 0);
        assert_eq!(
            related.charge(1).unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit
        );
    }

    #[test]
    fn interrupted_campaign_numeric_conversion_selects_the_first_nested_item_and_charges_formatting()
     {
        let doc = Document::new().unwrap();
        let budget = MaterializationBudget::new(0);
        assert_eq!(
            budget
                .number(
                    &Value::Seq(vec![Value::Seq(vec![Value::Bool(true)]), Value::Num(9.0)]),
                    &doc,
                )
                .expect("numeric conversion borrows its first item"),
            1.0
        );
        assert!(budget.number(&Value::Seq(vec![]), &doc).unwrap().is_nan());
        for limit in [326, 327] {
            let budget = MaterializationBudget::new(limit);
            let value = Value::Num(-12.5);
            let result = budget.string_cow(&value, &doc);
            if limit == 327 {
                assert_eq!(result.unwrap(), "-12.5");
                assert_eq!(budget.remaining(), 0);
            } else {
                assert_eq!(
                    result.unwrap_err().category(),
                    crate::ErrorCategory::ResourceLimit
                );
            }
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_map_nodes_reserve_exactly_sixteen_entry_slots() {
        let allowance = (size_of::<(u8, u64)>() + size_of::<usize>()) * 16;
        for limit in [allowance - 1, allowance] {
            let budget = MaterializationBudget::new(limit);
            let result = budget.charge_map_entry::<u8, u64>();
            if limit == allowance {
                result.unwrap();
                assert_eq!(budget.remaining(), 0);
            } else {
                assert_eq!(
                    result.unwrap_err().category(),
                    crate::ErrorCategory::ResourceLimit
                );
            }
        }
    }

    #[test]
    fn interrupted_campaign_repeated_charges_accept_exact_work_allowances() {
        let signature_work = Arc::new(crate::U64Cell::new(6));
        let operation_work = Arc::new(crate::U64Cell::new(6));
        let budget = MaterializationBudget {
            work_remaining: Some(Arc::clone(&signature_work)),
            operation_work_remaining: Some(Arc::clone(&operation_work)),
            ..MaterializationBudget::new(6)
        };
        budget.charge_repeated(2, 3).expect("exact allowance");
        assert_eq!(
            (
                budget.remaining(),
                signature_work.get(),
                operation_work.get()
            ),
            (0, 0, 0)
        );
        budget.charge(1).expect_err("allowance remains exhausted");
    }

    #[test]
    fn interrupted_campaign_impossible_repetition_counts_fail_before_iterating() {
        for (bytes, count) in [(1, usize::MAX), (usize::MAX, 2)] {
            let budget = MaterializationBudget::new(0);
            let error = budget
                .charge_repeated(bytes, count)
                .expect_err("no allowance");
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert_eq!(budget.remaining(), 0);
        }
    }

    #[test]
    fn interrupted_campaign_failed_work_charge_exhausts_the_shared_meter() {
        let remaining = Arc::new(crate::U64Cell::new(1));
        let budget = MaterializationBudget {
            work_remaining: Some(Arc::clone(&remaining)),
            ..MaterializationBudget::new(8)
        };
        let related = budget.clone();
        let error = budget.charge_work(2).expect_err("insufficient work");
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
        assert_eq!(remaining.get(), 0);
        assert_eq!(budget.remaining(), 8);
        related.charge_work(1).expect_err("failed charge is sticky");
    }

    #[test]
    fn interrupted_campaign_joining_borrowed_tree_text_reports_copy_exhaustion() {
        let doc =
            Document::parse(StringEventReader::from_str("<r>abc<i/>def</r>")).expect("fixture");
        let root = doc.document_element_handle().expect("root").as_node();
        let budget = MaterializationBudget::new(3 * size_of::<crate::dom::NodeHandle>());
        let error = budget
            .node_string(crate::dom::NodeRef::new(&doc, root))
            .expect_err("the node visits leave no allowance to copy the first text");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(
            error.context(),
            Some("XPath materialization budget exceeded")
        );
    }

    #[test]
    fn debug_shows_the_remaining_allowance_and_depth() {
        let budget = MaterializationBudget::new(5);
        budget.charge(2).expect("within allowance");
        let text = format!("{budget:?}");
        assert!(
            text.starts_with(
                "MaterializationBudget { counters: MaterializationCounters { remaining: 3, evaluation_depth: 0 }"
            ),
            "{text}"
        );
        assert_eq!(
            text,
            "MaterializationBudget { counters: MaterializationCounters { remaining: 3, evaluation_depth: 0 }, work_remaining: None, operation_work_remaining: None, operation_work_context: \"XPath operation work limit exceeded\", evaluation_depth_limit: 64 }"
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn related_evaluations_share_allocations_and_restore_only_depth() {
        let budget = MaterializationBudget::new(3).with_evaluation_depth_limit(1);
        let related = budget.clone();
        let guard = budget.enter_evaluation().expect("first evaluation");
        assert!(related.enter_evaluation().is_err());
        assert_eq!(related.copy_string("ab").expect("shared allowance"), "ab");
        assert_eq!(budget.copy_string("c").expect("remaining allowance"), "c");
        related
            .copy_string("d")
            .expect_err("shared allowance exhausted");
        drop(budget);
        drop(guard);
        drop(related.enter_evaluation().expect("released depth"));
        related
            .copy_string("d")
            .expect_err("dropping a budget does not restore allowance");
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn sharing_during_a_scoped_evaluation_keeps_its_depth_and_allowance() {
        let budget = MaterializationBudget::new(3).with_evaluation_depth_limit(1);
        assert_eq!(budget.copy_string("a").expect("unshared allowance"), "a");
        let guard = budget.enter_scoped_evaluation().expect("first evaluation");
        let related = budget.clone();
        assert!(related.enter_evaluation().is_err());
        assert!(budget.enter_scoped_evaluation().is_err());
        assert_eq!(related.copy_string("b").expect("shared allowance"), "b");
        assert_eq!(budget.remaining(), 1);
        drop(guard);
        drop(related.enter_evaluation().expect("released depth"));
        drop(related.enter_scoped_evaluation().expect("released depth"));
        assert_eq!(budget.copy_string("c").expect("last allowance"), "c");
        related
            .copy_string("d")
            .expect_err("shared allowance exhausted");
    }

    #[test]
    fn sixty_four_nested_evaluations_enter_and_the_sixty_fifth_is_refused() {
        let budget = MaterializationBudget::new(0);
        let guards = (0..64)
            .map(|_| budget.enter_scoped_evaluation().expect("nested evaluation"))
            .collect::<vec::Vec<_>>();
        let error = budget
            .enter_scoped_evaluation()
            .err()
            .expect("the 65th nested evaluation exceeds the depth limit");
        assert_eq!(
            error.context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        drop(guards);
        drop(budget.enter_scoped_evaluation().expect("released depth"));
    }

    #[test]
    fn materialization_exhaustion_preserves_its_resource_category() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("fixture");
        let budget = MaterializationBudget::new(0);
        let context = Context::new().with_materialization_budget(&budget);
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        let error = XPath::compile("concat('a', 'b')")
            .expect("expression")
            .evaluate_with(node, &context)
            .expect_err("string allocation exceeds allowance");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(
            error
                .to_string()
                .contains("materialization budget exceeded")
        );
    }

    #[test]
    fn hosted_traversal_and_iteration_share_work_across_context_clones() {
        let doc = Document::parse(StringEventReader::from_str("<r><item/><item/><item/></r>"))
            .expect("fixture");
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        for expression in ["count(/r/item)", "count(for $x in 1 to 5 return $x)"] {
            let expression = XPath::compile(expression).expect("expression");
            let remaining = Arc::new(crate::U64Cell::new(100_000));
            let budget = MaterializationBudget::default()
                .with_operation_work_budget(Arc::clone(&remaining), "test operation work limit");
            let context = Context::new().with_materialization_budget(&budget);
            let expected = expression
                .evaluate_with(node, &context)
                .expect("initial evaluation");
            let cost = 100_000 - remaining.get();
            assert!(cost > 0);
            remaining.set(cost);
            let cloned = context.clone();
            assert_eq!(
                expression
                    .evaluate_with(node, &cloned)
                    .expect("exact remaining allowance"),
                expected
            );
            let error = expression
                .evaluate_with(node, &context)
                .expect_err("a new evaluation must not refill hosted work");
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert_eq!(error.context(), Some("test operation work limit"));
            assert_eq!(expression.evaluate(node).expect("standalone"), expected);
        }
    }

    fn build_equality_fixture(shape: &str) -> String {
        use alloc::format;
        use core::fmt::Write as _;

        let mut xml = String::from("<r>");
        for (tag, count) in [('a', 64), ('b', 8)] {
            for position in 0..count {
                let value = match shape {
                    "early" if position == 0 => String::from("match"),
                    "late" if position == count - 1 => String::from("match"),
                    "duplicates" => tag.to_string(),
                    "duplicate-match" if tag == 'b' || position == count - 1 => {
                        String::from("match")
                    }
                    "empty" => String::new(),
                    _ => format!("{tag}{position}"),
                };
                write!(xml, "<{tag}>{value}").expect("string write");
                if shape == "mixed"
                    || (shape == "tail-mixed" && tag == 'b' && position == count - 1)
                {
                    xml.push_str("<part>tail</part>");
                }
                write!(xml, "</{tag}>").expect("string write");
            }
        }
        xml.push_str("</r>");
        xml
    }

    #[test]
    fn indexed_equality_matches_scan_results_and_exact_budget_states() {
        use crate::dom::NodeRef;
        use alloc::format;

        for shape in [
            "early",
            "late",
            "none",
            "duplicates",
            "duplicate-match",
            "mixed",
            "tail-mixed",
            "empty",
        ] {
            let xml = build_equality_fixture(shape);
            let doc = Document::parse(StringEventReader::from_str(&xml)).expect("fixture");
            let root = doc.root().as_node();
            let left = XPath::compile("/r/a").expect("left");
            let right = XPath::compile("/r/b").expect("right");
            for limit in [
                0, 7, 8, 15, 16, 1024, 1031, 1200, 1207, 4607, 4608, 8192, 9215, 9216, 65536,
            ] {
                for work_limit in [
                    None,
                    Some(0),
                    Some(1201),
                    Some(4607),
                    Some(8192),
                    Some(65536),
                ] {
                    for operator in ["=", "!="] {
                        let scan = MaterializationBudget::new(limit);
                        let actual = MaterializationBudget::new(limit);
                        let scan_work = work_limit.map(|w| Arc::new(crate::U64Cell::new(w)));
                        let actual_work = work_limit.map(|w| Arc::new(crate::U64Cell::new(w)));
                        // Attach both meters even in builds without DSig.
                        let scan = MaterializationBudget {
                            work_remaining: scan_work.clone(),
                            ..scan
                        };
                        let actual = MaterializationBudget {
                            work_remaining: actual_work.clone(),
                            ..actual
                        };
                        let fast_path = !matches!(shape, "mixed" | "tail-mixed");
                        let expected = (|| {
                            let context = Context::new().with_materialization_budget(&scan);
                            let left = left.select_nodes_with(root, &context)?;
                            let right = right.select_nodes_with(root, &context)?;
                            for (row, &a) in left.iter().enumerate() {
                                scan.charge_work(1)?;
                                let a = scan.node_cow(NodeRef::new(&doc, a))?;
                                for &b in &right {
                                    if row == 0 || !fast_path {
                                        scan.charge_work(1)?;
                                    }
                                    let b = scan.node_cow(NodeRef::new(&doc, b))?;
                                    if (a == b) == (operator == "=") {
                                        return Ok(Value::Bool(true));
                                    }
                                }
                            }
                            crate::Result::Ok(Value::Bool(false))
                        })()
                        .map_err(|error| error.to_string());
                        let observed = XPath::compile(format!("/r/a {operator} /r/b"))
                            .expect("comparison")
                            .evaluate_with(
                                root,
                                &Context::new().with_materialization_budget(&actual),
                            )
                            .map_err(|error| error.to_string());
                        assert_eq!(
                            (
                                observed,
                                actual.remaining(),
                                actual_work.as_ref().map(|w| w.get()),
                            ),
                            (
                                expected,
                                scan.remaining(),
                                scan_work.as_ref().map(|w| w.get()),
                            ),
                            "{shape}, {operator}, materialization={limit}, work={work_limit:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn nodeset_comparisons_keep_existential_and_empty_set_semantics() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r><a>x</a><a>y</a><b>x</b><b>z</b></r>",
        ))
        .expect("valid XML");
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        for (expr, expected) in [
            ("/r/a = /r/b", true),
            ("/r/a != /r/b", true),
            ("/r/missing = /r/b", false),
            ("/r/missing != /r/b", false),
            ("/r/a = /r/missing", false),
            ("/r/a != /r/missing", false),
        ] {
            assert_eq!(
                XPath::compile(expr)
                    .expect("expression")
                    .evaluate(node)
                    .expect("comparison"),
                Value::Bool(expected)
            );
        }
    }

    #[test]
    fn early_equality_does_not_materialize_later_inner_nodes() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r><a>x</a><b>x</b><b>many<deep>more</deep>bytes</b></r>",
        ))
        .expect("valid XML");
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        let expression = XPath::compile("/r/a = /r/b").expect("expression");
        let budget = MaterializationBudget::new(2 * mem::size_of::<crate::dom::NodeHandle>());
        let context = Context::new().with_materialization_budget(&budget);
        assert_eq!(
            expression
                .evaluate_with(node, &context)
                .expect("early match"),
            Value::Bool(true)
        );
        assert!(budget.charge(1).is_err());
    }

    #[test]
    fn empty_inner_nodeset_keeps_outer_string_budget_order() {
        let doc =
            Document::parse(StringEventReader::from_str("<r><a>x</a></r>")).expect("valid XML");
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        for op in ["=", "!="] {
            let context =
                Context::new().with_materialization_budget(&MaterializationBudget::new(0));
            let outer = XPath::compile(format!("/r/a {op} /r/missing")).expect("expression");
            assert!(
                outer
                    .evaluate_with(node, &context)
                    .expect_err("outer text still charged")
                    .to_string()
                    .contains("materialization budget")
            );
            let inner = XPath::compile(format!("/r/missing {op} /r/a")).expect("expression");
            assert_eq!(
                inner
                    .evaluate_with(node, &context)
                    .expect("empty outer set"),
                Value::Bool(false)
            );
        }
    }

    #[test]
    fn boolean_path_shortcut_is_not_a_full_evaluation_error_oracle() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r><item><x ok='1'/></item><item><x/></item></r>",
        ))
        .expect("valid XML");
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        let expression = XPath::compile("/r/item/x[@ok or $missing]").expect("expression");
        expression
            .evaluate(node)
            .expect_err("full evaluation reaches the missing variable");
        assert!(
            expression
                .evaluate_boolean(node)
                .expect("shortcut skips late error")
        );
    }

    #[test]
    fn growth_is_checked_before_changing_the_destination() {
        let budget = MaterializationBudget::new(4);
        let mut output = String::new();
        budget.push_str(&mut output, "abc").expect("within limit");
        assert!(budget.push_str(&mut output, "de").is_err());
        assert_eq!(output, "abc");
        budget.push_char(&mut output, 'd').expect("exact limit");
        assert!(budget.push_char(&mut output, '\u{e9}').is_err());
        assert_eq!(output, "abcd");
    }

    #[test]
    fn concat_charges_joined_bytes_without_copying_borrowed_variables() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("valid XML");
        let expression = XPath::compile("concat($v, $v)").expect("valid expression");
        for (limit, succeeds) in [(7, false), (8, true)] {
            let budget = MaterializationBudget::new(limit);
            let context = Context::new()
                .with_variable("v", Value::Str(String::from("abcd")))
                .with_materialization_budget(&budget);
            let result = expression.evaluate_with(
                crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                &context,
            );
            if succeeds {
                assert_eq!(
                    result.expect("exact budget"),
                    Value::Str(String::from("abcdabcd"))
                );
            } else {
                assert!(
                    result
                        .expect_err("output budget exhausted")
                        .to_string()
                        .contains("materialization budget")
                );
            }
        }
    }

    #[test]
    fn successive_bindings_share_the_same_allowance() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("valid XML");
        let expression = XPath::compile("concat($v, $v)").expect("valid expression");
        let budget = MaterializationBudget::new(23);
        let context = Context::new()
            .with_variable("v", Value::Str(String::from("abcd")))
            .with_materialization_budget(&budget);
        let first = expression
            .evaluate_with(
                crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                &context,
            )
            .expect("first binding");
        let context = context.with_variable("v", first);
        assert!(
            expression
                .evaluate_with(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &context
                )
                .expect_err("shared allowance exhausted")
                .to_string()
                .contains("materialization budget")
        );
        let fresh = Context::new().with_variable("v", Value::Str(String::from("abcd")));
        assert_eq!(
            expression
                .evaluate_with(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &fresh
                )
                .expect("independent evaluation"),
            Value::Str(String::from("abcdabcd"))
        );
    }

    #[test]
    fn cloned_sequence_values_share_the_byte_meter() {
        let budget = MaterializationBudget::new(1);
        budget
            .clone_value(&Value::Str(String::from("ab")))
            .expect_err("string exceeds allowance");
        budget
            .clone_value(&Value::Rtf(String::from("ab"), None))
            .expect_err("fragment exceeds allowance");
        budget
            .clone_value(&Value::Seq(vec![Value::Str(String::from("ab"))]))
            .expect_err("sequence exceeds allowance");
        #[expect(
            clippy::redundant_clone,
            reason = "exercise depletion through a cloned meter"
        )]
        budget.clone().charge(1).expect("shared last byte");
        budget
            .charge(1)
            .expect_err("clone consumed shared allowance");
    }

    #[test]
    fn nested_sequence_coercion_uses_only_the_first_item_and_charges_its_text() {
        let doc = Document::new().expect("empty document");
        let budget = MaterializationBudget::new(2);
        let empty = Value::Seq(vec![]);
        assert!(
            budget
                .number(&empty, &doc)
                .expect("empty sequence")
                .is_nan()
        );
        assert_eq!(budget.string_value(&empty, &doc).expect("empty text"), "");
        assert_eq!(budget.remaining(), 2);
        let value = Value::Seq(vec![
            Value::Seq(vec![Value::Str(String::from("12"))]),
            Value::Str(String::from("ignored")),
        ]);
        assert_eq!(budget.number(&value, &doc).expect("first item"), 12.0);
        assert_eq!(budget.remaining(), 2);
        assert_eq!(
            budget.string_value(&value, &doc).expect("exact limit"),
            "12"
        );
        assert_eq!(budget.remaining(), 0);
        assert!(
            budget
                .string_value(&value, &doc)
                .expect_err("allowance consumed")
                .to_string()
                .contains("materialization budget")
        );
    }

    #[test]
    fn subtree_strings_are_bounded_and_keep_document_text_semantics() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r>a<!--ignored--><i>b</i><![CDATA[c]]></r>",
        ))
        .expect("valid XML");
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        MaterializationBudget::new(1)
            .node_string(crate::dom::NodeRef::new(&doc, root))
            .expect_err("tree string exceeds allowance");
        let text = MaterializationBudget::new(128)
            .node_string(crate::dom::NodeRef::new(&doc, root))
            .expect("bounded tree");
        assert_eq!(text, "abc");
        assert_eq!(text, crate::dom::LegacyNavigator::string_value(&doc, root));
    }

    #[test]
    fn conversions_and_expanding_functions_use_the_same_budget() {
        let doc = Document::parse(StringEventReader::from_str("<r><i>abc</i><i>def</i></r>"))
            .expect("valid XML");
        for source in [
            "string(/r)",
            "string-join(($v, $v), $v)",
            "translate($v, 'a', '\u{e9}')",
            "data(/r)",
            "$v cast as xs:string",
            "distinct-values(($v, $v))",
        ] {
            let context = Context::new()
                .with_variable("v", Value::Str(String::from("abc")))
                .with_materialization_budget(&MaterializationBudget::new(3));
            assert!(
                XPath::compile(source)
                    .expect("valid expression")
                    .evaluate_with(
                        crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                        &context
                    )
                    .expect_err(source)
                    .to_string()
                    .contains("materialization budget"),
                "{source}"
            );
        }
    }

    #[test]
    fn borrowed_string_conversions_preserve_owned_output_allowances() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("valid XML");
        for (source, expected, allowance) in [
            ("upper-case($v)", "ABC", 3),
            ("lower-case($v)", "abc", 9),
            ("substring($v, 1)", "abc", 3),
        ] {
            let expression = XPath::compile(source).expect("valid expression");
            for limit in [allowance - 1, allowance] {
                let budget = MaterializationBudget::new(limit);
                let context = Context::new()
                    .with_variable("v", Value::Str(String::from("abc")))
                    .with_materialization_budget(&budget);
                let result = expression.evaluate_with(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &context,
                );
                if limit == allowance {
                    assert_eq!(
                        result.expect(source),
                        Value::Str(String::from(expected)),
                        "{source}"
                    );
                    assert_eq!(budget.remaining(), 0);
                } else {
                    assert!(
                        result
                            .expect_err("output exceeds allowance")
                            .to_string()
                            .contains("materialization budget"),
                        "{source}"
                    );
                }
            }
        }
    }

    #[test]
    fn bounded_case_conversion_preserves_contextual_unicode_mapping() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("valid XML");
        let context = Context::new().with_variable("v", Value::Str(String::from("\u{39f}\u{3a3}")));
        assert_eq!(
            XPath::compile("lower-case($v)")
                .expect("valid expression")
                .evaluate_with(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &context
                )
                .expect("bounded conversion"),
            Value::Str(String::from("\u{3bf}\u{3c2}")),
        );
    }

    #[test]
    fn cor105_concurrent_charges_and_depth_guards_lose_no_updates() {
        let threads = 8usize;
        let per_thread = 1000usize;
        let total = threads * per_thread;
        let work_remaining = Arc::new(crate::U64Cell::new(total as u64));
        let operation_work = Arc::new(crate::U64Cell::new(total as u64));
        let budget = MaterializationBudget {
            work_remaining: Some(Arc::clone(&work_remaining)),
            operation_work_remaining: Some(Arc::clone(&operation_work)),
            ..MaterializationBudget::new(total)
        };
        thread::scope(|scope| {
            for _ in 0..threads {
                let b = budget.clone();
                scope.spawn(move || {
                    for _ in 0..per_thread {
                        let _guard = b.enter_scoped_evaluation().expect("depth headroom");
                        b.charge(1).expect("exact shared allowance");
                    }
                });
            }
        });
        assert_eq!(budget.remaining(), 0);
        assert_eq!(work_remaining.get(), 0);
        assert_eq!(operation_work.get(), 0);
        assert_eq!(budget.counters.evaluation_depth.get(), 0);
        assert!(budget.charge(1).is_err());
    }

    #[test]
    fn concurrent_clones_cannot_admit_more_than_the_shared_allowance() {
        let budget = MaterializationBudget::new(1_000);
        let start = Barrier::new(8);
        let admitted = thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    let clone = budget.clone();
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        (0..1_000).filter(|_| clone.charge(1).is_ok()).count()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("concurrent budget charges"))
                .sum::<usize>()
        });
        assert_eq!(admitted, 1_000);
        assert_eq!(budget.remaining(), 0);
    }

    #[test]
    fn concurrent_depth_guards_reject_at_the_limit_and_release_headroom() {
        let budget = MaterializationBudget {
            evaluation_depth_limit: 3,
            ..MaterializationBudget::new(1_000)
        };
        let phase = Barrier::new(8);
        let observations: Vec<_> = thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    let clone = budget.clone();
                    let phase = &phase;
                    scope.spawn(move || {
                        let guard = clone.enter_scoped_evaluation();
                        phase.wait();
                        let depth_at_limit = clone.counters.evaluation_depth.get();
                        phase.wait();
                        let extra_rejected = clone.enter_scoped_evaluation().is_err();
                        phase.wait();
                        let depth_after_reject = clone.counters.evaluation_depth.get();
                        phase.wait();
                        let admitted = guard.is_ok();
                        drop(guard);
                        (admitted, depth_at_limit, extra_rejected, depth_after_reject)
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("concurrent depth guards"))
                .collect()
        });
        assert_eq!(observations.iter().filter(|obs| obs.0).count(), 3);
        for &(_, depth_at_limit, extra_rejected, depth_after_reject) in &observations {
            assert_eq!(depth_at_limit, 3);
            assert!(extra_rejected);
            assert_eq!(depth_after_reject, 3);
        }
        assert_eq!(budget.counters.evaluation_depth.get(), 0);
        let _guard = budget.enter_scoped_evaluation().expect("released headroom");
        assert_eq!(budget.counters.evaluation_depth.get(), 1);
    }

    #[test]
    fn charge_repeated_replays_units_when_operation_work_is_tighter_than_batch() {
        let work = Arc::new(crate::U64Cell::new(100));
        let op_work = Arc::new(crate::U64Cell::new(5));
        let budget = MaterializationBudget {
            work_remaining: Some(Arc::clone(&work)),
            operation_work_remaining: Some(Arc::clone(&op_work)),
            operation_work_context: "op limit",
            ..MaterializationBudget::new(100)
        };
        let err = budget.charge_repeated(3, 3).unwrap_err();
        assert_eq!(err.context(), Some("op limit"));
        // Replaying unit-by-unit consumes the first unit (3 bytes) from every counter, then fails
        // on the second unit (op_work drops from 2 to 0, work/remaining stop at 97).
        // Calling self.charge(9) directly would leave remaining at 100 and work at 100!
        assert_eq!(budget.remaining(), 97);
        assert_eq!(work.get(), 97);
        assert_eq!(op_work.get(), 0);
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn number_metered_and_charge_with_meter_report_exact_units_and_propagate_errors() {
        use core::cell::RefCell;

        let doc = Document::new().unwrap();
        let budget = MaterializationBudget::new(1024);
        let recorded = RefCell::new(Vec::new());
        let meter = |units: u64| {
            recorded.borrow_mut().push(units);
            Ok(())
        };

        assert_eq!(
            budget
                .number_metered(&Value::Str("123".into()), &doc, Some(&meter))
                .unwrap(),
            123.0
        );
        assert_eq!(&*recorded.borrow(), &[3]);

        recorded.borrow_mut().clear();
        assert!(
            budget
                .number_metered(&Value::Str(String::new()), &doc, Some(&meter))
                .unwrap()
                .is_nan()
        );
        assert!(recorded.borrow().is_empty());

        // Borrowed-string meter error propagates instead of panicking.
        let failing = |_: u64| Err(crate::Error::resource_limit(crate::Position::START));
        assert_eq!(
            budget
                .number_metered(&Value::Str("42".into()), &doc, Some(&failing))
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );

        // Borrowed-string work budget error propagates instead of panicking.
        let tight_op = Arc::new(crate::U64Cell::new(1));
        let tight_budget = MaterializationBudget::new(1024)
            .with_operation_work_budget(tight_op, "number work limit");
        assert_eq!(
            tight_budget
                .number_metered(&Value::Str("42".into()), &doc, None)
                .unwrap_err()
                .context(),
            Some("number work limit")
        );

        // `charge_with_meter` reports exact byte counts (e.g. 327 for Value::Num formatting).
        recorded.borrow_mut().clear();
        let _ = budget
            .string_cow_inner(&Value::Num(1.0), &doc, Some(&meter))
            .unwrap();
        assert_eq!(&*recorded.borrow(), &[327]);
    }
}
