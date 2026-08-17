//! Substitution-group, model-group, attribute-group, and type-cycle checks.

use super::*;
use crate::xsd::validate::substitution_index::SubstitutionIndex;
use alloc::vec;
use core::iter;

/// A substitution group may not be cyclic: an element may not, through the chain of
/// `substitutionGroup` heads, substitute for itself (XSD; XSTS suntest/xsd009, xsd010).
///
/// The walk is over *expanded* names. The flat `ctx.elements` table is keyed by local name, so two
/// elements named `e` in different namespaces alias each other there — and `bar:e` declaring
/// `substitutionGroup="foo:e"` would look like a self-cycle (XSTS `Element_w3c/elemZ022a`). A head
/// whose namespace this compile did not load is absent from the index and contributes no edge.
pub(super) fn check_substitution_group_cycles(ctx: &Ctx) {
    let mut index: BTreeMap<(Option<CompactString>, CompactString), (usize, NodeHandle)> =
        BTreeMap::new();
    for (idx, doc) in ctx.docs.iter().map(Box::as_ref).enumerate() {
        let Some(root) = doc.root().child_elements().next() else {
            continue;
        };
        let ns = ctx.effective_ns(idx);
        for c in xsd_children(root.as_node()) {
            if is_xsd(c, "element")
                && let Some(name) = attr(c, "name")
            {
                index
                    .entry((ns.clone(), CompactString::from(name.trim())))
                    .or_insert_with(|| (idx, c.handle()));
            }
        }
    }
    let entries: Vec<_> = index.iter().collect();
    let cyclic = cyclic_nodes(entries.len(), |node, targets| {
        let &(idx, handle) = entries[node].1;
        let element = NodeRef::new(ctx.doc(idx), handle);
        let Some(sg) = attr(element, "substitutionGroup") else {
            return;
        };
        for head in sg.split_whitespace() {
            let expanded = (
                resolve_ref_namespace(element, head),
                CompactString::from(local_ref(head)),
            );
            if let Ok(target) = entries.binary_search_by(|(key, _)| (*key).cmp(&expanded)) {
                targets.push(target);
            }
        }
    });
    for ((name, _), _) in entries.iter().zip(cyclic).filter(|(_, cyclic)| *cyclic) {
        ctx.error(format!("cyclic substitution group at element {:?}", name.1));
    }
}

/// The entries of one list of base element names that a derived element may substitute for, by local
/// name through its `substitutionGroup` chain. Used by the derivation checks, which are already
/// local-name scoped; cycle detection uses [`check_substitution_group_cycles`] instead, which
/// compares expanded names.
///
/// With a substitution forest, a query is a few binary searches over the base names' intervals.
/// Without one, a query walks the element's memoized ancestry or the base names, whichever is
/// shorter, and charges that walk.
pub(super) struct BaseHeads<'a> {
    counts: BTreeMap<&'a str, usize>,
    forest: bool,
    /// The forest interval of each base entry, sorted by start.
    intervals: Vec<(usize, usize, &'a str)>,
    /// The largest interval end among `intervals[..=i]`.
    reach: Vec<usize>,
    ends: Vec<usize>,
}

impl<'a> BaseHeads<'a> {
    pub(super) fn new(ctx: &Ctx, names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut counts: BTreeMap<&'a str, usize> = BTreeMap::new();
        for name in names {
            *counts.entry(name).or_default() += 1;
        }
        let forest = ctx
            .substitution_forest
            .get_or_init(|| substitution_forest(ctx));
        let mut intervals = Vec::new();
        if let Some(forest) = forest {
            for (&name, &count) in &counts {
                if let Some((start, end)) = forest.interval(name) {
                    intervals.extend(iter::repeat_n((start, end, name), count));
                }
            }
        }
        intervals.sort_unstable();
        let reach = intervals
            .iter()
            .scan(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every forest interval has end > start >= 0, so its end is at least one; the first max replaces either zero or one with the same end before any reach value is emitted")]
                0,
                |max, &(_, end, _)| {
                    *max = end.max(*max);
                    Some(*max)
                },
            )
            .collect();
        let mut ends: Vec<usize> = intervals.iter().map(|&(_, end, _)| end).collect();
        ends.sort_unstable();
        Self {
            counts,
            forest: forest.is_some(),
            intervals,
            reach,
            ends,
        }
    }

    /// How many base entries `name` itself occupies.
    pub(super) fn own(&self, name: &str) -> usize {
        self.counts.get(name).copied().unwrap_or(0)
    }

    /// How many base entries other than `name` itself `name` may substitute for, and one of them.
    pub(super) fn substituted(&self, ctx: &Ctx, name: &str) -> (usize, Option<&'a str>) {
        if self.forest {
            let Some((position, _)) = ctx
                .substitution_forest
                .get()
                .and_then(Option::as_ref)
                .and_then(|forest| forest.interval(name))
            else {
                return (0, None);
            };
            let opened = self
                .intervals
                .partition_point(|&(start, _, _)| start <= position);
            let closed = self.ends.partition_point(|&end| end <= position);
            let count = opened - closed - self.own(name);
            let first = (count > 0).then(|| {
                let outermost = self.reach[..opened].partition_point(
                    // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Any substituted head is a strict ancestor and raises its prefix reach above position; equality in an ended prefix can only precede the queried root itself, when count is zero and this closure is not called")]
                    |&end| end <= position,
                );
                self.intervals[outermost].2
            });
            return (count, first);
        }
        let ancestry = substitution_ancestry(ctx, name);
        let mut count = 0;
        let mut first = None;
        let mut tally = |head: &'a str, entries: usize| {
            if head != name {
                count += entries;
                first.get_or_insert(head);
            }
        };
        if
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "At equal lengths both branches charge the identical count and intersect the same sorted head sets, producing identical sums and first matching head")]
        ancestry.len() < self.counts.len() {
            if !ctx.charge_expansions(ancestry.len()) {
                return (0, None);
            }
            for head in ancestry.iter() {
                if let Some((&head, &entries)) = self.counts.get_key_value(head.as_str()) {
                    tally(head, entries);
                }
            }
        } else {
            if !ctx.charge_expansions(self.counts.len()) {
                return (0, None);
            }
            for (&head, &entries) in &self.counts {
                if ancestry.contains(head) {
                    tally(head, entries);
                }
            }
        }
        (count, first)
    }
}

#[cfg(test)]
std::thread_local! {
    /// How many `substitutionGroup` attributes [`substitution_heads`] has read on this thread.
    static SUBSTITUTION_HEAD_READS: Cell<usize> = const { Cell::new(0) };
}

/// The `substitutionGroup` attribute of the top-level element at `(idx, node)`.
fn substitution_heads(ctx: &Ctx, (idx, node): Loc) -> Option<CompactString> {
    #[cfg(test)]
    SUBSTITUTION_HEAD_READS.with(|reads| reads.set(reads.get().saturating_add(1)));
    attr(
        NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
        "substitutionGroup",
    )
}

/// An interval index over the local-name `substitutionGroup` graph, charging one expansion per head
/// reference. `None` when the graph is not a forest (a member with several heads, or a cycle).
fn substitution_forest(ctx: &Ctx) -> Option<SubstitutionIndex> {
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, &loc) in &ctx.elements {
        let Some(sg) = substitution_heads(ctx, loc) else {
            continue;
        };
        for head in sg.split_whitespace() {
            if !ctx.charge_expansions(1) {
                return None;
            }
            groups
                .entry(local_ref(head).to_string())
                .or_default()
                .insert(name.to_string());
        }
    }
    SubstitutionIndex::new(&groups)
}

/// Every head the element `name` reaches through its `substitutionGroup` chain, by local name.
///
/// Each element's ancestry is walked once per schema and memoized, charging one expansion per head
/// reference followed. An exhausted budget leaves a partial ancestry; the compile then fails with a
/// resource limit.
fn substitution_ancestry(ctx: &Ctx, name: &str) -> Rc<BTreeSet<CompactString>> {
    if let Some(heads) = ctx.substitution_ancestry.borrow().get(name) {
        return Rc::clone(heads);
    }
    let mut heads = BTreeSet::new();
    let mut pending = vec![CompactString::from(name)];
    'walk: while let Some(name) = pending.pop() {
        let Some(sg) = ctx
            .elements
            .get(name.as_str())
            .and_then(|&loc| substitution_heads(ctx, loc))
        else {
            continue;
        };
        for head in sg.split_whitespace() {
            if !ctx.charge_expansions(1) {
                break 'walk;
            }
            let head = CompactString::from(local_ref(head));
            if heads.insert(head.clone()) {
                pending.push(head);
            }
        }
    }
    let heads = Rc::new(heads);
    ctx.substitution_ancestry
        .borrow_mut()
        .insert(name.into(), Rc::clone(&heads));
    heads
}

/// A model group definition may not reference itself, directly or transitively — that would be an
/// infinitely recursive content model (XSD; XSTS `Group_w3c/groupB012`, groupC003). A self-reference
/// inside `xs:redefine`/`xs:override` denotes the *original* definition and is exempt.
pub(super) fn check_group_cycles(ctx: &Ctx) {
    check_named_group_cycles(ctx, &ctx.groups, "group", true);
}

/// A circular `xs:attributeGroup` reference (a group that transitively references itself) is a
/// schema error (XSD src-attribute_group; XSTS `AttributeGroup_w3c/attgC010,attgC020`).
pub(super) fn check_attribute_group_cycles(ctx: &Ctx) {
    // XSD 1.1 relaxed src-attribute_group.3: circular / self-referencing attribute groups are
    // permitted (the attribute-use collection is guarded against non-termination). Only XSD 1.0
    // forbids them (XSTS AttributeGroup_w3c/attgC010/C020/C031/D015 valid under 1.1).
    if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11 {
        return;
    }
    check_named_group_cycles(ctx, &ctx.attribute_groups, "attributeGroup", false);
}

/// Report each definition in `groups` that reaches itself through `ref` children named `kind`.
/// With `nested`, references inside `sequence`/`choice`/`all` compositors count too. A definition
/// inside `xs:redefine`/`xs:override` is not reported, because its self-reference denotes the
/// original definition (XSTS `AttributeGroup_w3c/attgC006`).
fn check_named_group_cycles(ctx: &Ctx, groups: &BTreeMap<String, Loc>, kind: &str, nested: bool) {
    let entries: Vec<_> = groups.iter().collect();
    let mut pending = Vec::new();
    let cyclic = cyclic_nodes(entries.len(), |node, targets| {
        let &(idx, handle) = entries[node].1;
        pending.push(NodeRef::new(ctx.doc(idx), handle));
        while let Some(parent) = pending.pop() {
            for c in xsd_children(parent) {
                match c.local_name() {
                    Some(name) if name == kind => {
                        let Some(r) = attr(c, "ref") else {
                            continue;
                        };
                        let name = component_reference_key(ctx, c, &r);
                        if let Ok(target) =
                            entries.binary_search_by(|(key, _)| key.as_str().cmp(name.as_str()))
                        {
                            targets.push(target);
                        }
                    }
                    Some("sequence" | "choice" | "all") if nested => pending.push(c),
                    _ => {}
                }
            }
        }
    });
    for ((name, location), _) in entries.iter().zip(cyclic).filter(|(_, cyclic)| *cyclic) {
        let (idx, handle) = **location;
        if NodeRef::new(ctx.doc(idx), handle)
            .parent()
            .is_some_and(|p| matches!(p.local_name(), Some("redefine" | "override")))
        {
            continue;
        }
        let name = key_local(name);
        ctx.error(format!("circular xs:{kind} reference {name:?}"));
    }
}

/// Mark each of `count` nodes that lies on a reference cycle, meaning it shares a strongly connected
/// component with another node or references itself. `edges_of(node, targets)` appends the nodes
/// that `node` references. The walk is iterative Tarjan, linear in nodes plus references.
pub(super) fn cyclic_nodes(
    count: usize,
    mut edges_of: impl FnMut(usize, &mut Vec<usize>),
) -> Vec<bool> {
    const UNVISITED: usize = usize::MAX;
    let mut offsets = Vec::with_capacity(
        // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "Reducing an offsets-vector capacity hint does not change the pushed adjacency offsets.")]
        count +
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The smaller capacity hint grows on push; adjacency offsets and cycle results are unchanged.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The larger capacity hint changes only spare allocation, not adjacency offsets or cycle results.")]
            1,
    );
    let mut targets = Vec::new();
    for node in 0..count {
        offsets.push(targets.len());
        edges_of(node, &mut targets);
    }
    offsets.push(targets.len());

    let mut order = vec![UNVISITED; count];
    let mut low = vec![0; count];
    let mut stack_position = vec![UNVISITED; count];
    let mut cyclic = vec![false; count];
    let mut stack = Vec::new();
    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut next =
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Starting DFS preorder at one preserves all equality and relative-order comparisons; it never reaches the UNVISITED sentinel")]
        0;
    for root in 0..count {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "A previously discovered root has only completed descendants; revisiting it ignores their closed stack positions and preserves existing cycle marks")]
        order[root] != UNVISITED {
            // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "A previously discovered root has only completed descendants; revisiting it ignores their closed stack positions and preserves existing cycle marks")]
            continue;
        }
        frames.push((root, offsets[root]));
        #[cfg(test)]
        tests::DFS_FRAMES.with(|count| count.set(count.get() + 1));
        order[root] = next;
        low[root] = next;
        next +=
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A two-step increment still assigns strictly increasing DFS preorders; only their order and equality matter")]
            1;
        stack_position[root] = stack.len();
        stack.push(root);
        while let Some(frame) = frames.last_mut() {
            let (node, edge) = *frame;
            if edge < offsets[node + 1] {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting the DFS edge advance repeatedly visits the same edge until timeout")]
                frame.1 +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero DFS edge advance repeatedly visits the same edge until timeout")]
                    1;
                let target = targets[edge];
                if target == node {
                    cyclic[node] = true;
                } else if
                // #[gamma::skip(cond.always_true, tag = "outofmem", reason = "Revisiting already discovered DFS nodes grows traversal frames until OutOfMemory")]
                // #[gamma::skip(cond.negate, tag = "outofmem", reason = "Revisiting already discovered DFS nodes grows traversal frames until OutOfMemory")]
                // #[gamma::skip(relational.eq_to_ne, tag = "timeout", reason = "Revisiting discovered DFS nodes prevents cycle traversal termination")]
                order[target] == UNVISITED {
                    order[target] = next;
                    low[target] = next;
                    next +=
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A two-step increment still assigns strictly increasing DFS preorders; only their order and equality matter")]
                        1;
                    stack_position[target] = stack.len();
                    stack.push(target);
                    frames.push((target, offsets[target]));
                    #[cfg(test)]
                    tests::DFS_FRAMES.with(|count| count.set(count.get() + 1));
                } else if stack_position[target] != UNVISITED {
                    low[node] = low[node].min(order[target]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == order[node] {
                let start = stack_position[node];
                let shared = stack.len() - start > 1;
                for member in stack.drain(start..) {
                    stack_position[member] = UNVISITED;
                    cyclic[member] |= shared;
                }
            }
        }
    }
    cyclic
}

/// Descend through nested `<xs:restriction><xs:simpleType>` inline base declarations when a
/// `<xs:restriction>` omits its `base` attribute, returning the innermost `<xs:simpleType>` node.
pub(super) fn unwrap_inline_simple_restriction(mut node: SchemaRef<'_>) -> SchemaRef<'_> {
    for _ in 0..MAX_COMPILE_DEPTH {
        let Some(restriction) = xsd_children(node).find(|&c| is_xsd(c, "restriction")) else {
            // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "Continuing without mutating node repeats the same read-only lookup for the remaining bounded iterations and returns the identical node.")]
            break;
        };
        if attr(
            restriction,
            // #[gamma::skip(literal.str_to_xyzzy, tag = "timeout", reason = "Failing to detect an explicit base attribute keeps descending inline restrictions and times out.")]
            "base",
        )
        .is_some()
        {
            // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "Continuing without mutating node repeats the same read-only lookup for the remaining bounded iterations and returns the identical node.")]
            break;
        }
        let Some(inline) = xsd_children(restriction).find(|&c| is_xsd(c, "simpleType")) else {
            // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "Continuing without mutating node repeats the same read-only lookup for the remaining bounded iterations and returns the identical node.")]
            break;
        };
        node = inline;
    }
    node
}

/// The immediate base type (local name or expanded key) of a user-defined simple or complex type,
/// following the `restriction`/`extension` derivation (and descending through inline
/// `<xs:simpleType>` restrictions when `@base` is omitted). `None` for a type with no explicit base.
pub(super) fn type_derivation_base(ctx: &Ctx, local_name: &str) -> Option<String> {
    if local_name.contains('\u{1f}') {
        if let Some(&(idx, node)) = ctx.simple_types_ns.get(local_name) {
            let node = unwrap_inline_simple_restriction(NodeRef::new(
                ctx.doc(idx) as &dyn Navigator,
                node,
            ));
            let der = xsd_children(node).find(|&c| is_xsd(c, "restriction"))?;
            return attr(der, "base").map(|base| type_reference_key(ctx, der, &base));
        }
        let &(idx, node) = ctx.complex_types_ns.get(local_name)?;
        let node = NodeRef::new(ctx.doc(idx), node);
        let der = xsd_children(node)
            .chain(xsd_children(node).flat_map(xsd_children))
            .find(|&c| {
                is_xsd(
                    c,
                    // #[gamma::skip(literal.str_to_empty, tag = "timeout", reason = "Failing to match restriction derivation timed out during cycle analysis.")]
                    "restriction",
                ) || is_xsd(c, "extension")
            })?;
        return attr(der, "base").map(|base| type_reference_key(ctx, der, &base));
    }
    if let Some(&(idx, node)) = ctx.simple_types.get(local_name) {
        let node =
            unwrap_inline_simple_restriction(NodeRef::new(ctx.doc(idx) as &dyn Navigator, node));
        let r = xsd_children(node).find(|&c| c.local_name() == Some("restriction"))?;
        return attr(r, "base").map(|b| local_ref(&b).to_string());
    }
    if let Some(&(idx, node)) = ctx.complex_types.get(local_name) {
        return complex_type_base(NodeRef::new(ctx.doc(idx) as &dyn Navigator, node))
            .map(|b| local_ref(&b).to_string());
    }
    None
}

/// A named type may not derive from itself, directly or transitively — that would be an infinite
/// derivation chain (XSD; XSTS `Element_w3c/elemM003`). A self-derivation inside `xs:redefine`/
/// `xs:override` denotes derivation from the *original* definition and is exempt.
pub(super) fn check_type_cycles(ctx: &Ctx) {
    // A type under `xs:redefine` legitimately restricts/extends its *former self* (the base name
    // denotes the original), so it never self-derives. An `xs:override` component has no such
    // semantics — a component that derives from its own name is a genuine cycle (XSTS
    // Override/over014), so only `redefine` is exempt here.
    let under_redefine = |node: SchemaRef<'_>| {
        node.parent()
            .is_some_and(|p| p.local_name() == Some("redefine"))
    };
    let starts = ctx
        .simple_types_ns
        .values()
        .chain(ctx.complex_types_ns.values())
        .copied();
    for start in starts {
        if under_redefine(NodeRef::new(ctx.doc(start.0), start.1)) {
            continue;
        }
        // A visited set, not a bounded step count: a cycle of any length is detected, not just
        // ones shorter than an arbitrary link limit. `start` itself is not seeded: reaching it
        // again is caught by the equality test below, which reports the cycle.
        let mut visited: BTreeSet<Loc> = BTreeSet::new();
        let mut current =
            cycle_derivation_base(ctx, start.0, NodeRef::new(ctx.doc(start.0), start.1));
        while let Some(c) = current {
            if c == start {
                let name = attr(
                    NodeRef::new(ctx.doc(start.0) as &dyn Navigator, start.1),
                    "name",
                )
                .unwrap_or_default();
                ctx.error(format!("type {name:?} derives from itself"));
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing repeats the same detected cycle without advancing.")]
                break;
            }
            if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Ignoring a previously visited base repeats a derivation cycle.")]
            !visited.insert(c) {
                // A cycle that does not pass through `start`; it is reported from its own members.
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "The traversal must stop when it revisits a base.")]
                break;
            }
            current = cycle_derivation_base(ctx, c.0, NodeRef::new(ctx.doc(c.0), c.1));
        }
    }
    check_mutual_redefine_derivation_cycle(ctx);
}

/// A single `xs:redefine` of a complex type legitimately derives from its former self, but a *mutual*
/// redefine — A's `c1` extends B's `c1`, which extends A's `c1` — is a genuine circular derivation.
/// Walk each redefined complex type's self-referential base through the redefine-original chain at
/// the node level; revisiting a node is a cycle (XSTS `cyclicRedefineIncludeImportOverride/
/// s4_2_4si01,s4_2_4si01b`). A redefine location cycle alone is *not* an error when it redefines
/// distinct components (XSTS `Schema_w3c/schU1`), so this is keyed on the derivation, not the graph.
pub(super) fn check_mutual_redefine_derivation_cycle(ctx: &Ctx) {
    for (idx, doc) in ctx.docs.iter().map(Box::as_ref).enumerate() {
        let Some(root) = doc.root().child_elements().next() else {
            continue;
        };
        for redef in xsd_children(root.as_node()).filter(|&c| is_xsd(c, "redefine")) {
            for ct in xsd_children(redef).filter(|&c| is_xsd(c, "complexType")) {
                let mut visited: BTreeSet<(usize, NodeHandle)> = BTreeSet::new();
                let mut cur = Some((idx, ct.handle()));
                while let Some((cidx, cnode)) = cur {
                    if
                    // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Ignoring the visited set repeats a circular redefine chain.")]
                    !visited.insert((cidx, cnode)) {
                        ctx.error(
                            "circular xs:redefine: a redefined type derives from itself around the \
                             redefine chain"
                                .to_string(),
                        );
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "The traversal must stop after detecting circular redefine.")]
                        break;
                    }
                    cur = redefine_self_base_original(ctx, NodeRef::new(ctx.doc(cidx), cnode));
                }
            }
        }
    }
}

/// The complex-type node that a redefined complex type's self-referential `extension`/`restriction
/// base` resolves to — the same-named type in the document this `xs:redefine` targets (found whether
/// it is a plain top-level type there or itself redefine-nested), or `None` when it is not a
/// self-referential redefine. Used only for cycle detection, so it navigates the redefine graph
/// directly rather than through the plain-original resolution.
pub(super) fn redefine_self_base_original(
    ctx: &Ctx,
    ct: SchemaRef<'_>,
) -> Option<(usize, NodeHandle)> {
    let redef = ct.parent()?;
    if redef.local_name() != Some("redefine") {
        return None;
    }
    let own = attr(ct, "name")?;
    let cc =
        xsd_children(ct).find(|&c| is_xsd(c, "complexContent") || is_xsd(c, "simpleContent"))?;
    let der = xsd_children(cc).find(|&c| is_xsd(c, "extension") || is_xsd(c, "restriction"))?;
    if local_ref(&attr(der, "base")?) != own {
        return None;
    }
    let target = attr(redef, "schemaLocation")?;
    let tidx = ctx.loaded_doc(
        ctx.doc_index(redef.document())?,
        &target,
        LoadKind::Chameleon,
    )?;
    let tdoc = ctx.doc(tidx);
    let troot = tdoc.root().child_elements().next()?;
    xsd_children(troot.as_node()).find_map(|c| {
        if is_xsd(c, "complexType") && attr(c, "name").as_deref() == Some(own.as_str()) {
            return Some((tidx, c.handle()));
        }
        is_xsd(c, "redefine").then(|| {
            xsd_children(c)
                .find(|&rc| {
                    is_xsd(rc, "complexType") && attr(rc, "name").as_deref() == Some(own.as_str())
                })
                .map(|rc| (tidx, rc.handle()))
        })?
    })
}

/// Like [`type_derivation_base`] but returns `None` when the base is in the XSD namespace: a built-in
/// base cannot form a *user-type* derivation cycle, even when it shares the deriving type's local
/// name — e.g. a user complexType named `anySimpleType` that extends `xs:anySimpleType` does not
/// derive from itself (XSTS ibmData `typeAlternatives/s3_12v04`). The flat `check_type_cycles` walk is
/// keyed by local name only, so without this a same-local-name built-in base forges a phantom cycle.
fn cycle_derivation_base(ctx: &Ctx, idx: usize, node: SchemaRef<'_>) -> Option<Loc> {
    if node.local_name() == Some("simpleType") {
        let r = xsd_children(node).find(|&c| c.local_name() == Some("restriction"))?;
        let b = attr(r, "base")?;
        return resolve_user_type_loc(ctx, idx, r, &b);
    }
    let b = complex_type_base(node)?;
    resolve_user_type_loc(ctx, idx, node, &b)
}

/// Resolve the `QName` `qname`, as written at node `at` of document `idx`, to the *location* of the
/// user-defined type it names.
///
/// Resolution is namespace-aware and returns a `(document, node)` identity rather than a local
/// name, so the derivation graph can be walked safely even when imports are present: two types
/// sharing a local name across namespaces are distinct nodes and can never forge a phantom cycle
/// (this is why the walks must run regardless of whether a schema imports anything).
/// XSD built-in bases and references that resolve outside the loaded component set yield `None` —
/// neither can close a cycle within the loaded set.
pub(super) fn resolve_user_type_loc(
    ctx: &Ctx,
    idx: usize,
    at: SchemaRef<'_>,
    qname: &str,
) -> Option<Loc> {
    let ns = resolve_ref_namespace(at, qname);
    if ns.as_deref() == Some(XSD_NS) {
        return None;
    }
    let local = local_ref(qname);
    let lookup = |key: &str| {
        ctx.simple_types_ns
            .get(key)
            .or_else(|| ctx.complex_types_ns.get(key))
            .copied()
    };
    if let Some(hit) = lookup(&expanded_key(ns.as_deref(), local)) {
        return Some(hit);
    }
    if ns.is_none() {
        // An unprefixed reference in a document that declares no default namespace: strictly that
        // denotes the absent namespace, but schemas in the wild (and much of the test corpus) write
        // it meaning "my own target namespace". Retry in the referencing document's namespace —
        // never in a global local-name table, which would cross namespaces.
        return lookup(&expanded_key(ctx.effective_ns(idx).as_deref(), local));
    }
    None
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        reason = "graph admission regression"
    )]
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::super::test_support::empty_ctx;
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::schema_options::SchemaVersion;
    use alloc::format;
    use alloc::vec;

    #[test]
    fn campaign_cycle_scans_reach_later_documents_and_attribute_groups_ignore_nested_compositors() {
        let src = schema("<xs:element name='e' substitutionGroup='e'/>");
        let mut ctx = ctx_with_locations(&[(src, None)]);
        ctx.docs.insert(0, Box::new(Document::new().unwrap()));
        ctx.doc_effective_ns.insert(0, None);
        check_substitution_group_cycles(&ctx);
        assert_eq!(ctx.errors.borrow().len(), 1);
        let a =
            redefining("redefine", "complexContent", "extension", "T").replace("a.xsd", "b.xsd");
        let b = redefining("redefine", "complexContent", "extension", "T");
        let mut ctx = ctx_with_locations(&[(a, Some("a.xsd")), (b, Some("b.xsd"))]);
        ctx.docs.insert(0, Box::new(Document::new().unwrap()));
        ctx.doc_effective_ns.insert(0, None);
        for value in ctx.loaded_schemas.values_mut() {
            if let LoadedSchema::Document(index) = value {
                *index += 1;
            }
        }
        check_mutual_redefine_derivation_cycle(&ctx);
        assert_eq!(ctx.errors.borrow().len(), 2);
        let src = schema(
            "<xs:attributeGroup name='G'><xs:sequence><xs:attributeGroup ref='G'/></xs:sequence></xs:attributeGroup>",
        );
        let mut ctx = ctx_with_locations(&[(src, None)]);
        ctx.options = ctx.options.with_version(SchemaVersion::Xsd10);
        register_top_level(&mut ctx, 0);
        check_attribute_group_cycles(&ctx);
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn campaign_exhausted_substitution_ancestry_never_admits_later_head_spellings() {
        let src = schema("<xs:element name='member' substitutionGroup='first second third'/>");
        let mut ctx = ctx_with_locations(&[(src, None)]);
        ctx.options = ctx.options.with_max_component_expansions(1);
        register_top_level(&mut ctx, 0);
        let heads = substitution_ancestry(&ctx, "member");
        assert_eq!(
            heads.iter().map(CompactString::as_str).collect::<Vec<_>>(),
            ["first"]
        );
        assert!(ctx.resource_exhausted());
    }

    std::thread_local! {
        pub(super) static DFS_FRAMES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn campaign_base_head_intervals_sort_by_forest_positions_and_close_at_sibling_starts() {
        let text = schema(
            r#"<xs:element name="z"/><xs:element name="a" substitutionGroup="z"/><xs:element name="b" substitutionGroup="z"/><xs:element name="c" substitutionGroup="z"/>"#,
        );
        let mut ctx = ctx_with_locations(&[(text, None)]);
        register_top_level(&mut ctx, 0);
        let heads = BaseHeads::new(&ctx, ["z", "a", "b"]);
        assert_eq!(heads.substituted(&ctx, "a"), (1, Some("z")));
        assert_eq!(heads.substituted(&ctx, "b"), (1, Some("z")));
        assert_eq!(heads.substituted(&ctx, "c"), (1, Some("z")));
        assert_eq!(heads.substituted(&ctx, "z"), (0, None));
    }

    #[test]
    fn campaign_cycle_walk_discovers_each_root_before_following_back_edges() {
        DFS_FRAMES.with(|count| count.set(0));
        assert_eq!(
            cyclic_nodes(6, |node, targets| targets.push(if node % 2 == 0 {
                node + 1
            } else {
                node - 1
            })),
            vec![true; 6]
        );
        assert_eq!(DFS_FRAMES.with(Cell::get), 6);
    }

    #[test]
    fn unwrap_inline_simple_restriction_honors_depth_bound_and_explicit_base() {
        let mut chain = format!(r#"<xs:simpleType id="d{}"/>"#, MAX_COMPILE_DEPTH + 1);
        for d in (0..=MAX_COMPILE_DEPTH).rev() {
            chain = format!(
                r#"<xs:simpleType id="d{d}"><xs:restriction>{chain}</xs:restriction></xs:simpleType>"#
            );
        }
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            &schema(&chain),
        ))
        .unwrap();
        let outer_id = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let outer = NodeRef::new(&doc as &dyn Navigator, outer_id);
        let stopped = unwrap_inline_simple_restriction(outer);
        assert_eq!(
            attr(stopped, "id").as_deref(),
            Some(format!("d{MAX_COMPILE_DEPTH}").as_str())
        );

        let with_base = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            &schema(
                r#"<xs:simpleType id="outer"><xs:restriction base="xs:string"><xs:simpleType id="inner"/></xs:restriction></xs:simpleType>"#,
            ),
        ))
        .unwrap();
        let outer_base_id = with_base
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let outer_base = NodeRef::new(&with_base as &dyn Navigator, outer_base_id);
        assert_eq!(
            attr(unwrap_inline_simple_restriction(outer_base), "id").as_deref(),
            Some("outer")
        );
    }

    #[test]
    fn type_derivation_base_handles_plain_complex_restriction_and_local_simple_keys() {
        let src = schema(
            r#"<xs:complexType name="Plain"><xs:sequence/></xs:complexType>
               <xs:complexType name="Base"><xs:sequence/></xs:complexType>
               <xs:complexType name="Res"><xs:complexContent><xs:restriction base="Base"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
               <xs:simpleType name="S"><xs:restriction base="xs:int"/></xs:simpleType>"#,
        );
        let mut ctx = ctx_with_locations(&[(src, None)]);
        register_top_level(&mut ctx, 0);
        assert_eq!(
            type_derivation_base(&ctx, &expanded_key(None, "Plain")),
            None
        );
        assert_eq!(
            type_derivation_base(&ctx, &expanded_key(None, "Res")),
            Some(expanded_key(None, "Base"))
        );
        assert_eq!(type_derivation_base(&ctx, "S").as_deref(), Some("int"));
    }

    #[test]
    fn dec10_late_loaded_type_edges_and_base_cache_keep_the_referring_document_identity() {
        let source = |ns: &str, extra: &str| {
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:b="urn:b" targetNamespace="{ns}"><xs:simpleType name="Base"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="ComplexBase"><xs:attribute name="marker" type="xs:string"/></xs:complexType>{extra}</xs:schema>"#,
            )
        };
        let a = source("urn:a", "");
        let b = source(
            "urn:b",
            r#"<xs:simpleType name="Derived"><xs:restriction base="Base"/></xs:simpleType><xs:simpleType name="Union"><xs:union memberTypes="Base"/></xs:simpleType><xs:simpleType name="List"><xs:list itemType="Base"/></xs:simpleType><xs:complexType name="Extended"><xs:complexContent><xs:extension base="b:ComplexBase"/></xs:complexContent></xs:complexType><xs:complexType name="UnprefixedExtended"><xs:complexContent><xs:extension base="ComplexBase"/></xs:complexContent></xs:complexType>"#,
        );
        let docs = [&a, &b]
            .into_iter()
            .map(|xml| {
                Document::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                    .expect("schema")
            })
            .collect();
        let mut ctx = empty_ctx(docs);
        ctx.doc_effective_ns = vec![Some("urn:a".into()), Some("urn:b".into())];
        for (index, namespace) in [(0, "urn:a"), (1, "urn:b")] {
            let declarations = {
                let root = ctx.doc(index).root().child_elements().next().expect("root");
                xsd_children(root.as_node())
                    .map(|node| {
                        (
                            node.local_name().expect("component kind").to_string(),
                            attr(node, "name").expect("component name"),
                            node.handle(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            for (kind, name, handle) in declarations {
                let key = expanded_key(Some(namespace), &name);
                if kind == "simpleType" {
                    ctx.simple_types_ns.insert(key, (index, handle));
                } else {
                    ctx.complex_types_ns.insert(key, (index, handle));
                }
            }
        }
        let key = |name| expanded_key(Some("urn:b"), name);
        let base = ctx.simple_types_ns[&key("Base")];
        for name in ["Derived", "Union", "List"] {
            let location = ctx.simple_types_ns[&key(name)];
            let node = NodeRef::new(ctx.doc(location.0), location.1);
            assert_eq!(resolve_user_type_loc(&ctx, 1, node, "Base"), Some(base));
            assert_eq!(
                super::super::simple_type::simple_type_successors(&ctx, 1, node),
                vec![base]
            );
            if name == "Derived" {
                assert_eq!(cycle_derivation_base(&ctx, 1, node), Some(base));
            }
        }
        assert_eq!(
            type_derivation_base(&ctx, &key("Extended")),
            Some(key("ComplexBase"))
        );
        let extended = ctx.complex_types_ns[&key("UnprefixedExtended")];
        assert_eq!(
            cycle_derivation_base(
                &ctx,
                extended.0,
                NodeRef::new(ctx.doc(extended.0), extended.1)
            ),
            Some(ctx.complex_types_ns[&key("ComplexBase")]),
        );
        let (index, handle) = ctx.complex_types_ns[&key("ComplexBase")];
        let node = NodeRef::new(ctx.doc(index), handle);
        let model = super::super::complex_type::parse_complex_type(node, &ctx, &mut Vec::new());
        ctx.cache_complex_type((index, handle), &model);
        assert_eq!(ctx.complex_type_cache.borrow().len(), 1);
        let reused =
            super::super::complex_type::parse_base_complex_type(index, node, &ctx, &mut Vec::new());
        assert_eq!(reused.attributes.len(), 1);
        assert_eq!(reused.attributes[0].name, "marker");
        assert_eq!(ctx.complex_type_cache.borrow().len(), 1);
    }

    #[test]
    fn latest_redefine_original_resolution_rejects_every_partial_link_and_wrong_kind() {
        for (wrapper, target) in [
            (
                r#"<xs:redefine schemaLocation="target"><xs:complexType><xs:complexContent><xs:extension base="T"/></xs:complexContent></xs:complexType></xs:redefine>"#,
                r#"<xs:complexType name="T"/>"#,
            ),
            (
                r#"<xs:redefine schemaLocation="target"><xs:complexType name="T"><xs:complexContent/></xs:complexType></xs:redefine>"#,
                r#"<xs:complexType name="T"/>"#,
            ),
            (
                r#"<xs:redefine><xs:complexType name="T"><xs:complexContent><xs:extension base="T"/></xs:complexContent></xs:complexType></xs:redefine>"#,
                r#"<xs:complexType name="T"/>"#,
            ),
            (
                r#"<xs:redefine schemaLocation="target"><xs:complexType name="T"><xs:complexContent><xs:extension base="T"/></xs:complexContent></xs:complexType></xs:redefine>"#,
                r#"<xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType>"#,
            ),
            (
                r#"<xs:redefine schemaLocation="target"><xs:complexType name="T"><xs:complexContent><xs:extension base="T"/></xs:complexContent></xs:complexType></xs:redefine>"#,
                r#"<xs:redefine schemaLocation="ignored"><xs:complexType name="Other"/></xs:redefine>"#,
            ),
        ] {
            let ctx =
                ctx_with_locations(&[(schema(wrapper), None), (schema(target), Some("target"))]);
            let ct = wrapped_complex_type(&ctx);
            assert!(redefine_self_base_original(&ctx, NodeRef::new(ctx.doc(0), ct)).is_none());
        }
        let text = schema(
            r#"<xs:redefine schemaLocation="target"><xs:complexType name="T"><xs:complexContent><xs:extension base="T"/></xs:complexContent></xs:complexType></xs:redefine>"#,
        );
        let parsed = Document::parse(StringEventReader::from_str(&text)).unwrap();
        let mut ctx = empty_ctx(vec![parsed, Document::new().unwrap()]);
        ctx.loaded_schemas
            .insert("target".into(), LoadedSchema::Document(1));
        assert!(redefine_self_base_original(&ctx, ctx.doc(0).root()).is_none());
        assert!(
            redefine_self_base_original(&ctx, NodeRef::new(ctx.doc(0), wrapped_complex_type(&ctx)))
                .is_none()
        );
        let foreign = Document::parse(StringEventReader::from_str(&text)).unwrap();
        let ct = foreign
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        assert!(
            redefine_self_base_original(
                &ctx,
                NodeRef::new(&foreign as &dyn Navigator, ct.handle())
            )
            .is_none()
        );
    }

    #[test]
    fn latest_base_head_forest_closed_intervals_and_fallback_budgets_are_exact() {
        let text = schema(
            r#"<xs:element name="h0"/><xs:element name="h1"/><xs:element name="h2" substitutionGroup="h1"/><xs:element name="h3" substitutionGroup="h2"/>"#,
        );
        let mut ctx = ctx_with_locations(&[(text.clone(), None)]);
        register_top_level(&mut ctx, 0);
        let heads = BaseHeads::new(&ctx, ["h0", "h1", "h2"]);
        assert_eq!(heads.substituted(&ctx, "h1"), (0, None));
        assert_eq!(heads.substituted(&ctx, "h3"), (2, Some("h1")));
        for names in [vec!["h0", "h1", "h2"], vec!["h1"]] {
            let mut ctx = ctx_with_locations(&[(text.clone(), None)]);
            register_top_level(&mut ctx, 0);
            assert!(ctx.substitution_forest.set(None).is_ok());
            substitution_ancestry(&ctx, "h3");
            ctx.component_expansions.set(0);
            ctx.options = ctx.options.with_max_component_expansions(0);
            let heads = BaseHeads::new(&ctx, names);
            assert_eq!(heads.substituted(&ctx, "h3"), (0, None));
            assert!(ctx.resource_exhausted());
        }
    }

    #[test]
    fn latest_cycle_marks_match_small_graph_transitive_closure() {
        for mask in 0_u16..512 {
            let mut reachable = [[false; 3]; 3];
            for (from, row) in reachable.iter_mut().enumerate() {
                for (to, edge) in row.iter_mut().enumerate() {
                    *edge = mask & (1 << (from * 3 + to)) != 0;
                }
            }
            for via in 0..3 {
                for from in 0..3 {
                    for to in 0..3 {
                        let through = reachable[from][via] && reachable[via][to];
                        reachable[from][to] |= through;
                    }
                }
            }
            let expected: Vec<_> = (0..3).map(|node| reachable[node][node]).collect();
            let actual = cyclic_nodes(3, |from, targets| {
                for to in 0..3 {
                    if mask & (1 << (from * 3 + to)) != 0 {
                        targets.push(to);
                    }
                }
            });
            assert_eq!(actual, expected, "edge mask {mask:#011b}");
        }
    }

    // coverage:off -- test resolver refuses all locations; these fixtures have no external links.
    fn no_resolve(_: &str) -> Option<String> {
        None
    }
    // coverage:on

    fn table<'a>(entries: &'a [(&'static str, String)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |loc: &str| {
            entries
                .iter()
                .find(|(l, _)| *l == loc)
                .map(|(_, t)| t.clone())
        }
    }

    fn schema(body: &str) -> String {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    }

    fn xsd10() -> crate::xsd::schema_options::SchemaOptions {
        crate::xsd::schema_options::SchemaOptions::default().with_version(SchemaVersion::Xsd10)
    }

    /// A `Ctx` over `(text, schemaLocation)` pairs, so redefine-original resolution can find each
    /// document by the location it was loaded from.
    fn ctx_with_locations(docs: &[(String, Option<&str>)]) -> Ctx {
        let parsed: Vec<Document> = docs
            .iter()
            .map(|(text, _)| Document::parse(StringEventReader::from_str(text)).unwrap())
            .collect();
        let mut ctx = empty_ctx(parsed);
        for (index, (_, location)) in docs.iter().enumerate() {
            if let Some(location) = location {
                ctx.loaded_schemas.insert(
                    CompactString::from(*location),
                    LoadedSchema::Document(index),
                );
            }
        }
        ctx
    }

    /// The `n`th child element of document `idx`'s document element.
    fn child(ctx: &Ctx, idx: usize, n: usize) -> NodeHandle {
        let doc = ctx.doc(idx);
        doc.node(doc.document_element_handle().unwrap())
            .expect("source node")
            .child_elements()
            .nth(n)
            .unwrap()
            .as_node()
            .handle()
    }

    /// The `xs:complexType` nested inside document 0's `xs:redefine`/`xs:override` wrapper.
    fn wrapped_complex_type(ctx: &Ctx) -> NodeHandle {
        let doc = ctx.doc(0);
        xsd_children(NodeRef::new(doc as &dyn Navigator, child(ctx, 0, 0)))
            .find(|&c| is_xsd(c, "complexType"))
            .unwrap()
            .handle()
    }

    /// The redefining document holding one `xs:complexType` inside `wrapper`, deriving from `base`
    /// through `content`/`method`.
    fn redefining(wrapper: &str, content: &str, method: &str, base: &str) -> String {
        schema(&format!(
            r#"<xs:{wrapper} schemaLocation="a.xsd">
                 <xs:complexType name="T">
                   <xs:{content}><xs:{method} base="{base}"><xs:sequence/></xs:{method}></xs:{content}>
                 </xs:complexType>
               </xs:{wrapper}>"#
        ))
    }

    /// The redefine target: a decoy complex type first, so a walk that stops at the wrong child is
    /// visible, then the type actually being redefined.
    fn redefine_target() -> String {
        schema(
            r#"<xs:complexType name="Decoy"><xs:sequence/></xs:complexType>
               <xs:complexType name="T"><xs:sequence/></xs:complexType>"#,
        )
    }

    /// The substitution checks of an `xs:all` restriction read each element's
    /// `substitutionGroup` once per compile, however many derived and base elements they compare,
    /// so the work doubles when the chain and the groups double.
    #[test]
    fn restriction_substitution_checks_read_each_affiliation_once() {
        use core::fmt::Write as _;
        let reads = |chain: usize, derived: usize| {
            let mut body = String::from(r#"<xs:element name="e0" type="xs:string"/>"#);
            for i in 1..=chain {
                let _ = write!(
                    body,
                    r#"<xs:element name="e{i}" type="xs:string" substitutionGroup="e{}"/>"#,
                    i - 1
                );
            }
            body.push_str(r#"<xs:complexType name="B"><xs:all>"#);
            for i in 0..derived - 1 {
                let _ = write!(
                    body,
                    r#"<xs:element name="x{i}" type="xs:string" minOccurs="0"/>"#
                );
            }
            body.push_str(
                r#"<xs:element ref="e0" minOccurs="0" maxOccurs="unbounded"/></xs:all></xs:complexType>"#,
            );
            body.push_str(
                r#"<xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:all>"#,
            );
            for i in chain - derived + 1..=chain {
                let _ = write!(
                    body,
                    r#"<xs:element name="e{i}" type="xs:string" minOccurs="0"/>"#
                );
            }
            body.push_str("</xs:all></xs:restriction></xs:complexContent></xs:complexType>");
            SUBSTITUTION_HEAD_READS.with(|reads| reads.set(0));
            let compiled = compile_with_options(
                &schema(&body),
                &no_resolve,
                crate::xsd::schema_options::SchemaOptions::default()
                    .with_version(SchemaVersion::Xsd11),
            );
            assert!(compiled.is_ok(), "{:?}", compiled.err());
            SUBSTITUTION_HEAD_READS.with(Cell::get)
        };
        for (chain, derived) in [(250, 100), (500, 200)] {
            assert_eq!(reads(chain, derived), chain + 1);
        }
    }

    /// A self-referential `xs:redefine` resolves to the *same-named* type in the document the
    /// redefine targets — for either content model, either derivation method, and never for a
    /// different base, a different wrapper, or a differently-named target component.
    #[test]
    fn a_redefine_self_reference_resolves_to_the_original_definition() {
        for (content, method) in [
            ("complexContent", "extension"),
            ("complexContent", "restriction"),
            ("simpleContent", "extension"),
        ] {
            let ctx = ctx_with_locations(&[
                (redefining("redefine", content, method, "T"), None),
                (redefine_target(), Some("a.xsd")),
            ]);
            let redefined = child(&ctx, 1, 1);
            assert_eq!(
                redefine_self_base_original(
                    &ctx,
                    NodeRef::new(ctx.doc(0), wrapped_complex_type(&ctx))
                ),
                Some((1, redefined)),
                "{content}/{method} must resolve to the original T, not the decoy"
            );
        }

        let ctx = ctx_with_locations(&[
            (
                redefining("redefine", "complexContent", "extension", "Decoy"),
                None,
            ),
            (redefine_target(), Some("a.xsd")),
        ]);
        assert_eq!(
            redefine_self_base_original(&ctx, NodeRef::new(ctx.doc(0), wrapped_complex_type(&ctx))),
            None,
            "deriving from a *different* type is not a self-reference"
        );

        let ctx = ctx_with_locations(&[
            (
                redefining("override", "complexContent", "extension", "T"),
                None,
            ),
            (redefine_target(), Some("a.xsd")),
        ]);
        assert_eq!(
            redefine_self_base_original(&ctx, NodeRef::new(ctx.doc(0), wrapped_complex_type(&ctx))),
            None,
            "an xs:override has no self-reference semantics"
        );
    }

    /// When the target document redefines the component itself, the original is the *complex type*
    /// nested in its redefine — not some other same-named component beside it.
    #[test]
    fn a_redefine_chain_finds_the_nested_complex_type_original() {
        let nested = schema(
            r#"<xs:redefine schemaLocation="b.xsd">
                 <xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType>
                 <xs:complexType name="T"><xs:sequence/></xs:complexType>
               </xs:redefine>"#,
        );
        let ctx = ctx_with_locations(&[
            (
                redefining("redefine", "complexContent", "extension", "T"),
                None,
            ),
            (nested, Some("a.xsd")),
        ]);
        let redefine = child(&ctx, 1, 0);
        let nested_complex = {
            let doc = ctx.doc(1);
            xsd_children(NodeRef::new(doc as &dyn Navigator, redefine))
                .find(|&c| is_xsd(c, "complexType"))
                .unwrap()
        };

        assert_eq!(
            redefine_self_base_original(&ctx, NodeRef::new(ctx.doc(0), wrapped_complex_type(&ctx))),
            Some((1, nested_complex.handle())),
            "the same-named simple type beside it is not the original complex type"
        );
    }

    /// A mutual `xs:redefine` — each document's `T` deriving from the other's — is a genuine
    /// circular derivation, and says so.
    #[test]
    fn a_mutual_redefine_derivation_is_reported() {
        let a =
            redefining("redefine", "complexContent", "extension", "T").replace("a.xsd", "b.xsd");
        let b = redefining("redefine", "complexContent", "extension", "T");
        let main = schema(r#"<xs:include schemaLocation="a.xsd"/>"#);

        let err = compile(&main, &table(&[("a.xsd", a), ("b.xsd", b)])).unwrap_err();
        assert!(
            err.contains(
                "circular xs:redefine: a redefined type derives from itself around the redefine chain"
            ),
            "{err}"
        );
    }

    /// A component nested in `xs:redefine` is exempt from its cycle check — and the exemption skips
    /// only that component, leaving every later one checked.
    #[test]
    fn a_redefined_component_is_exempt_without_masking_the_components_after_it() {
        let group_base = schema(r#"<xs:group name="aaa"><xs:sequence/></xs:group>"#);
        let groups = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="aaa"><xs:sequence><xs:group ref="aaa"/></xs:sequence></xs:group>
               </xs:redefine>
               <xs:group name="zzz"><xs:sequence><xs:group ref="zzz"/></xs:sequence></xs:group>"#,
        );
        let err = compile(&groups, &table(&[("a.xsd", group_base)])).unwrap_err();
        assert!(
            err.contains(r#"circular xs:group reference "zzz""#),
            "{err}"
        );

        let ag_base = schema(
            r#"<xs:attributeGroup name="aaa"><xs:attribute name="x" type="xs:string"/></xs:attributeGroup>"#,
        );
        let ags = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="aaa"><xs:attributeGroup ref="aaa"/></xs:attributeGroup>
               </xs:redefine>
               <xs:attributeGroup name="zzz"><xs:attributeGroup ref="zzz"/></xs:attributeGroup>"#,
        );
        let err = compile_with_options(&ags, &table(&[("a.xsd", ag_base)]), xsd10()).unwrap_err();
        assert!(
            err.contains(r#"circular xs:attributeGroup reference "zzz""#),
            "{err}"
        );

        let type_base = schema(
            r#"<xs:simpleType name="aaa"><xs:restriction base="xs:string"/></xs:simpleType>"#,
        );
        let types = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:simpleType name="aaa"><xs:restriction base="aaa"><xs:minLength value="1"/></xs:restriction></xs:simpleType>
               </xs:redefine>
               <xs:simpleType name="zzz"><xs:restriction base="zzz"/></xs:simpleType>"#,
        );
        let err = compile(&types, &table(&[("a.xsd", type_base)])).unwrap_err();
        assert!(err.contains(r#"type "zzz" derives from itself"#), "{err}");
    }

    /// Only `xs:attributeGroup` children participate in the attribute-group cycle walk: an
    /// `xs:attribute` that happens to `ref` the group's own name is a different component kind.
    #[test]
    fn attribute_group_cycles_follow_only_attribute_group_references() {
        let src = schema(
            r#"<xs:attribute name="G" type="xs:string"/>
               <xs:attributeGroup name="G"><xs:attribute ref="G"/></xs:attributeGroup>"#,
        );
        let compiled = compile_with_options(&src, &no_resolve, xsd10());
        assert!(
            compiled.is_ok(),
            "an attribute reference is not an attribute-group reference: {compiled:?}"
        );
    }

    /// A substitution-group head already visited on another branch is skipped, not treated as the
    /// end of the head list: a cycle reachable through a *later* head is still found.
    #[test]
    fn an_already_visited_head_does_not_end_the_substitution_group_walk() {
        let src = schema(
            r#"<xs:element name="m" substitutionGroup="a b c"/>
               <xs:element name="a" substitutionGroup="b"/>
               <xs:element name="b"/>
               <xs:element name="c" substitutionGroup="m"/>"#,
        );
        let err = compile(&src, &no_resolve).unwrap_err();
        assert!(err.contains("cyclic substitution group"), "{err}");
    }

    /// A self-derivation is reported once per type, not once per revisit of the cycle.
    #[test]
    fn a_self_derivation_is_reported_exactly_once() {
        let src = schema(r#"<xs:simpleType name="A"><xs:restriction base="A"/></xs:simpleType>"#);
        let err = compile(&src, &no_resolve).unwrap_err();
        assert_eq!(
            err.matches(r#"type "A" derives from itself"#).count(),
            1,
            "{err}"
        );
    }

    /// Derivation cycles are found for both type kinds, each through its own derivation syntax.
    #[test]
    fn derivation_cycles_are_found_for_simple_and_complex_types() {
        let simple = schema(
            r#"<xs:simpleType name="A"><xs:restriction base="B"/></xs:simpleType>
               <xs:simpleType name="B"><xs:restriction base="A"/></xs:simpleType>"#,
        );
        let err = compile(&simple, &no_resolve).unwrap_err();
        assert!(err.contains("derives from itself"), "{err}");

        let complex = schema(
            r#"<xs:complexType name="C"><xs:complexContent><xs:extension base="D"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
               <xs:complexType name="D"><xs:complexContent><xs:extension base="C"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>"#,
        );
        let err = compile(&complex, &no_resolve).unwrap_err();
        assert!(err.contains("derives from itself"), "{err}");
    }

    /// A name that is not a declared type has no derivation base at all.
    #[test]
    fn an_undeclared_name_has_no_derivation_base() {
        let ctx = empty_ctx(vec![Document::new().unwrap()]);
        assert_eq!(type_derivation_base(&ctx, "NoSuchType"), None);
        assert_eq!(
            type_derivation_base(&ctx, &expanded_key(None, "NoSuchType")),
            None
        );
    }

    /// A built-in base never closes a user-type cycle, even when the deriving type shares its local
    /// name and lives in the XSD namespace itself.
    #[test]
    fn a_builtin_base_cannot_close_a_derivation_cycle() {
        let src = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="token"><xs:restriction base="xs:token"/></xs:simpleType>
            </xs:schema>"#;
        let compiled = compile(src, &no_resolve);
        assert!(
            compiled.is_ok(),
            "restricting the built-in of the same local name is not self-derivation: {compiled:?}"
        );
    }

    /// An unprefixed base is retried in the *referencing document's own* namespace (schemas in the
    /// wild write it that way), while a prefixed one that resolves elsewhere is never retried there.
    #[test]
    fn unprefixed_bases_are_retried_in_their_own_namespace_and_prefixed_ones_are_not() {
        let imported =
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other">
              <xs:element name="unused" type="xs:string"/>
            </xs:schema>"#
                .to_string();
        let entries = [("other.xsd", imported)];

        let cyclic = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:m">
              <xs:import namespace="urn:other" schemaLocation="other.xsd"/>
              <xs:simpleType name="A"><xs:restriction base="B"/></xs:simpleType>
              <xs:simpleType name="B"><xs:restriction base="A"/></xs:simpleType>
            </xs:schema>"#;
        let err = compile(cyclic, &table(&entries)).unwrap_err();
        assert!(
            err.contains("derives from itself"),
            "unprefixed bases resolve within their own document's namespace: {err}"
        );

        let not_cyclic = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:m" xmlns:o="urn:other">
              <xs:import namespace="urn:other" schemaLocation="other.xsd"/>
              <xs:simpleType name="A"><xs:restriction base="o:A"/></xs:simpleType>
            </xs:schema>"#;
        let compiled = compile(not_cyclic, &table(&entries));
        let error = compiled.unwrap_err();
        assert!(
            error.contains("type reference \"o:A\" could not be resolved")
                && !error.contains("derives from itself"),
            "an unresolved foreign base must not be retried against this document's types: {error}"
        );
        let imported =
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other">
              <xs:simpleType name="A"><xs:restriction base="xs:string"/></xs:simpleType>
            </xs:schema>"#
                .to_string();
        let resolved_entries = [("other.xsd", imported)];
        let compiled = compile(not_cyclic, &table(&resolved_entries));
        assert!(
            compiled.is_ok(),
            "a resolved same-local foreign base is not a same-namespace cycle: {compiled:?}"
        );
    }
}
