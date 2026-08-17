use super::Transform;
use crate::dom::{LegacyNavigator, Navigator, NavigatorExt, NodeHandle, NodeRef};
use crate::float_math::Float;
use crate::xpath::Value;
use crate::xslt::decimal_format::{
    apply_grouping_to_digit_runs_budgeted, format_number_list_budgeted,
    format_number_list_prepared_budgeted, format_number_value_budgeted,
    format_number_value_prepared_budgeted,
};
use crate::xslt::helpers::{NumberClass, default_number_match, number_class, same_number_class};
use crate::xslt::vars::Vars;
use crate::{Error, NodeKind, Position, Result};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

/// Dense tables may hold at most 4 slots per child edge. A larger factor wastes memory on
/// deep first children; a smaller one falls back to the slower sparse map sooner.
const DENSE_SIBLING_SPAN_FACTOR: usize = 4;

/// Cached `xsl:number` counting streams, all computed against one revision of the source arena.
///
/// Simple unprefixed element-name patterns are also stable over a source revision. Patterns
/// involving predicates, variables, keys, or external content retain the evaluator path.
#[derive(Default)]
pub(crate) struct NumberCache {
    /// The [`exemel::dom::Document::revision`] every entry below describes. A different one empties
    /// the cache.
    revision: u64,
    /// Per parent, the sibling position of each of its children, for `level="single"`.
    sibling: BTreeMap<NodeHandle, Arc<SiblingCounts>>,
    /// The document-order stream, for `level="any"`. One per arena, not per instruction: with no
    /// `count`/`from` the stream depends only on the tree.
    any: Option<Arc<AnyCounts>>,
    explicit_any: BTreeMap<NodeHandle, Arc<ExplicitAnyCounts>>,
    explicit_sibling: BTreeMap<(NodeHandle, NodeHandle), Arc<BTreeMap<NodeHandle, usize>>>,
}

struct ExplicitAnyCounts {
    at: Vec<Option<usize>>,
    total: usize,
}

fn stable_element_name(pattern: &str) -> Option<&str> {
    let mut bytes = pattern.bytes();
    if !matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return None;
    }
    Some(pattern)
}

fn element_named(node: NodeRef<'_, impl Navigator + ?Sized>, name: &str) -> bool {
    node.namespace_uri().is_none() && node.local_name() == Some(name)
}

/// A document-order counting stream for `xsl:number level="any"`.
///
/// This costs one map entry per node in the primary tree.
/// It answers every target in one walk instead of walking to each target in turn.
/// Only stylesheets that use `level="any"` pay this cost, once per arena revision.
struct AnyCounts {
    /// The running count of a node's own counting class, at that node.
    at: Vec<Option<usize>>,
}

/// Sibling positions stored densely only when descendant ordinals leave few holes.
enum SiblingCounts {
    Dense {
        first_ordinal: usize,
        at: Vec<Option<usize>>,
    },
    Sparse(BTreeMap<NodeHandle, usize>),
}

impl SiblingCounts {
    /// The positions of `parent`'s children, and the number of children visited.
    fn build(parent: NodeRef<'_, impl Navigator + ?Sized>) -> (Self, usize) {
        let bounds = parent
            .children()
            .fold(None::<(usize, usize, usize)>, |bounds, child| {
                let ordinal = child.position();
                match bounds {
                    Some((count, min, max)) => {
                        Some((count + 1, min.min(ordinal), max.max(ordinal)))
                    }
                    None => Some((1, ordinal, ordinal)),
                }
            });
        let Some((child_count, first_ordinal, last_ordinal)) = bounds else {
            return (Self::Sparse(BTreeMap::new()), 0);
        };
        let span = last_ordinal - first_ordinal + 1;
        // Summed across all cached parents, dense slots are bounded by this factor times the
        // document's child edges. A deep first child therefore switches to one sparse entry per
        // sibling instead of allocating every intervening descendant ordinal at each ancestor.
        let mut positions = if span <= child_count.saturating_mul(DENSE_SIBLING_SPAN_FACTOR) {
            Self::Dense {
                first_ordinal,
                at: vec![None; span],
            }
        } else {
            Self::Sparse(BTreeMap::new())
        };
        let mut running: BTreeMap<NumberClass, usize> = BTreeMap::new();
        for child in parent.children() {
            let n = running.entry(number_class(child)).or_insert(0);
            *n += 1;
            positions.insert(child, *n);
        }
        (positions, child_count)
    }

    fn insert(&mut self, node: NodeRef<'_, impl Navigator + ?Sized>, position: usize) {
        match self {
            Self::Dense { first_ordinal, at } => {
                at[node.position() - *first_ordinal] = Some(position);
            }
            Self::Sparse(at) => {
                at.insert(node.handle(), position);
            }
        }
    }

    fn get(&self, node: NodeRef<'_, impl Navigator + ?Sized>) -> Option<usize> {
        match self {
            Self::Dense { first_ordinal, at } => node
                .position()
                .checked_sub(*first_ordinal)
                .and_then(|index| at.get(index))
                .copied()
                .flatten(),
            Self::Sparse(at) => at.get(&node.handle()).copied(),
        }
    }

    #[cfg(test)]
    fn storage_slots(&self) -> usize {
        match self {
            Self::Dense { at, .. } => at.len(),
            Self::Sparse(at) => at.len(),
        }
    }
}

impl Transform<'_, '_> {
    pub(super) async fn number_value(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
    ) -> Result<String> {
        let sheet = self.sheet;
        let instruction = crate::dom::NodeRef::new(sheet.doc.as_ref(), instr);
        let explicit_value = if let super::Instr::Number { value: Some(value) } =
            sheet.classify_instr(instruction)
        {
            let evaluated = self
                .eval_static_value(node, &value.source, value.slot, vars, Some(instr))
                .await?;
            let value = self.materialization.number_metered(
                &evaluated,
                self.source(),
                self.work_meter
                    .map(|meter| meter as &dyn Fn(u64) -> Result<()>),
            )?;
            // XSLT 1.0 erratum E24 requires string(number), without formatting,
            // when recovering from a nonfinite value or a number below 0.5.
            if !value.is_finite() || value < 0.5 {
                return Ok(Value::Num(value).into_string(self.source()));
            }
            Some(Float::round(value))
        } else {
            None
        };
        // §7.7: the format attribute is an attribute value template.
        let format_attr = instruction.stylesheet_attribute("format").unwrap_or("1");
        let format = self
            .expand_avt(format_attr, node, vars, Some(instr))
            .await?;
        let format = format.as_str();
        let plan = self.sheet.prepared.number_formats.get(format);
        let budget = self.materialization.clone();
        let work_meter = self.work_meter;
        let render_list = |values: &[i64]| {
            plan.map_or_else(
                || format_number_list_budgeted(values, format, &budget, work_meter),
                |plan| format_number_list_prepared_budgeted(values, plan, &budget, work_meter),
            )
        };
        let grouping = self.number_grouping(instr, node, vars).await?;
        let group = |s: String| -> Result<String> {
            match grouping {
                Some((size, sep)) => {
                    apply_grouping_to_digit_runs_budgeted(&s, size, sep, &budget, work_meter)
                }
                None => Ok(s),
            }
        };
        if let Some(value) = explicit_value {
            let formatted = plan.map_or_else(
                || format_number_value_budgeted(value, format, &budget, work_meter),
                |plan| format_number_value_prepared_budgeted(value, plan, &budget, work_meter),
            )?;
            return group(formatted);
        }
        let count = instruction.stylesheet_attribute("count");
        let from = instruction.stylesheet_attribute("from");
        let formatted = match instruction.stylesheet_attribute("level").unwrap_or(
            // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "All three defaults select the same wildcard single-number branch; level is borrowed directly and is not an AVT or a budgeted copy.")]
            "single",
        ) {
            "multiple" => render_list(&self.multiple_numbers(instr, node, count, from).await?)?,
            "any" => {
                let n = i64::try_from(self.any_number(instr, node, count, from).await?).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Owned and composite workspaces cap node positions below u32::MAX; a document-order prefix count fits i64, so conversion cannot reach this fallback.")]
                    i64::MAX,
                );
                if n == 0 {
                    render_list(&[])?
                } else {
                    render_list(&[n])?
                }
            }
            _ => {
                let Some(n) = self.single_number(instr, node).await? else {
                    return Ok(String::new());
                };
                let n = i64::try_from(n).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Sibling counts are bounded by the workspace's below-u32::MAX node capacity, so conversion to i64 cannot fail.")]
                    i64::MAX,
                );
                render_list(&[n])?
            }
        };
        group(formatted)
    }

    async fn number_grouping(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
    ) -> Result<Option<(usize, char)>> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        let (Some(size), Some(sep)) = (
            instruction.stylesheet_attribute("grouping-size"),
            instruction.stylesheet_attribute("grouping-separator"),
        ) else {
            return Ok(None);
        };
        let size = self.expand_avt(size, node, vars, Some(instr)).await?;
        let sep = self.expand_avt(sep, node, vars, Some(instr)).await?;
        let Ok(size) = size.parse::<usize>() else {
            return Ok(None);
        };
        if size == 0 {
            return Ok(None);
        }
        let mut chars = sep.chars();
        let Some(separator) = chars.next().filter(|_| chars.next().is_none()) else {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:number grouping-separator must be a single character"));
        };
        Ok(Some((size, separator)))
    }

    /// `level="multiple"`: one number per ancestor-or-self matching `count`, bounded below
    /// by the nearest ancestor-or-self matching `from`, outermost first.
    pub(super) async fn multiple_numbers(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        count: Option<&str>,
        from: Option<&str>,
    ) -> Result<Vec<i64>> {
        let mut chain: Vec<NodeHandle> = Vec::new();
        let mut cur = Some(node);
        while let Some(n) = cur {
            if let Some(pat) = from
                && self
                    .number_pattern_matches(n, pat.into(), instr.into())
                    .await?
            {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A matching from-pattern terminates the ancestor numbering scan.")]
                break;
            }
            let counts = match count {
                Some(pat) => {
                    self.number_pattern_matches(n, pat.into(), instr.into())
                        .await?
                }
                None => same_number_class(
                    crate::dom::NodeRef::new(self.source(), n),
                    crate::dom::NodeRef::new(self.source(), node),
                ),
            };
            if counts {
                chain.push(n);
            }
            cur = self
                .source()
                .node(n)
                .expect("retained source position")
                .parent()
                .map(NodeRef::handle);
        }
        chain.reverse();
        let mut out = Vec::with_capacity(chain.len());
        for &target in &chain {
            out.push(
                // `from` bounds the ancestor chain above, not the sibling count at each level,
                // so it is deliberately not passed down here.
                i64::try_from(
                    self.sibling_position(instr, target, count, Option::<&str>::default())
                        .await?,
                )
                .unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Sibling counts are bounded by the owned/composite arena capacity below u32::MAX. Their usize-to-i64 conversion therefore always succeeds and this fallback cannot execute.")]
                    i64::MAX,
                ),
            );
        }
        Ok(out)
    }

    /// `level="any"`: count of `count`-matching nodes in document order up to `node`,
    /// restarting after the most recent node matching `from`.
    #[expect(
        clippy::too_many_lines,
        reason = "keep cached and direct paths together with their shared root and boundary rules"
    )]
    pub(super) async fn any_number(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        count: Option<&str>,
        from: Option<&str>,
    ) -> Result<usize> {
        let target = NodeRef::new(self.source(), node);
        let non_child = matches!(target.kind(), NodeKind::Attribute | NodeKind::Namespace);
        let root = target.ancestors().last().unwrap_or(target).handle();
        let primary = root == self.source().root_handle();
        // The default classes are an equivalence relation, so one walk that keeps a counter per
        // class answers every target — including this one, and every later one at this revision.
        if count.is_none() && from.is_none() && !non_child && primary {
            let counts = self.any_counts()?;
            let answer = counts
                .at
                .get(self.source().node_ordinal(node))
                .copied()
                .flatten()
                .expect(
                    "any_counts records every node under the primary root, including the target",
                );
            return Ok(answer);
        }
        if let Some(count_name) = count.and_then(stable_element_name)
            && from.is_none_or(|pattern| stable_element_name(pattern).is_some())
            && !non_child
            && primary
        {
            let from_name = from.and_then(stable_element_name);
            self.sync_number_cache();
            let cached = self
                .number_cache
                .borrow()
                .explicit_any
                .get(&instr)
                .map(Arc::clone);
            let stream = if let Some(stream) = cached {
                stream
            } else {
                let doc = self.source();
                let root = doc.root_handle();
                let mut at = Vec::new();
                let mut total = 0;
                let mut visited = 0usize;
                for n in doc
                    .node(root)
                    .expect("retained source position")
                    .descendants_and_self()
                {
                    visited += 1;
                    if element_named(n, count_name) {
                        total += 1;
                    }
                    let ordinal = n.position();
                    if ordinal >= at.len() {
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An extra trailing None merely reserves the next ordinal; each visited ordinal is assigned before lookup and no lookup returns that unused slot.")]
                        at.resize(ordinal + 1, None);
                    }
                    at[ordinal] = Some(total);
                    if from_name.is_some_and(|name| element_named(n, name)) {
                        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The usize default is exactly zero.")]
                        total = 0;
                    }
                }
                self.charge_work(u64::try_from(visited).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on supported targets, so this failed-conversion fallback is unreachable.")]
                    u64::MAX,
                ))?;
                let stream = Arc::new(ExplicitAnyCounts { at, total });
                self.number_cache
                    .borrow_mut()
                    .explicit_any
                    .insert(instr, Arc::clone(&stream));
                stream
            };
            return Ok(stream
                .at
                .get(self.source().node_ordinal(node))
                .copied()
                .flatten()
                .unwrap_or(stream.total));
        }
        let mut total = 0;
        // Walking lazily and stopping at the target keeps this linear in the target's document
        // position rather than in the size of the whole document.
        let mut nodes: Vec<_> = self
            .source()
            .node(root)
            .expect("retained source position")
            .descendants_and_self()
            .map(NodeRef::handle)
            .take_while(|&candidate| self.source().document_order(candidate, node).is_le())
            .collect();
        self.charge_work(u64::try_from(nodes.len()).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on supported targets, so this failed-conversion fallback is unreachable.")]
            u64::MAX,
        ))?;
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "For child targets the collected prefix already ends at the target; appending it again is never reached because the loop breaks at its first occurrence.")]
        if non_child {
            nodes.push(node);
        }
        for n in nodes {
            // Only a preceding node can establish the `from` boundary (§7.7).
            if n != node
                && let Some(pat) = from
                && self
                    .number_pattern_matches(n, pat.into(), instr.into())
                    .await?
            {
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The usize default is exactly zero.")]
                total = 0;
            } else {
                let counts = match count {
                    Some(pat) => {
                        self.number_pattern_matches(n, pat.into(), instr.into())
                            .await?
                    }
                    None => same_number_class(
                        crate::dom::NodeRef::new(self.source(), n),
                        crate::dom::NodeRef::new(self.source(), node),
                    ),
                };
                if counts {
                    total += 1;
                }
            }
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The document-order prefix ends at the child target; non-child targets are appended last, so stopping here equals natural exhaustion.")]
            if n == node {
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "The target is the final node in this prefix, so continuing or deleting the break simply exhausts the iterator.")]
                break;
            }
        }
        Ok(total)
    }

    /// One plus the number of preceding siblings of `target` that match `count`.
    /// Without `count`, count siblings that share `target`'s counting class.
    /// Restart the count after the last sibling matching `from`.
    #[expect(
        clippy::too_many_lines,
        reason = "Scoped mutation annotations keep generic counting and exact admission branches explicit"
    )]
    pub(super) async fn sibling_position(
        &mut self,
        instr: NodeHandle,
        target: NodeHandle,
        count: Option<&str>,
        from: Option<&str>,
    ) -> Result<usize> {
        if matches!(
            NodeRef::new(self.source(), target).kind(),
            NodeKind::Attribute | NodeKind::Namespace
        ) {
            return Ok(1);
        }
        let Some(parent) = self
            .source()
            .node(target)
            .expect("retained source position")
            .parent()
            .map(NodeRef::handle)
        else {
            return Ok(1);
        };
        // As in `any_number`, one pass over the children answers every child at once. A `target`
        // that is not a child at all (an attribute, whose parent's child list excludes it) is
        // absent from the stream and scores 0, exactly as the walk below would score it: no child
        // can share an attribute's counting class.
        if count.is_none() && from.is_none() {
            return Ok(self
                .sibling_counts(NodeRef::new(self.source(), parent))?
                .get(NodeRef::new(self.source(), target))
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Attributes, namespaces, and parentless nodes have returned already; sibling_counts records every remaining child, so this zero fallback is unreachable.")]
                .unwrap_or(0));
        }
        if let Some(count_name) = count.and_then(stable_element_name)
            && from.is_none_or(|pattern| stable_element_name(pattern).is_some())
            && crate::dom::NodeRef::new(self.source(), target).kind() == NodeKind::Element
        {
            let from_name = from.and_then(stable_element_name);
            self.sync_number_cache();
            let key = (instr, parent);
            let cached = self
                .number_cache
                .borrow()
                .explicit_sibling
                .get(&key)
                .map(Arc::clone);
            let stream = if let Some(stream) = cached {
                stream
            } else {
                let doc = self.source();
                let mut positions = BTreeMap::new();
                let mut total = 0;
                for child in doc
                    .node(parent)
                    .expect("retained source position")
                    .children()
                {
                    if from_name.is_some_and(|name| element_named(child, name)) {
                        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The usize default is exactly zero.")]
                        total = 0;
                    }
                    if element_named(child, count_name) {
                        total += 1;
                    }
                    positions.insert(child.handle(), total);
                }
                self.charge_work(u64::try_from(positions.len()).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on supported 32-bit and 64-bit targets, so this failed-conversion fallback is unreachable.")]
                    u64::MAX,
                ))?;
                let stream = Arc::new(positions);
                self.number_cache
                    .borrow_mut()
                    .explicit_sibling
                    .insert(key, Arc::clone(&stream));
                stream
            };
            return Ok(stream.get(&target).copied().unwrap_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This branch requires an element with a parent; every such child is inserted into positions, and detached elements return before this branch.")]
                0,
            ));
        }
        let mut total = 0usize;
        // Siblings after the target cannot affect its position, so the walk stops there; without
        // the break this is quadratic in the sibling count.
        let siblings: Vec<_> = self
            .source()
            .node(parent)
            .expect("retained source position")
            .children()
            .map(NodeRef::handle)
            .collect();
        self.charge_work(u64::try_from(siblings.len()).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on supported 32-bit and 64-bit targets, so this failed-conversion fallback is unreachable.")]
            u64::MAX,
        ))?;
        for sibling in siblings {
            if let Some(pat) = from
                && self
                    .number_pattern_matches(sibling, pat.into(), instr.into())
                    .await?
            {
                total =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The default usize value is exactly zero.")]
                    0;
            }
            let counts = match count {
                Some(pat) => {
                    self.number_pattern_matches(sibling, pat.into(), instr.into())
                        .await?
                }
                None => same_number_class(
                    crate::dom::NodeRef::new(self.source(), sibling),
                    crate::dom::NodeRef::new(self.source(), target),
                ),
            };
            if counts {
                total += 1;
            }
            if sibling == target {
                break;
            }
        }
        Ok(total)
    }

    /// The sibling-position stream for `parent`'s children under the default counting classes.
    /// This gives each child's position among preceding siblings that share its class.
    /// One pass computes the positions. Every other child numbered at this revision reuses them.
    fn sibling_counts(
        &self,
        parent: crate::dom::NodeRef<'_, super::workspace::Workspace<'_>>,
    ) -> Result<Arc<SiblingCounts>> {
        self.sync_number_cache();
        let cached = self
            .number_cache
            .borrow()
            .sibling
            .get(&parent.handle())
            .map(Arc::clone);
        if let Some(hit) = cached {
            return Ok(hit);
        }
        let (stream, visited) = SiblingCounts::build(parent);
        self.charge_work(u64::try_from(visited).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
            u64::MAX,
        ))?;
        let stream = Arc::new(stream);
        self.number_cache
            .borrow_mut()
            .sibling
            .insert(parent.handle(), Arc::clone(&stream));
        Ok(stream)
    }

    /// The document-order counting stream for `level="any"` under the default counting classes,
    /// built on first use at each revision.
    fn any_counts(&self) -> Result<Arc<AnyCounts>> {
        self.sync_number_cache();
        let cached = self.number_cache.borrow().any.as_ref().map(Arc::clone);
        if let Some(hit) = cached {
            return Ok(hit);
        }
        let doc = self.source();
        let root = doc.root_handle();
        let mut totals: BTreeMap<NumberClass, usize> = BTreeMap::new();
        let mut at = Vec::new();
        let mut visited = 0usize;
        for n in doc
            .node(root)
            .expect("retained source position")
            .descendants_and_self()
        {
            visited += 1;
            let total = totals.entry(number_class(n)).or_insert(0);
            *total += 1;
            let ordinal = n.position();
            if ordinal >= at.len() {
                at.resize(
                    ordinal +
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Growing to ordinal+2 rather than ordinal+1 retains at most one unused trailing None. Every visited ordinal is initialized before reads and only valid target ordinals are queried, preserving counts, charges and errors.")]
                    1,
                    None,
                );
            }
            at[ordinal] = Some(*total);
        }
        self.charge_work(u64::try_from(visited).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
            u64::MAX,
        ))?;
        let counts = Arc::new(AnyCounts { at });
        self.number_cache.borrow_mut().any = Some(Arc::clone(&counts));
        Ok(counts)
    }

    /// Append a document to the workspace as a detached tree.
    pub(super) fn append_detached_document(
        &mut self,
        document: &crate::dom::Document,
    ) -> Result<NodeHandle> {
        let before = self.workspace.revision();
        let root = self.workspace.append_document(document)?;
        self.keep_number_cache_across_append(before);
        Ok(root)
    }

    /// Append a result-tree fragment to the workspace as a detached tree.
    pub(super) fn append_detached_fragment(
        &mut self,
        ops: &[crate::xslt::result::RtfOp],
    ) -> Result<NodeHandle> {
        let before = self.workspace.revision();
        let root = self.workspace.append_fragment(ops)?;
        self.keep_number_cache_across_append(before);
        self.unindexed_fragments.insert(root);
        let raw_indices = crate::xslt::rtf_replay::raw_text_element_indices(ops);
        if !raw_indices.is_empty() {
            let mut cursor = 0usize;
            for (elem_idx, elem) in crate::dom::NodeRef::new(self.workspace.as_navigator(), root)
                .descendants()
                .filter(|n| {
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "NodeRef::descendants yields only strict descendants strictly below root, never root itself, so n.handle() != root is always true.")]
                    n.handle() != root && n.kind() == crate::NodeKind::Element
                })
                .enumerate()
            {
                if elem_idx == raw_indices[cursor] {
                    self.rtf_doe_nodes.insert(elem.handle());
                    cursor += 1;
                    if cursor == raw_indices.len() {
                        break;
                    }
                }
            }
        }
        Ok(root)
    }

    /// Keep the counting streams that were current before an append of a detached tree.
    /// Such an append changes no tree the streams describe, so they stay valid.
    fn keep_number_cache_across_append(&self, before: u64) {
        let mut cache = self.number_cache.borrow_mut();
        if cache.revision == before {
            cache.revision = self.source().revision();
        }
    }

    /// Drop every cached counting stream that describes an older revision of the source arena.
    fn sync_number_cache(&self) {
        let revision = self.source().revision();
        let mut cache = self.number_cache.borrow_mut();
        if cache.revision != revision {
            cache.revision = revision;
            cache.sibling.clear();
            cache.any = None;
            cache.explicit_any.clear();
            cache.explicit_sibling.clear();
        }
    }

    pub(super) async fn single_number(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
    ) -> Result<Option<usize>> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        let count = instruction.stylesheet_attribute("count");
        let from = instruction.stylesheet_attribute("from");
        if self
            .number_pattern_matches(node, count, instr.into())
            .await?
        {
            return Ok(Some(self.sibling_position(instr, node, count, None).await?));
        }
        let ancestors: Vec<_> = self
            .source()
            .node(node)
            .expect("retained source position")
            .ancestors()
            .map(NodeRef::handle)
            .collect();
        for ancestor in ancestors {
            if let Some(pattern) = from
                && self
                    .number_pattern_matches(ancestor, pattern.into(), instr.into())
                    .await?
            {
                return Ok(None);
            }
            if self
                .number_pattern_matches(ancestor, count, instr.into())
                .await?
            {
                return Ok(Some(
                    self.sibling_position(instr, ancestor, count, None).await?,
                ));
            }
        }
        Ok(None)
    }

    async fn number_pattern_matches(
        &mut self,
        node: NodeHandle,
        pattern: Option<&str>,
        owner: Option<NodeHandle>,
    ) -> Result<bool> {
        let Some(pattern) = pattern else {
            return Ok(default_number_match(crate::dom::NodeRef::new(
                self.source(),
                node,
            )));
        };
        if let Some(name) = stable_element_name(pattern) {
            return Ok(element_named(
                crate::dom::NodeRef::new(self.source(), node),
                name,
            ));
        }
        // The count/from patterns may use key() (§12.2), so route through the key-aware evaluator.
        Ok(self
            .eval_pattern_with_keys(pattern, owner)
            .await?
            .contains(&node))
    }

    #[cfg(test)]
    pub(super) fn test_number_cache_state(&self) -> (u64, usize, bool) {
        let cache = self.number_cache.borrow();
        (cache.revision, cache.sibling.len(), cache.any.is_some())
    }

    #[cfg(test)]
    pub(super) fn test_force_number_cache_revision(&self, revision: u64) {
        self.number_cache.borrow_mut().revision = revision;
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::panic,
        clippy::unwrap_used,
        reason = "tests assert the expected cache representation and fixture nodes"
    )]

    use super::{DENSE_SIBLING_SPAN_FACTOR, SiblingCounts, element_named, stable_element_name};
    use crate::dom::{Document, NodeRef};
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;

    #[test]
    fn interrupted_campaign_numbering_cache_admits_only_safe_names_and_bounded_dense_spans() {
        for name in ["", "1a", ":a", "a:b", "é"] {
            assert_eq!(stable_element_name(name), None, "{name}");
        }
        for name in ["a", "_a", "a-b.a_b"] {
            assert_eq!(stable_element_name(name), Some(name));
        }
        let names = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p'><a/><p:a/></r>",
        ))
        .unwrap();
        let root = names.document_element_handle().unwrap().as_node();
        let mut children = names.cursor_children(root);
        assert!(element_named(
            NodeRef::new(&names, children.next().unwrap()),
            "a"
        ));
        assert!(!element_named(
            NodeRef::new(&names, children.next().unwrap()),
            "a"
        ));

        for (descendants, slots) in [(0, 2), (6, 8), (7, 2)] {
            let xml = format!("<r><a>{}</a><a/></r>", "<x/>".repeat(descendants));
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let root = document.document_element_handle().unwrap().as_node();
            let children: Vec<_> = document.cursor_children(root).collect();
            let (counts, visited) = SiblingCounts::build(NodeRef::new(&document, root));
            assert_eq!(visited, 2);
            assert_eq!(counts.storage_slots(), slots, "{descendants} descendants");
            assert_eq!(counts.get(NodeRef::new(&document, children[0])), Some(1));
            assert_eq!(counts.get(NodeRef::new(&document, children[1])), Some(2));
            let (empty, visited) = SiblingCounts::build(NodeRef::new(&document, children[1]));
            assert_eq!(visited, 0);
            assert_eq!(empty.storage_slots(), 0);
        }
    }

    #[test]
    fn nested_first_child_sibling_storage_stays_linear() {
        const DEPTH: usize = 128;
        let mut xml = String::from("<root>");
        for _ in 0..DEPTH {
            xml.push_str("<branch>");
        }
        xml.push_str("<leaf/>");
        for _ in 0..DEPTH {
            xml.push_str("<tail/><tail/></branch>");
        }
        xml.push_str("</root>");

        let doc = Document::parse(StringEventReader::from_str(&xml))
            .expect("adversarial XML should parse");
        let root = doc
            .cursor_children(doc.root_handle().as_node())
            .next()
            .expect("parsed document should have a root element");
        let mut parent = doc
            .cursor_children(root)
            .next()
            .expect("root element should contain the outer branch");
        let mut stored_slots = 0;
        for _ in 0..DEPTH {
            let children: Vec<_> = doc.cursor_children(parent).collect();
            assert_eq!(children.len(), 3);
            let (counts, _) = SiblingCounts::build(crate::dom::NodeRef::new(&doc, parent));
            assert_eq!(counts.get(NodeRef::new(&doc, children[0])), Some(1));
            assert_eq!(counts.get(NodeRef::new(&doc, children[1])), Some(1));
            assert_eq!(counts.get(NodeRef::new(&doc, children[2])), Some(2));
            stored_slots += counts.storage_slots();
            parent = children[0];
        }
        assert!(stored_slots <= DEPTH * 3 * DENSE_SIBLING_SPAN_FACTOR);
    }

    // coverage:off -- The panic verifies an impossible representation for contiguous child ordinals.
    #[test]
    fn sibling_count_storage_preserves_dense_and_sparse_positions() {
        let dense =
            Document::parse(StringEventReader::from_str("<root><a/><b/><a/></root>")).unwrap();
        let root = dense
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children: Vec<_> = dense.cursor_children(root).collect();
        let (counts, visited) = SiblingCounts::build(crate::dom::NodeRef::new(&dense, root));
        assert_eq!(visited, 3);
        match &counts {
            SiblingCounts::Dense { first_ordinal, at } => {
                assert_eq!(*first_ordinal, dense.node_ordinal(children[0]));
                assert_eq!(at.len(), 3);
                assert_eq!(at, &[Some(1), Some(1), Some(2)]);
            }
            SiblingCounts::Sparse(_) => panic!("contiguous children should use dense storage"),
        }
        assert_eq!(counts.get(NodeRef::new(&dense, children[0])), Some(1));
        assert_eq!(counts.get(NodeRef::new(&dense, children[1])), Some(1));
        assert_eq!(counts.get(NodeRef::new(&dense, children[2])), Some(2));

        let empty = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let (empty_counts, _) = SiblingCounts::build(crate::dom::NodeRef::new(
            &empty,
            empty
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
        ));
        assert!(matches!(
            empty_counts,
            SiblingCounts::Sparse(ref entries) if entries.is_empty()
        ));

        let sparse = Document::parse(StringEventReader::from_str("<root><first><a><b><c><d><e><f><g><h><leaf/></h></g></f></e></d></c></b></a></first><second/></root>"))
        .unwrap();
        let root = sparse
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children: Vec<_> = sparse.cursor_children(root).collect();
        let (sparse_counts, _) = SiblingCounts::build(crate::dom::NodeRef::new(&sparse, root));
        assert!(matches!(
            sparse_counts,
            SiblingCounts::Sparse(ref entries) if entries.len() == 2
        ));
        assert_eq!(
            sparse_counts.get(NodeRef::new(&sparse, children[0])),
            Some(1)
        );
        assert_eq!(
            sparse_counts.get(NodeRef::new(&sparse, children[1])),
            Some(1)
        );
    }
    // coverage:on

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
    fn default_number_format_charges_more_than_empty_format() {
        use crate::xslt::TransformationOptions;
        use crate::xslt::document_exchange::SharedExchange;
        use crate::xslt::transform::Workspace;
        use crate::xslt::vars::Vars;
        use alloc::collections::BTreeMap;

        let fmt_sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/">
                    <xsl:number value="1"/>
                    <xsl:number value="1" format=""/>
                </xsl:template>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        let numbers: Vec<_> = fmt_sheet
            .doc
            .root()
            .descendants()
            .filter(|n| n.local_name() == Some("number"))
            .map(crate::dom::NodeRef::handle)
            .collect();
        let options = TransformationOptions::new().without_work_limit();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc.root_handle().as_node();
        let mut tx = poll_ready(fmt_sheet.prepare_transform(
            Workspace::Owned(doc),
            &options,
            BTreeMap::new(),
            SharedExchange::default(),
        ))
        .unwrap();
        let before_default = tx.materialization.remaining();
        assert_eq!(
            poll_ready(tx.number_value(numbers[0], root, &Vars::new())).unwrap(),
            "1"
        );
        let default_used = before_default - tx.materialization.remaining();
        let before_empty = tx.materialization.remaining();
        assert_eq!(
            poll_ready(tx.number_value(numbers[1], root, &Vars::new())).unwrap(),
            "1"
        );
        let empty_used = before_empty - tx.materialization.remaining();
        assert!(default_used > empty_used);
    }

    #[test]
    fn number_level_multiple_and_any_propagate_render_work_errors() {
        use crate::xslt::TransformationOptions;
        use crate::xslt::document_exchange::SharedExchange;
        use crate::xslt::transform::Workspace;
        use crate::xslt::vars::Vars;
        use crate::{Error, Position, Result};
        use alloc::collections::BTreeMap;
        use core::sync::atomic::{AtomicUsize, Ordering};

        let level_sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="item">
                    <xsl:number level="multiple" count="item" format="{@f}"/>
                    <xsl:number level="any" count="missing" format="{@f}"/>
                    <xsl:number level="any" count="item" format="{@f}"/>
                </xsl:template>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        let level_instrs: Vec<_> = level_sheet
            .doc
            .root()
            .descendants()
            .filter(|n| n.local_name() == Some("number"))
            .map(crate::dom::NodeRef::handle)
            .collect();
        for instr in level_instrs {
            let mut saw_err = false;
            for fail_at in 1..=25 {
                let armed = core::sync::atomic::AtomicBool::new(false);
                let calls = AtomicUsize::new(0);
                let meter = |_units: u64| -> Result<()> {
                    if !armed.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    if calls.fetch_add(1, Ordering::Relaxed) + 1 >= fail_at {
                        Err(Error::resource_limit(Position::START).with_context("meter-fail"))
                    } else {
                        Ok(())
                    }
                };
                let doc = Document::parse(StringEventReader::from_str(r#"<r><item f="1-1"/></r>"#))
                    .unwrap();
                let item = doc
                    .root()
                    .as_node()
                    .descendants()
                    .find(|n| n.local_name() == Some("item"))
                    .unwrap()
                    .handle();
                let opts = TransformationOptions::new().with_work_meter(&meter);
                let mut tx = poll_ready(level_sheet.prepare_transform(
                    Workspace::Owned(doc),
                    &opts,
                    BTreeMap::new(),
                    SharedExchange::default(),
                ))
                .unwrap();
                armed.store(true, Ordering::Relaxed);
                match poll_ready(tx.number_value(instr, item, &Vars::new())) {
                    Err(err) => {
                        assert_eq!(err.context(), Some("meter-fail"));
                        saw_err = true;
                    }
                    Ok(_) => break,
                }
            }
            assert!(saw_err);
        }
    }

    #[test]
    fn detached_fragment_with_trailing_element_after_doe_text_stops_at_raw_indices_end() {
        use crate::xslt::test_collected::CollectTransform;
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:output method="xml" omit-xml-declaration="yes"/>
                <xsl:template match="/">
                    <xsl:variable name="v"><xsl:text disable-output-escaping="yes">raw</xsl:text><after/></xsl:variable>
                    <out><xsl:copy-of select="$v"/></out>
                </xsl:template>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        assert_eq!(
            sheet.collect_transform(&doc).unwrap().output(),
            "<out>raw<after></after></out>"
        );
    }
}
