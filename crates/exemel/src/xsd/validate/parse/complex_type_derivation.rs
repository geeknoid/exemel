//! Complex-type derivation validity: whether a restriction's content model is a valid narrowing of its base, via a Glushkov/NFA-based language-subset check.

use super::complex_type::*;
use super::simple_type::*;
use super::*;
use alloc::vec;

/// Dispatch the schema-validity checks for a `complexContent` restriction. Without imports the base
/// resolves unambiguously and the full [`check_complex_restriction`] runs; with imports the base is
/// looked up namespace-correctly and only the FN-safe wildcard-namespace structure check runs (the
/// general subsumption/cardinality/structure heuristics need fully-resolved imported components).
#[expect(
    clippy::too_many_arguments,
    reason = "threads the restriction's parsed context"
)]
pub(super) fn check_restriction_derivation(
    der: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    base_name: &str,
    derived_content: &Content,
    mixed: bool,
    attributes: &[AttributeDecl],
    attribute_wildcard: Option<&Wildcard>,
) {
    if !ctx.ref_is_knowable(der, base_name) {
        // The base names a namespace this compile did not load, so the flat `complex_types` table
        // could resolve it to an unrelated same-local-name type. Resolve namespace-correctly and run
        // only the checks that stay sound against a partially-known base.
        let base_ns = resolve_ref_namespace(der, base_name);
        if let Some((bidx, bnode)) =
            find_complex_type_in_ns(ctx, base_ns.as_deref(), local_ref(base_name))
        {
            let base =
                parse_base_complex_type(bidx, NodeRef::new((ctx).doc(bidx), bnode), ctx, guard);
            // The total-occurrence cardinality bound is purely structural (element/wildcard counts),
            // so it is FN-safe with imports and catches occurrence-narrowing restrictions of a
            // wildcard (XSTS Particles_w3c/particlesJe003 restricts `any{1,1}` with `element{0,1}`).
            check_restriction_cardinality(derived_content, &base.content, ctx);
            // Only the wildcard-restriction (NSCompat/NSSubset) checks are sound with imports; for
            // the general (element-only) structure heuristic, exclude the adversarial XSD
            // schema-for-schemas (targetNamespace = the XSD namespace), whose deeply nested
            // self-referential restrictions the heuristic over-rejects (XSTS Additional_w3c/addB064,
            // addD003).
            if content_has_wildcard(&base.content) || ctx.target_ns.as_deref() != Some(XSD_NS) {
                check_restriction_structure(derived_content, &base.content, ctx);
            }
        }
    } else if let Some((bidx, bnode)) = resolve_base_complex_type(ctx, der, base_name) {
        let base = parse_base_complex_type(bidx, NodeRef::new((ctx).doc(bidx), bnode), ctx, guard);
        check_complex_restriction(
            &base,
            base_name,
            derived_content,
            mixed,
            attributes,
            attribute_wildcard,
            ctx,
        );
        let derived_oc = parse_open_content(der, ctx);
        check_open_content_restriction(
            base.open_content.as_ref(),
            derived_oc.as_ref(),
            content_has_wildcard(&base.content),
            content_effectively_empty(derived_content),
            ctx,
        );
    }
}

/// A complexContent restriction's open content must restrict the base's: it may not add open content
/// the base lacks, widen the wildcard's namespace, weaken its `processContents`, or widen the mode
/// from `suffix` to `interleave` *while keeping a non-empty content model* (XSD 1.1 derivation-ok;
/// XSTS Open/open016..open021). Only reported when the derived side declares explicit open content,
/// so the default-open-content interaction and unresolved bases stay lenient (FN-safe).
fn check_open_content_restriction(
    base: Option<&OpenContent>,
    derived: Option<&OpenContent>,
    base_has_wildcard: bool,
    derived_content_empty: bool,
    ctx: &Ctx,
) {
    let Some(d) = derived else {
        return;
    };
    let Some(b) = base else {
        // Adding open content is invalid only when the base has no content wildcard that the derived
        // open content could be restricting (Open/open016 invalid vs open022 valid).
        if !base_has_wildcard {
            ctx.error(
                "a restriction may not add open content absent from the base type".to_string(),
            );
        }
        return;
    };
    // (The `suffix`->`interleave` mode change is a valid restriction only when the derived content
    // model is empty: with nothing to interleave with, interleave and suffix coincide, so Open/
    // open020/open021 (empty model) are valid while open019 (a required element) is not.)
    if b.mode == OpenContentMode::Suffix
        && d.mode == OpenContentMode::Interleave
        && !derived_content_empty
    {
        ctx.error(
            "a restriction may not widen suffix open content to interleave with a non-empty content model"
                .to_string(),
        );
    }
    if !wildcard_ns_subset(
        &d.wildcard.namespace,
        &b.wildcard.namespace,
        ctx.target_ns.as_deref(),
    ) {
        ctx.error(
            "a restriction's open content wildcard must be a subset of the base's".to_string(),
        );
    }
    if process_contents_rank(d.wildcard.process) < process_contents_rank(b.wildcard.process) {
        ctx.error("a restriction's open content may not weaken processContents".to_string());
    }
}

/// A conservative slice of *Particle Valid (Restriction)* (XSD 1.0 §3.9.6): in a complexContent
/// restriction, every element the derived model permits must be permitted by the base (same
/// expanded name, or allowed by a base wildcard), and every derived wildcard's namespace must be a
/// subset of a base wildcard's. Reports only clear violations; anything it cannot decide (type
/// derivation, occurrence cardinality across groups, `notQName`) is left to pass, so no valid
/// restriction is rejected (XSTS `Particles_w3c/particlesH*`, `particlesR*`).
/// Checks the type-side constraints on a restricting element against its same-named base element.
fn check_restriction_element_types(de: &ElementDecl, be: &ElementDecl, ctx: &Ctx) {
    // NameAndTypeOK (§3.9.6 Elt:Elt): the restricting element's type must be validly derived from
    // the same-named base element's type. Decided only when both types are named, known, and in
    // namespaces this compile loaded; a union base admits a member (or its subtypes) (XSTS
    // Particles_w3c/particlesIk025,particlesIk027 invalid vs Simple/simple010,012,013).
    if let TypeRef::Named {
        ns: dns,
        local: dtype,
        ..
    } = &de.type_ref
        && let TypeRef::Named {
            ns: bns,
            local: btype,
            ..
        } = &be.type_ref
        && ctx.ns_is_knowable(dns.as_deref())
        && ctx.ns_is_knowable(bns.as_deref())
        && local_ref(dtype) != local_ref(btype)
        && type_local_is_known(ctx, local_ref(dtype))
        && type_local_is_known(ctx, local_ref(btype))
        && !element_restriction_type_ok(ctx, dtype, btype, 0)
    {
        let dname = de.name.as_str();
        ctx.error(format!(
            "restriction element {dname:?} type {dtype:?} is not validly derived from the base element's type {btype:?}"
        ));
    }
    // Type Alternatives (CTA) restriction: when a restricting element and its base element both
    // carry type alternatives, each restricting alternative's type must be validly derived from the
    // base alternative selected by the same `test` (XSD 1.1 §3.4.6.4; XSTS CTA/cta0043).
    if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "With no derived alternatives the delegated check executes an empty borrowed-slice loop without allocation, diagnostics, or budget charges.")]
    !de.alternatives.is_empty() {
        check_alternative_type_restriction(de, be, ctx);
    }
}

pub(super) fn check_restriction_subsumption(derived: &Content, base: &Content, ctx: &Ctx) {
    let Content::Elements(dg) = derived else {
        return;
    };
    let mut derived_elements: Vec<&ElementDecl> = Vec::new();
    let mut derived_wildcards: Vec<&Wildcard> = Vec::new();
    collect_terms(dg, &mut derived_elements, &mut derived_wildcards);
    if derived_elements.is_empty() && derived_wildcards.is_empty() {
        return;
    }
    // Gather what the base permits.
    let mut base_elements: Vec<&ElementDecl> = Vec::new();
    let mut base_wildcards: Vec<&Wildcard> = Vec::new();
    if let Content::Elements(bg) = base {
        collect_terms(bg, &mut base_elements, &mut base_wildcards);
    }
    let mut base_by_name: BTreeMap<(Option<&str>, &str), Vec<&ElementDecl>> = BTreeMap::new();
    for be in &base_elements {
        base_by_name
            .entry((be.namespace.as_deref(), be.name.as_str()))
            .or_default()
            .push(be);
    }
    let base_heads = BaseHeads::new(ctx, base_elements.iter().map(|be| be.name.as_str()));
    for de in &derived_elements {
        // A substitution-group member legitimately restricts its head, so don't flag an element
        // that participates in one (conservative).
        if !de.substitution_group.is_empty() {
            continue;
        }
        let dns = de.namespace.as_deref();
        let dname = de.name.as_str();
        let base_named: &[&ElementDecl] =
            base_by_name.get(&(dns, dname)).map_or(&[], Vec::as_slice);
        let named_in_base = !base_named.is_empty();
        let wild_in_base = base_wildcards
            .iter()
            .any(|bw| wildcard_permits(bw, dns, ctx.target_ns.as_deref()));
        // A derived element whose name (as a global element) is a substitution-group member of a
        // base element head restricts that head's particle — the member need not be declared
        // globally in the derived model, and a local declaration of the member's name counts (XSD
        // 1.1; bug 5296; XSTS All/all226). Local names key the substitution graph (ns-blind, as
        // elsewhere in this compiler).
        let subst_permitted = !named_in_base && base_heads.substituted(ctx, dname).0 > 0;
        if !named_in_base && !wild_in_base && !subst_permitted {
            ctx.error(format!(
                "restriction introduces element {dname:?} not permitted by the base type"
            ));
        } else if de.nillable && named_in_base && !base_named.iter().any(|be| be.nillable) {
            // Element Declarations Consistent: a restriction may not make a non-nillable base
            // element nillable (XSTS Particles_w3c/particlesIa006).
            ctx.error(format!(
                "restriction makes non-nillable element {dname:?} nillable"
            ));
        }
        if let Some(be) = base_named.first() {
            check_restriction_element_types(de, be, ctx);
        }
    }
    for dw in &derived_wildcards {
        if !base_wildcards
            .iter()
            .any(|bw| wildcard_is_valid_restriction(dw, bw, ctx.target_ns.as_deref()))
            && !wildcard_subset_of_union(dw, &base_wildcards, ctx.target_ns.as_deref())
        {
            ctx.error("restriction wildcard is not a subset of a base-type wildcard".to_string());
        }
    }
    // A derived wildcard must not *shadow* a base explicit element: an element the base constrained
    // to a specific declaration cannot be re-admitted (lax/skip) through a derived wildcard
    // (element->wildcard is not a valid restriction step) (XSTS Wildcards_w3c/wild069). This only
    // matters in an <all> group, where the wildcard is unordered and can match the dropped element
    // anywhere; in a sequence/choice the wildcard's position prevents it (XSTS Wild/wild068). A
    // wildcard that excludes the element's name via notQName does not shadow it (XSTS Wild/wild030).
    let derived_all = matches!(derived, Content::Elements(g) if g.compositor == Compositor::All);
    if derived_all {
        let derived_names: BTreeSet<(Option<&str>, &str)> = derived_elements
            .iter()
            .map(|de| (de.namespace.as_deref(), de.name.as_str()))
            .collect();
        for be in &base_elements {
            if !be.substitution_group.is_empty() {
                continue;
            }
            let bns = be.namespace.as_deref();
            let bname = be.name.as_str();
            if derived_names.contains(&(bns, bname)) {
                continue;
            }
            let bkey = expanded_key(bns, bname);
            let shadowed = derived_wildcards.iter().any(|dw| {
                wildcard_permits(dw, bns, ctx.target_ns.as_deref())
                    && !wildcard_excludes_qname(dw, &bkey)
            });
            if shadowed {
                ctx.error(format!(
                    "restriction wildcard shadows base element {bname:?}"
                ));
            }
        }
    }
}

/// Whether a wildcard's `notQName` excludes the element whose expanded key is `key` (an exact match
/// against the expanded-QName exclusions), so a genuinely-excluded name is not treated as shadowed.
fn wildcard_excludes_qname(w: &Wildcard, key: &str) -> bool {
    w.not_qnames
        .iter()
        .any(|nq| matches!(nq, NotQName::QName(q) if q == key))
}

/// Element Declarations Consistent (XSD cos-element-consistent): two element particles in one
/// content model that share an expanded name must have the same type. Only clearly-different named
/// types are flagged, so inline/ambiguous types are left to pass (XSTS `ModelGroups_w3c/mgR002`).
/// Type Alternatives (CTA) restriction validity: each alternative type of a restricting element
/// must be validly derived from the base element's alternative selected by the same `test`,
/// otherwise an instance selecting that alternative would be typed by something not derived from the
/// base's choice for that instance (XSD 1.1 §3.4.6.4; XSTS CTA/cta0043, where a `dateTime`-based
/// alternative widens the base's `dateTimeStamp`-based one). Only clearly non-derived named types
/// are flagged.
pub(super) fn check_alternative_type_restriction(de: &ElementDecl, be: &ElementDecl, ctx: &Ctx) {
    for da in &de.alternatives {
        let (
            TypeRef::Named {
                ns: dns, local: dt, ..
            },
            Some(ba),
        ) = (
            &da.type_ref,
            be.alternatives.iter().find(|ba| ba.test == da.test),
        )
        else {
            continue;
        };
        if let TypeRef::Named {
            ns: bns, local: bt, ..
        } = &ba.type_ref
            && ctx.ns_is_knowable(dns.as_deref())
            && ctx.ns_is_knowable(bns.as_deref())
            && local_ref(dt) != local_ref(bt)
            && type_local_is_known(ctx, local_ref(dt))
            && type_local_is_known(ctx, local_ref(bt))
            && !element_restriction_type_ok(ctx, dt, bt, 0)
        {
            ctx.error(format!(
                "restriction alternative type {dt:?} is not validly derived from the base alternative type {bt:?}"
            ));
        }
    }
}

pub(super) fn check_element_declarations_consistent(content: &Content, ctx: &Ctx) {
    let Content::Elements(g) = content else {
        return;
    };
    let mut elements = Vec::new();
    let mut wildcards = Vec::new();
    collect_terms(g, &mut elements, &mut wildcards);
    // Every unordered pair exactly once: each declaration is compared against the ones that follow
    // it. Walking the tail slice rather than an index range keeps the pairing out of arithmetic —
    // there is no cursor that could name a self-pair or run off the end.
    let mut following = elements.iter();
    while let Some(&a) = following.next() {
        for &b in following.as_slice() {
            if a.name != b.name || a.namespace != b.namespace {
                continue;
            }
            if let (TypeRef::Named { local: ta, .. }, TypeRef::Named { local: tb, .. }) =
                (&a.type_ref, &b.type_ref)
                && ta != tb
            {
                ctx.error(format!(
                    "element {:?} is declared with inconsistent types in one content model",
                    a.name
                ));
            }
            // XSD 1.1 cos-element-consistent also requires that the two declarations' {type table}s
            // (conditional type alternatives), if not both absent, be identical — else the same-named
            // element is ambiguously typed (XSTS CTA/cta9009err).
            if type_tables_differ(a, b) {
                ctx.error(format!(
                    "element {:?} is declared with inconsistent type tables in one content model",
                    a.name
                ));
            }
        }
    }
    // EDC also constrains a same-named *global* element admitted by a strict/lax wildcard: its
    // {type table} must match a like-named local element particle (XSTS Wild/wild078,079). A skip
    // wildcard does not ·assess·, so it imposes no consistency (Wild/wild080).
    let assessing: Vec<&&Wildcard> = wildcards
        .iter()
        .filter(|w| !matches!(w.process, ProcessContents::Skip))
        .collect();
    for e in &elements {
        if e.reference {
            continue;
        }
        let permits = assessing
            .iter()
            .any(|w| wildcard_permits(w, e.namespace.as_deref(), ctx.target_ns.as_deref()));
        if permits
            && let Some(&(idx, gnode)) = ctx
                .elements_ns
                .get(&expanded_key(e.namespace.as_deref(), &e.name))
        {
            let gdecl = parse_element(
                NodeRef::new(ctx.doc(idx) as &dyn Navigator, gnode),
                ctx,
                &mut Vec::new(),
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Global versus local parsing changes the declaration namespace, but this result is observed only through alternative tests and type local names in type_tables_differ")]
                true,
            );
            if type_tables_differ(e, &gdecl) {
                ctx.error(format!(
                        "element {:?} admitted by a wildcard has a type table inconsistent with a local declaration",
                        e.name
                    ));
            }
        }
    }
    check_substitution_members_consistent(&elements, ctx);
}

/// A substitution-group member of a head that is *referenced* in this content model is an
/// effective particle too; it must be type-consistent with any same-named *local* element in
/// the model (cos-element-consistent; XSTS saxonData/Subsgroup/subsgroup901). Only clearly
/// different named types are flagged.
fn check_substitution_members_consistent(elements: &[&ElementDecl], ctx: &Ctx) {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no references the referenced-name set is empty, so every substitutionGroup membership test rejects and no later diagnostic or work charge is possible")]
    !elements.iter().any(|e| e.reference) {
        return;
    }
    let referenced: BTreeSet<&str> = elements
        .iter()
        .filter(|e| e.reference)
        .map(|e| e.name.as_str())
        .collect();
    let mut locals: BTreeMap<String, Vec<&ElementDecl>> = BTreeMap::new();
    for &loc in elements {
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The final diagnostic loop again admits only TypeRef::Named; storing additional inline locals cannot contribute a diagnostic or charged work")]
        !loc.reference && matches!(loc.type_ref, TypeRef::Named { .. }) {
            locals
                .entry(expanded_key(loc.namespace.as_deref(), &loc.name))
                .or_default()
                .push(loc);
        }
    }
    for (mkey, locs) in &locals {
        let Some(&(midx, mnode)) = ctx.elements_ns.get(mkey) else {
            continue;
        };
        let mname = key_local(mkey);
        let member = NodeRef::new(ctx.doc(midx), mnode);
        let Some(sg) = attr(member, "substitutionGroup") else {
            continue;
        };
        if !sg
            .split_whitespace()
            .any(|tok| referenced.contains(local_ref(tok)))
        {
            continue;
        }
        // An abstract member is part of the substitution group for Element Declarations
        // Consistent only in XSD 1.1; in 1.0 it is excluded from the *actual* substitution group
        // (it cannot appear in an instance), so the content model is legal there (XSTS
        // substitution-groups/sg-abstract-edc; W3C Bugzilla 4337).
        let member_abstract = xsd_bool_true(attr(member, "abstract").as_deref());
        if member_abstract && ctx.version() != crate::xsd::schema_options::SchemaVersion::Xsd11 {
            continue;
        }
        // The member's effective type is its own `type`, or — when it is typeless — that of the
        // first typed head up its substitution chain (XSD Element Declaration {type definition}).
        let Some(mtype) =
            attr(member, "type").or_else(|| substitution_member_effective_type(ctx, member, &sg))
        else {
            continue;
        };
        for loc in locs {
            if let TypeRef::Named { local: lt, .. } = &loc.type_ref
                && lt.as_str() != local_ref(&mtype)
            {
                ctx.error(format!(
                    "element {mname:?} (a substitution-group member) has a type inconsistent \
                         with a same-named local element (Element Declarations Consistent)"
                ));
            }
        }
    }
}

/// Whether two same-named element declarations have *provably different* `{type table}`s
/// (conditional type alternatives). Per XSD 1.1 cos-element-consistent the tables, if not both
/// absent, must be identical; to avoid rejecting spec-valid input this only flags a clearly-different
/// table (different length, a different `test`, or a clearly-different named alternative type).
pub(super) fn type_tables_differ(a: &ElementDecl, b: &ElementDecl) -> bool {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Two empty alternative lists have equal lengths and their zipped any returns false without iteration, allocation or budget charges; the complete path returns exactly the shortcut result.")]
    a.alternatives.is_empty() && b.alternatives.is_empty() {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    if a.alternatives.len() != b.alternatives.len() {
        return true;
    }
    a.alternatives.iter().zip(&b.alternatives).any(|(x, y)| {
        if x.test.as_deref().map(str::trim) != y.test.as_deref().map(str::trim) {
            return true;
        }
        matches!(
            (&x.type_ref, &y.type_ref),
            (TypeRef::Named { local: la, .. }, TypeRef::Named { local: lb, .. }) if la != lb
        )
    })
}

/// Recursively collect the element declarations and wildcards reachable in a content model group.
/// Particles that can never occur (`maxOccurs="0"`) are skipped — they impose no restriction.
pub(super) fn collect_terms<'a>(
    group: &'a Group,
    elements: &mut Vec<&'a ElementDecl>,
    wildcards: &mut Vec<&'a Wildcard>,
) {
    for particle in &group.particles {
        if matches!(particle.max_occurs, MaxOccurs::Bounded(0)) {
            continue;
        }
        match &particle.term {
            Term::Element(e) => elements.push(e),
            Term::Any(w) => wildcards.push(w),
            Term::Group(g) => collect_terms(g, elements, wildcards),
        }
    }
}

/// A sound necessary condition for *Particle Valid (Restriction)*: the minimum number of child
/// element/wildcard occurrences the derived model requires must not exceed the maximum the base can
/// ever contain. When it does, the smallest derived instance already has more children than any
/// base instance, so it cannot be a valid restriction. This never rejects a valid restriction (it
/// only fires on a provable impossibility) (XSTS `Particles_w3c/particlesHa021,particlesHb*`).
pub(super) fn check_restriction_cardinality(derived: &Content, base: &Content, ctx: &Ctx) {
    let (derived_min, derived_max) = content_occurrence_bounds(derived);
    let (base_min, base_max) = content_occurrence_bounds(base);
    if let Some(base_max) = base_max
        && derived_min > base_max
    {
        ctx.error(
            "restriction requires more element occurrences than the base type permits".to_string(),
        );
    }
    // A derived instance with more children than the base can ever contain is not a base instance,
    // so the derived maximum may not exceed the base maximum (XSTS Particles_w3c/particlesHa101).
    if let (Some(derived_max), Some(base_max)) = (derived_max, base_max)
        && derived_max > base_max
    {
        ctx.error(
            "restriction permits more element occurrences than the base type allows".to_string(),
        );
    }
    // Every derived instance must be a base instance, so the derived minimum child count may not be
    // below the base's — otherwise the smallest derived instance is too small for the base (XSTS
    // Particles_w3c/particlesJa003).
    if derived_min < base_min {
        ctx.error(
            "restriction permits fewer element occurrences than the base type requires".to_string(),
        );
    }
}

/// The `(min, max)` total number of child element/wildcard occurrences a content model can match.
/// `max = None` means unbounded.
pub(super) fn content_occurrence_bounds(content: &Content) -> (u64, Option<u64>) {
    match content {
        Content::Empty | Content::Simple(_) => (0, Some(0)),
        Content::Elements(g) => group_occurrence_bounds(g),
    }
}

pub(super) fn group_occurrence_bounds(group: &Group) -> (u64, Option<u64>) {
    let combine_seq = |acc: (u64, Option<u64>), p: (u64, Option<u64>)| {
        (
            acc.0.saturating_add(p.0),
            acc.1.zip(p.1).map(|(a, b)| a.saturating_add(b)),
        )
    };
    // Particles that can never occur (`maxOccurs="0"`) contribute nothing and are not selectable
    // choice branches, so they are excluded from the bounds.
    let live = || {
        group
            .particles
            .iter()
            .filter(|p| !matches!(p.max_occurs, MaxOccurs::Bounded(0)))
    };
    match group.compositor {
        Compositor::Sequence | Compositor::All => live()
            .map(particle_occurrence_bounds)
            .fold((0, Some(0)), combine_seq),
        Compositor::Choice => {
            if live().next().is_none() {
                return (0, Some(0));
            }
            live().map(particle_occurrence_bounds).fold(
                (
                    u64::MAX,
                    Some(
                        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The live iterator excludes maxOccurs=0. Every finite live maximum is at least one, so max with a zero or one seed is identical; unbounded maxima produce None, and the empty iterator returns before this fold.")]
                        u64::MIN,
                    ),
                ),
                |acc, p| (acc.0.min(p.0), acc.1.zip(p.1).map(|(a, b)| a.max(b))),
            )
        }
    }
}

fn particle_occurrence_bounds(particle: &Particle) -> (u64, Option<u64>) {
    let (term_min, term_max) = match &particle.term {
        Term::Element(_) | Term::Any(_) => (1, Some(1)),
        Term::Group(g) => group_occurrence_bounds(g),
    };
    let particle_max = match particle.max_occurs {
        MaxOccurs::Bounded(n) => Some(u64::from(n)),
        MaxOccurs::Unbounded => None,
    };
    let min = u64::from(particle.min_occurs).saturating_mul(term_min);
    let max = particle_max.zip(term_max).map(|(a, b)| a.saturating_mul(b));
    (min, max)
}

/// Constraints on a complexContent restriction beyond the particle subsumption: it may not make
/// non-mixed base content mixed (Content Type Restricts), nor relax a required base attribute to
/// optional (Attribute Use restriction) (XSTS `ComplexType_w3c/ctF006`, `Attribute_w3c/attZ006`).
pub(super) fn check_restriction_content_constraints(
    base: &ComplexType,
    mixed: bool,
    attributes: &[AttributeDecl],
    ctx: &Ctx,
) {
    if mixed && !base.mixed && !matches!(base.content, Content::Simple(_)) {
        ctx.error("a restriction may not make non-mixed base content mixed".to_string());
    }
    for da in attributes {
        let base_attr = base
            .attributes
            .iter()
            .find(|ba| ba.name == da.name && ba.namespace == da.namespace);
        let Some(ba) = base_attr else { continue };
        // A restriction may not relax a required attribute to optional, nor prohibit one the base
        // requires (XSTS Attribute_w3c/attZ006,attZ012).
        if ba.required && !da.required {
            ctx.error(format!(
                "restriction relaxes or prohibits required attribute {:?}",
                da.name
            ));
        }
        // A restriction may not change a fixed attribute's value (compared after whitespace
        // collapse, since most typed values normalize) (XSTS Attribute_w3c/attZ008).
        if let (Some(bf), Some(df)) = (&ba.fixed, &da.fixed)
            && bf.split_whitespace().ne(df.split_whitespace())
        {
            ctx.error(format!(
                "restriction changes the fixed value of attribute {:?}",
                da.name
            ));
        }
        // A restriction may not drop a base attribute's fixed value constraint (e.g. by replacing it
        // with a plain `default`) (XSTS Attribute_w3c/attZ008_f).
        if ba.fixed.is_some() && da.fixed.is_none() {
            ctx.error(format!(
                "restriction drops the fixed value of attribute {:?}",
                da.name
            ));
        }
        // A restriction may not change an attribute's XSD 1.1 inheritability (XSTS
        // CTA/cta9004err, cta9005err).
        if ba.inheritable != da.inheritable {
            ctx.error(format!(
                "restriction changes the inheritability of attribute {:?}",
                da.name
            ));
        }
    }
}

/// The structural half of *Particle Valid (Restriction)* (XSD 1.0 §3.9.6): every instance of the
/// derived content model must be an instance of the base's. It reports an error only when it can
/// *prove* the restriction invalid, defaulting to "valid" for anything it cannot decide, so no
/// valid restriction is ever rejected (XSTS `Particles_w3c/particlesH*,particlesI*`).
pub(super) fn check_restriction_structure(derived: &Content, base: &Content, ctx: &Ctx) {
    let (Some((dg, dmin, dmax)), Some((bg, bmin, bmax))) =
        (effective_root_group(derived), effective_root_group(base))
    else {
        return;
    };
    // A content model that can never occur (`maxOccurs="0"`) is empty; its internal shape is
    // irrelevant and the emptiness is handled soundly by the cardinality check (XSTS
    // Particles_w3c/particlesW006).
    if matches!(dmax, MaxOccurs::Bounded(0)) || matches!(bmax, MaxOccurs::Bounded(0)) {
        return;
    }
    // XSD 1.1 §3.4.6.4 (cos-content-act-restrict) defines restriction validity as semantic
    // content-model subsumption: L(derived) ⊆ L(base). When we can *prove* that for an element-only
    // model (with matching element types), accept the restriction even if the structural heuristic
    // below cannot see it (XSTS Particles_w3c/particlesHa161,particlesHb008). Proving inclusion only
    // *suppresses* the structural error — it never adds one — so it cannot introduce a false-negative.
    if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
        && content_language_subset(derived, base, ctx) == Some(true)
    {
        return;
    }
    if group_group_invalid(dg, bg, (dmin, dmax), (bmin, bmax), ctx, 0) {
        ctx.error("content model is not a valid restriction of the base type".to_string());
    }
}

/// A Glushkov automaton fragment over element-name symbols: whether it matches empty, plus its FIRST
/// and LAST position sets.
pub(super) struct NfaFrag {
    pub(super) nullable: bool,
    pub(super) first: Vec<usize>,
    pub(super) last: Vec<usize>,
}

/// Builds a Glushkov NFA over element-name symbols from a content model, for the XSD 1.1 semantic
/// restriction (language-inclusion) check. Bails (`ok = false`) on anything it cannot model soundly:
/// wildcards, `xs:all` groups (interleaving), referenced/substitutable elements, or an occurrence
/// expansion beyond the copy cap.
pub(super) struct NameNfaBuilder<'a> {
    pub(super) sym: Vec<String>,
    pub(super) follow: Vec<Vec<usize>>,
    pub(super) decls: Vec<&'a ElementDecl>,
    pub(super) ok: bool,
}

struct NfaBudget {
    follow_edges: usize,
    steps: usize,
}

impl NfaBudget {
    const MAX_POSITIONS: usize = 250;
    const MAX_FOLLOW_EDGES: usize = 65_536;
    const MAX_STEPS: usize = 16_384;

    fn for_builder(builder: &NameNfaBuilder<'_>) -> Self {
        Self {
            follow_edges: builder.follow.iter().map(Vec::len).sum(),
            steps: 0,
        }
    }

    fn charge_step(&mut self, ok: &mut bool) -> bool {
        if !*ok || self.steps >= Self::MAX_STEPS {
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false.")]
            *ok = false;
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
            return false;
        }
        self.steps += 1;
        true
    }
}

impl<'a> NameNfaBuilder<'a> {
    pub(super) fn new() -> Self {
        Self {
            sym: Vec::new(),
            follow: Vec::new(),
            decls: Vec::new(),
            ok: true,
        }
    }

    fn bail_frag() -> NfaFrag {
        NfaFrag {
            nullable: true,
            first: vec![],
            last: vec![],
        }
    }

    fn position(&mut self, decl: &'a ElementDecl) -> usize {
        if !self.ok || self.sym.len() >= NfaBudget::MAX_POSITIONS {
            self.ok = false;
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "usize::default() is 0.")]
            return 0;
        }
        let i = self.sym.len();
        self.sym.push(element_key(decl));
        self.decls.push(decl);
        self.follow.push(Vec::new());
        i
    }

    #[cfg(test)]
    fn link(&mut self, from: &[usize], to: &[usize]) {
        let mut budget = NfaBudget::for_builder(self);
        self.link_with(from, to, &mut budget);
    }

    fn link_with(&mut self, from: &[usize], to: &[usize], budget: &mut NfaBudget) {
        if !self.ok {
            return;
        }
        let added = from.len().saturating_mul(to.len());
        if budget.follow_edges.saturating_add(added) > NfaBudget::MAX_FOLLOW_EDGES {
            self.ok = false;
            return;
        }
        for &x in from {
            for &y in to {
                self.follow[x].push(y);
                budget.follow_edges += 1;
            }
        }
    }

    #[cfg(test)]
    fn build_term(&mut self, term: &'a Term) -> NfaFrag {
        let mut budget = NfaBudget::for_builder(self);
        self.build_term_with(term, &mut budget)
    }

    fn build_term_with(&mut self, term: &'a Term, budget: &mut NfaBudget) -> NfaFrag {
        if !budget.charge_step(&mut self.ok) {
            return Self::bail_frag();
        }
        match term {
            Term::Element(e) => {
                // A referenced or substitutable element could match several names (substitution
                // group); a wildcard has an open alphabet. Neither is a single-symbol position.
                if e.reference || !e.substitution_group.is_empty() {
                    self.ok = false;
                    return Self::bail_frag();
                }
                let p = self.position(e);
                if !self.ok {
                    return Self::bail_frag();
                }
                NfaFrag {
                    nullable: false,
                    first: vec![p],
                    last: vec![p],
                }
            }
            Term::Group(g) => self.build_group_with(g, budget),
            Term::Any(_) => {
                self.ok = false;
                Self::bail_frag()
            }
        }
    }

    fn concat_with(&mut self, a: NfaFrag, b: NfaFrag, budget: &mut NfaBudget) -> NfaFrag {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The next statement self.link_with immediately returns when !self.ok, followed by the identical !self.ok bail check")]
        !self.ok {
            return Self::bail_frag();
        }
        self.link_with(&a.last, &b.first, budget);
        if !self.ok {
            return Self::bail_frag();
        }
        let nullable = a.nullable && b.nullable;
        let mut first = a.first;
        if a.nullable {
            first.extend(b.first.iter().copied());
        }
        let mut last = b.last;
        if b.nullable {
            last.extend(a.last.iter().copied());
        }
        NfaFrag {
            nullable,
            first,
            last,
        }
    }

    #[cfg(test)]
    pub(super) fn build_particle(&mut self, p: &'a Particle) -> NfaFrag {
        let mut budget = NfaBudget::for_builder(self);
        self.build_particle_with(p, &mut budget)
    }

    fn build_particle_with(&mut self, p: &'a Particle, budget: &mut NfaBudget) -> NfaFrag {
        if !budget.charge_step(&mut self.ok) {
            return Self::bail_frag();
        }
        let max = match p.max_occurs {
            MaxOccurs::Bounded(0) => return Self::bail_frag(),
            MaxOccurs::Bounded(n) => Some(n),
            MaxOccurs::Unbounded => None,
        };
        // Expand the occurrence range into copies so bounded counts stay *exact* (over-approximating
        // the base language would risk a false "subset" and thus a false-negative-free but unsound
        // acceptance). Cap the expansion to keep it small.
        let copies = max.unwrap_or(p.min_occurs);
        if copies > 16 {
            self.ok = false;
            return Self::bail_frag();
        }
        let mut acc: Option<NfaFrag> = None;
        for i in 0..copies {
            if !budget.charge_step(&mut self.ok) {
                return Self::bail_frag();
            }
            let mut f = self.build_term_with(&p.term, budget);
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When !self.ok, concat_with immediately returns bail_frag() with no side effects and the !self.ok check below returns bail_frag().")]
            !self.ok {
                return Self::bail_frag();
            }
            if i >= p.min_occurs {
                f.nullable = true; // optional copy
            }
            acc = Some(match acc {
                None => f,
                Some(a) => self.concat_with(a, f, budget),
            });
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When !self.ok, subsequent iterations stop at charge_step with no side effects, acc already holds bail_frag(), and any unbounded tail immediately stops at charge_step.")]
            !self.ok {
                return Self::bail_frag();
            }
        }
        let mut frag = acc.unwrap_or_else(Self::bail_frag);
        if max.is_none() {
            // Unbounded tail: a starred copy (0+ repetitions) after the required ones.
            let star = self.build_term_with(&p.term, budget);
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When !self.ok, link_with immediately returns with no side effects and the !self.ok check below returns bail_frag().")]
            !self.ok {
                return Self::bail_frag();
            }
            self.link_with(&star.last, &star.first, budget);
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When !self.ok, concat_with immediately returns bail_frag() with no side effects.")]
            !self.ok {
                return Self::bail_frag();
            }
            frag = self.concat_with(
                frag,
                NfaFrag {
                    nullable: true,
                    first: star.first,
                    last: star.last,
                },
                budget,
            );
        }
        frag
    }

    pub(super) fn build_group(&mut self, g: &'a Group) -> NfaFrag {
        let mut budget = NfaBudget::for_builder(self);
        self.build_group_with(g, &mut budget)
    }

    fn build_group_with(&mut self, g: &'a Group, budget: &mut NfaBudget) -> NfaFrag {
        if !budget.charge_step(&mut self.ok) {
            return Self::bail_frag();
        }
        match g.compositor {
            Compositor::Sequence => {
                let mut acc: Option<NfaFrag> = None;
                for p in &g.particles {
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When !self.ok, build_particle_with stops immediately at charge_step with no side effects and the !self.ok check below returns bail_frag().")]
                    !self.ok {
                        return Self::bail_frag();
                    }
                    let f = self.build_particle_with(p, budget);
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When !self.ok, f is bail_frag(), concat_with immediately returns bail_frag() with no side effects, and the loop terminates returning bail_frag().")]
                    !self.ok {
                        return Self::bail_frag();
                    }
                    acc = Some(match acc {
                        None => f,
                        Some(a) => self.concat_with(a, f, budget),
                    });
                }
                acc.unwrap_or_else(Self::bail_frag)
            }
            Compositor::Choice => {
                // An empty choice matches nothing (not even the empty string).
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For an empty choice the following loop performs no work and returns nullable=false with empty first/last vectors, exactly the explicit empty-choice fragment; neither path creates positions.")]
                g.particles.is_empty() {
                    return NfaFrag {
                        nullable: false,
                        first: vec![],
                        last: vec![],
                    };
                }
                let mut nullable = false;
                let mut first = Vec::new();
                let mut last = Vec::new();
                for p in &g.particles {
                    let f = self.build_particle_with(p, budget);
                    if !self.ok {
                        return Self::bail_frag();
                    }
                    nullable |= f.nullable;
                    first.extend(f.first);
                    last.extend(f.last);
                }
                NfaFrag {
                    nullable,
                    first,
                    last,
                }
            }
            // `all` is unordered (interleaving); its Glushkov NFA is not a simple concat/union, so
            // do not attempt the language check here.
            Compositor::All => {
                self.ok = false;
                Self::bail_frag()
            }
        }
    }
}

/// The expanded key (namespace + local name) of an element declaration, as the NFA alphabet symbol.
fn element_key(e: &ElementDecl) -> String {
    let mut k = e.namespace.as_deref().unwrap_or_default().to_string();
    k.push('\u{1f}');
    k.push_str(&e.name);
    k
}

/// Whether `L(derived) ⊆ L(base)` as element-name languages (XSD 1.1 cos-content-act-restrict),
/// or `None` when it cannot be decided soundly (a builder bailout, or an element type mismatch that
/// means matching names would still not be a valid restriction). Only ever returns `Some(true)` when
/// inclusion is *proven*, so a caller may use it solely to accept a restriction, never to reject one.
pub(super) fn content_language_subset(
    derived: &Content,
    base: &Content,
    ctx: &Ctx,
) -> Option<bool> {
    let (Content::Elements(dg), Content::Elements(bg)) = (derived, base) else {
        return None;
    };
    let mut db = NameNfaBuilder::new();
    let d = db.build_group(dg);
    if !db.ok {
        return None;
    }
    let mut bb = NameNfaBuilder::new();
    let b = bb.build_group(bg);
    if !bb.ok {
        return None;
    }
    // Name-language subset is necessary but not sufficient: a shared element name must also have a
    // type/nillable/block that validly restricts the base element's (NameAndTypeOK). If any shared
    // name is type-incompatible, we cannot conclude the restriction is valid — bail to the heuristic.
    let mut base_by_key: BTreeMap<&str, &ElementDecl> = BTreeMap::new();
    for (i, key) in bb.sym.iter().enumerate() {
        base_by_key.entry(key).or_insert(bb.decls[i]);
    }
    for (i, key) in db.sym.iter().enumerate() {
        if let Some(be) = base_by_key.get(key.as_str())
            && element_decl_incompatible(db.decls[i], be, ctx)
        {
            return None;
        }
    }
    Some(nfa_language_subset(&db, &d, &bb, &b))
}

/// Decide `L(d) ⊆ L(b)` for two Glushkov NFAs over element-name symbols, by a product search over
/// candidate position sets. A "candidate set" holds the positions that can match the *next* symbol;
/// matching a symbol yields the positions where the string ends (acceptance = matched ∩ last) and the
/// next candidate set = their FOLLOW. Inclusion fails if the derived model can read a symbol the base
/// cannot, or can accept a string the base rejects.
pub(super) fn nfa_language_subset(
    db: &NameNfaBuilder,
    d: &NfaFrag,
    bb: &NameNfaBuilder,
    b: &NfaFrag,
) -> bool {
    // Empty string.
    if d.nullable && !b.nullable {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    }
    let d_last: BTreeSet<usize> = d.last.iter().copied().collect();
    let b_last: BTreeSet<usize> = b.last.iter().copied().collect();
    let start = (d.first.clone(), b.first.clone());
    let mut seen: BTreeSet<(Vec<usize>, Vec<usize>)> = BTreeSet::new();
    let mut queue = vec![start];
    let mut guard = 0usize;
    while let Some((dcand, bcand)) = queue.pop() {
        guard += 1;
        if guard > 20_000 {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        } // give up rather than loop
        if !seen.insert((dcand.clone(), bcand.clone())) {
            continue;
        }
        // Every symbol the derived model can match from these candidates.
        let mut syms: BTreeSet<&str> = BTreeSet::new();
        for &p in &dcand {
            syms.insert(db.sym[p].as_str());
        }
        for sym in syms {
            let d_matched: Vec<usize> = dcand
                .iter()
                .copied()
                .filter(|&p| db.sym[p] == sym)
                .collect();
            let b_matched: Vec<usize> = bcand
                .iter()
                .copied()
                .filter(|&q| bb.sym[q] == sym)
                .collect();
            // The base cannot match this symbol here at all → derived accepts strings base rejects.
            if b_matched.is_empty() {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                    false;
            }
            // Derived accepts the string ending in `sym` but the base does not → not a subset.
            let d_acc = d_matched.iter().any(|p| d_last.contains(p));
            let b_acc = b_matched.iter().any(|q| b_last.contains(q));
            if d_acc && !b_acc {
                return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                false;
            }
            let dnext: Vec<usize> = {
                let mut s: BTreeSet<usize> = BTreeSet::new();
                for &p in &d_matched {
                    s.extend(db.follow[p].iter().copied());
                }
                s.into_iter().collect()
            };
            let bnext: Vec<usize> = {
                let mut s: BTreeSet<usize> = BTreeSet::new();
                for &q in &b_matched {
                    s.extend(bb.follow[q].iter().copied());
                }
                s.into_iter().collect()
            };
            queue.push((dnext, bnext));
        }
    }
    true
}

/// The effective root group of a content model, unwrapping synthetic single-particle group wrappers
/// (equivalent to their sole member per XSD's pointless-particle rules — including the occurrence
/// wrapper added by `wrap_root_occurs`), returning the group and its composed occurrence.
fn effective_root_group(content: &Content) -> Option<(&Group, u32, MaxOccurs)> {
    let Content::Elements(g) = content else {
        return None;
    };
    let (mut g, mut min, mut max) = (g, 1u32, MaxOccurs::Bounded(1));
    while g.particles.len() == 1 {
        if let Term::Group(inner) = &g.particles[0].term {
            min = min.saturating_mul(g.particles[0].min_occurs);
            max = mul_max(max, g.particles[0].max_occurs);
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The nested group walk must advance to its inner group.")]
            g = inner;
        } else {
            // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "The group-flattening loop must terminate at a non-wrapper.")]
            break;
        }
    }
    Some((g, min, max))
}

/// A particle reduced to the fields the restriction check needs: its term plus occurrence bounds.
#[derive(Clone, Copy)]
pub(super) struct Occ<'a> {
    pub(super) term: &'a Term,
    pub(super) min: u32,
    pub(super) max: MaxOccurs,
}

impl<'a> Occ<'a> {
    fn of(p: &'a Particle) -> Self {
        Occ {
            term: &p.term,
            min: p.min_occurs,
            max: p.max_occurs,
        }
    }
}

/// `true` only when the derived particle is *provably* not a valid restriction of the base one.
/// Occurrence is compared only between two matched element declarations (`NameAndTypeOK`, which is
/// unambiguous); group- and wildcard-level occurrence is left to the separate total-cardinality
/// check, whose bound is sound regardless of compositor/wrapper shape.
/// The `NameAndTypeOK` checks that do not depend on occurrence: nillable widening, type derivation,
/// `block` superset, and fixed-value preservation. Name/namespace and occurrence are checked
/// separately (they differ between the direct element-to-element case and the element-to-choice-
/// branch case).
fn element_decl_incompatible(re: &ElementDecl, be: &ElementDecl, ctx: &Ctx) -> bool {
    (re.nillable && !be.nillable)
        || element_type_not_derived(re, be, ctx)
        || element_type_derived_by_extension(re, be, ctx)
        || block_not_superset(re, be)
        // A base element's fixed value must be preserved unchanged by a restriction (XSD
        // NameAndTypeOK; XSTS Particles_w3c/particlesIk024).
        || be.fixed.as_ref().is_some_and(|bf| {
            re.fixed
                .as_ref()
                .is_none_or(|rf| rf.split_whitespace().ne(bf.split_whitespace()))
        })
}

/// Whether element `member_local` is a member of base element `be`'s substitution group: its
/// `substitutionGroup` affiliation chain reaches `be`, and no intermediate head blocks substitution
/// (`block="substitution"`). Namespace-blind on the head chain (sound for the self-contained
/// substitution cases these rules target). Used by Particle Valid (Restriction) to decide whether a
/// differently-named derived element may restrict a base element by substitution.
pub(super) fn element_substitutes_for(
    ctx: &Ctx,
    member_local: &str,
    be: &ElementDecl,
    depth: u32,
    visited: &mut BTreeSet<String>,
) -> bool {
    if !ctx.admit_derivation_depth(depth as usize) {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    let Some(&(idx, node)) = ctx.elements.get(member_local) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    let Some(sg) = attr(
        NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
        "substitutionGroup",
    ) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    sg.split_whitespace().any(|head| {
        let h = local_ref(head);
        let Some(&(hidx, hnode)) = ctx.elements.get(h) else {
            return false;
        };
        // To substitute for a head, the head must not disallow substitution.
        if parse_derivation_set(
            attr(
                NodeRef::new(ctx.doc(hidx) as &dyn Navigator, hnode),
                "block",
            )
            .as_deref(),
        )
        .substitution
        {
            return false;
        }
        if h == be.name {
            return true;
        }
        // Affiliation is a DAG, not a tree (XSD 1.1 allows several heads), so a head already
        // explored cannot yield a different answer. Without this the walk is exponential in the
        // number of levels — 3.5 KB of schema took ~35 s.
        visited.insert(h.to_string()) && element_substitutes_for(ctx, h, be, depth + 1, visited)
    })
}

/// Strength ordering of a wildcard's `processContents` for restriction: `strict` (2) is the
/// strongest, then `lax` (1), then `skip` (0). A restriction may not lower it.
pub(super) fn process_contents_rank(p: ProcessContents) -> u8 {
    match p {
        ProcessContents::Strict => 2,
        ProcessContents::Lax => 1,
        ProcessContents::Skip => 0,
    }
}

pub(super) fn particle_restriction_invalid(r: Occ, b: Occ, ctx: &Ctx, depth: u32) -> bool {
    if !ctx.admit_derivation_depth(depth as usize) {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
            false;
    }
    // A single-particle group with a non-unit occurrence is *not* a pointless wrapper (it cannot
    // fold into its sole member), so it cannot restrict a single base element — no §3.9.6 Particle
    // Valid (Restriction) mapping exists (XSTS Particles_w3c/particlesHb011). `normalize_term` below
    // would otherwise unwrap it to its member and mis-accept.
    if let Term::Group(rg) = r.term
        && rg.particles.len() == 1
        && !(r.min == 1 && matches!(r.max, MaxOccurs::Bounded(1)))
        && matches!(normalize_term(b.term), Term::Element(_))
    {
        return true;
    }
    let r_term = normalize_term(r.term);
    let b_term = normalize_term(b.term);
    match (r_term, b_term) {
        (Term::Element(re), Term::Element(be)) => {
            let name_match = re.name == be.name && re.namespace == be.namespace;
            // A derived element with a different name may only restrict the base element if it is a
            // member of the base element's substitution group (respecting `block="substitution"` on
            // any intermediate head — XSTS Element_w3c/elemZ027c). An element carrying a
            // `substitutionGroup` is not accepted merely for having one; membership is verified.
            let substitutes = if name_match || re.substitution_group.is_empty() {
                false
            } else {
                element_substitutes_for(ctx, &re.name, be, 0, &mut BTreeSet::new())
            };
            !occ_subset(r.min, r.max, b.min, b.max)
                || (!name_match && !substitutes)
                || element_decl_incompatible(re, be, ctx)
        }
        (Term::Element(re), Term::Any(bw)) => {
            !wildcard_permits(bw, re.namespace.as_deref(), ctx.target_ns.as_deref())
        }
        (Term::Any(rw), Term::Any(bw)) => {
            !wildcard_ns_subset(&rw.namespace, &bw.namespace, ctx.target_ns.as_deref())
                // A restriction may not weaken a wildcard's processContents: R must be identical or
                // *stronger* than B (strict > lax > skip) — turning strict/lax validation into a
                // weaker mode is invalid (XSD Particle Derivation OK (Any:Any); XSTS
                // Wildcards_w3c/wildZ008,wildZ009 and Particles_w3c/particlesOb001,Ob002,…).
                || process_contents_rank(rw.process) < process_contents_rank(bw.process)
        }
        // A wildcard or a group can never restrict a single element.
        (Term::Any(_) | Term::Group(_), Term::Element(_)) => true,
        (Term::Group(rg), Term::Any(bw)) => {
            let mut elements = Vec::new();
            let mut wildcards = Vec::new();
            collect_terms(rg, &mut elements, &mut wildcards);
            elements
                .iter()
                .any(|e| !wildcard_permits(bw, e.namespace.as_deref(), ctx.target_ns.as_deref()))
                || wildcards.iter().any(|w| {
                    !wildcard_ns_subset(&w.namespace, &bw.namespace, ctx.target_ns.as_deref())
                })
        }
        // A lone element/wildcard restricting a multi-particle group (e.g. one branch of a base
        // choice) cannot be decided here without a full mapping — stay lenient.
        (Term::Element(re), Term::Group(bg))
            if bg.compositor == Compositor::Choice
                && re.substitution_group.is_empty()
                && bg
                    .particles
                    .iter()
                    .all(|p| matches!(normalize_term(&p.term), Term::Element(_))) =>
        {
            // Recurse maps this derived element onto the base choice. It restricts the branch of
            // the same name, so (a) it must be a valid restriction of that branch's declaration —
            // type/`block`/fixed/nillable (XSTS particlesL014/L019/L022 re-enable a blocked
            // derivation) — and (b) the occurrence bound depends on the version. XSD 1.1's semantic
            // subsumption lets the repeating choice produce (its repetition max) × (the matching
            // branch's max) occurrences of the element; XSD 1.0's syntactic RecurseAsIfGroup maps
            // the element to a *single* branch, so its max must fit that branch alone — a larger
            // derived max is invalid in 1.0 even though valid in 1.1 (XSTS Particles_w3c/particlesL004
            // invalid in both; particlesZ001 invalid in 1.0, valid in 1.1). An unmatched name is
            // left lenient (substitution/imports).
            let (_, gmax) = effective_group_occ(
                b.term,
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only the maximum occurrence result is used; changing the minimum input cannot affect the independently computed maximum.")]
                0, b.max,
            );
            let xsd11 = ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11;
            let mut cmax: Option<MaxOccurs> = None;
            let mut decl_bad = false;
            for p in &bg.particles {
                if let Term::Element(be) = normalize_term(&p.term)
                    && be.name == re.name
                    && be.namespace == re.namespace
                {
                    cmax = Some(match cmax {
                        Some(c) if max_le(p.max_occurs, c) => c,
                        _ => p.max_occurs,
                    });
                    decl_bad |= element_decl_incompatible(re, be, ctx);
                }
            }
            // A derived element that matches no branch by name cannot be a valid restriction of the
            // choice: this arm is already gated to a derived element with no `substitutionGroup`, so
            // it cannot correspond to a branch by substitution either (XSTS Particles_w3c/particlesL009).
            decl_bad
                || cmax.is_none_or(|c| {
                    let bound = if xsd11 { mul_max(gmax, c) } else { c };
                    !max_le(r.max, bound)
                })
        }
        (Term::Element(re), Term::Group(_)) => {
            element_restricts_sequence_invalid(re, r.min, b, ctx, false)
        }
        (Term::Any(_), Term::Group(_)) => false,
        (Term::Group(rg), Term::Group(bg)) => {
            let r_occ = effective_group_occ(r.term, r.min, r.max);
            let b_occ = effective_group_occ(b.term, b.min, b.max);
            group_group_invalid(rg, bg, r_occ, b_occ, ctx, depth)
        }
    }
}

/// A derived element restricting a base all-element `sequence` (`RecurseAsIfGroup`): the homogeneous
/// derived element cannot produce a differently-named required base member, must be a valid
/// restriction of the matching member's declaration, and must occur at least as many times as the
/// base sequence minimally requires it (XSTS `Particles_w3c`/particlesM001). Only a sound necessary
/// condition; unmatched names / substitution are left lenient.
pub(super) fn element_restricts_sequence_invalid(
    re: &ElementDecl,
    r_min: u32,
    b: Occ,
    ctx: &Ctx,
    strict: bool,
) -> bool {
    let Term::Group(bg) = normalize_term(b.term) else {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
            false;
    };
    if bg.compositor != Compositor::Sequence || !re.substitution_group.is_empty() {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
            false;
    }
    let Some(base_elements): Option<Vec<&ElementDecl>> = bg
        .particles
        .iter()
        .map(|p| match normalize_term(&p.term) {
            Term::Element(e) => Some(e),
            _ => None,
        })
        .collect()
    else {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
            false;
    };
    let (gmin, _) = effective_group_occ(b.term, b.min, b.max);
    let mut required_re_per_rep: u32 = 0;
    let mut decl_bad = false;
    let mut matched = false;
    let mut other_required = false;
    for (p, be) in bg.particles.iter().zip(base_elements) {
        if be.name != re.name || be.namespace != re.namespace {
            if p.min_occurs >= 1 {
                other_required = true;
            }
            continue;
        }
        matched = true;
        if p.min_occurs >= 1 {
            required_re_per_rep += 1;
        }
        decl_bad |= element_decl_incompatible(re, be, ctx);
    }
    if !matched {
        // In a choice-branch mapping an element that names no member of the base sequence cannot
        // restrict that branch (substitution is gated out), so the mapping is invalid and the
        // caller must try another branch. In a sequence Recurse this is left lenient.
        return strict;
    }
    // In a choice-branch (RecurseLax) mapping the homogeneous element must produce the *whole* base
    // branch, so a differently-named required member it cannot produce makes it invalid (XSTS
    // particlesM034). In a sequence Recurse the other base members are matched by the derived
    // element's siblings, so that cross-member check is unsound there and is gated behind `strict`.
    decl_bad || (strict && other_required) || r_min < gmin.saturating_mul(required_re_per_rep)
}

/// The effective repetition occurrence of a particle at the level of its innermost multi-particle
/// group, multiplying through single-particle group wrappers (mirrors `normalize_term`, which
/// discards this occurrence).
fn effective_group_occ(term: &Term, min: u32, max: MaxOccurs) -> (u32, MaxOccurs) {
    let (mut t, mut mn, mut mx) = (term, min, max);
    loop {
        if let Term::Group(g) = t
            && g.particles.len() == 1
        {
            mn = mn.saturating_mul(g.particles[0].min_occurs);
            mx = mul_max(mx, g.particles[0].max_occurs);
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The term walk must advance to the nested term.")]
            t = &g.particles[0].term;
            continue;
        }
        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "The term walk must terminate at a non-wrapper.")]
        break;
    }
    (mn, mx)
}

/// A derived `sequence` restricting a base `all` (`RecurseUnordered`): every derived particle must
/// restrict some base particle, AND every *required* base all-member must remain producible —
/// dropping a required base element makes L(derived) ⊄ L(base) (XSTS `saxonData` All/all214). A
/// derived wildcard is valid when it is a subset of the *union* of the base's wildcards, not only
/// of a single one (XSTS Wild/wild049).
fn sequence_restricts_all_invalid(rg: &Group, bg: &Group, ctx: &Ctx, depth: u32) -> bool {
    if base_all_required_uncovered(rg, bg) {
        return true;
    }

    let base_wilds: Vec<&Wildcard> = bg
        .particles
        .iter()
        .filter_map(|p| match normalize_term(&p.term) {
            Term::Any(w) => Some(w),
            _ => None,
        })
        .collect();

    // A derived sequence restricting a base `all` may nest groups (e.g. a `choice` of base
    // all-members); flatten to the leaf element/wildcard particles so each is checked against the
    // base members individually (XSTS All/all234). Reporting invalid only when a leaf restricts
    // *no* base particle keeps this a sound necessary condition that never rejects a valid
    // restriction.
    let mut leaves: Vec<&Particle> = Vec::new();
    collect_leaf_particles(rg, &mut leaves);

    leaves.iter().any(|rp| {
        if matches!(rp.max_occurs, MaxOccurs::Bounded(0)) {
            return false;
        }
        if let Term::Any(dw) = normalize_term(&rp.term) {
            !base_wilds
                .iter()
                .any(|bw| wildcard_is_valid_restriction(dw, bw, ctx.target_ns.as_deref()))
                && !wildcard_subset_of_union(dw, &base_wilds, ctx.target_ns.as_deref())
        } else {
            bg.particles
                .iter()
                .all(|bp| particle_restriction_invalid(Occ::of(rp), Occ::of(bp), ctx, depth + 1))
        }
    })
}

/// A derived `sequence` restricting a base `choice` (`MapAndSum`).
///
/// Clause 1: every derived particle must be a valid restriction of some base branch, producing that
/// *whole* branch — so a derived element mapped to a base sequence-group branch uses the strict
/// element-onto-sequence check (it must produce every required member, which a single element
/// cannot; XSTS `Group_w3c/groupH021v`).
///
/// Clause 2 (XSD 1.0 only): the pair (R.min × n, R.max × n) — where n is the number of derived
/// particles — must be a valid occurrence-restriction of the base choice's (min, max); a
/// single-branch base choice with a repeated group derived branch whose summed minimum is below the
/// base minimum fails this (XSTS `Particles_w3c/particlesZ024`, invalid in XSD 1.0, valid in 1.1).
///
/// Both are sound necessary conditions.
fn sequence_restricts_choice_invalid(
    rg: &Group,
    bg: &Group,
    r_occ: (u32, MaxOccurs),
    b_occ: (u32, MaxOccurs),
    ctx: &Ctx,
    depth: u32,
) -> bool {
    let clause1 = rg.particles.iter().any(|rp| {
        !matches!(rp.max_occurs, MaxOccurs::Bounded(0))
            && bg.particles.iter().all(|bp| {
                if let Term::Element(re) = normalize_term(&rp.term)
                    && matches!(normalize_term(&bp.term),
                        Term::Group(grp) if grp.compositor == Compositor::Sequence)
                {
                    element_restricts_sequence_invalid(re, rp.min_occurs, Occ::of(bp), ctx, true)
                } else {
                    particle_restriction_invalid(Occ::of(rp), Occ::of(bp), ctx, depth + 1)
                }
            })
    });
    if clause1 {
        return true;
    }

    if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10 {
        let n = saturating_particle_count(rg.particles.len());
        let total_min = r_occ.0.saturating_mul(n);
        let total_max = mul_max(r_occ.1, MaxOccurs::Bounded(n));
        if total_min < b_occ.0 || !max_le(total_max, b_occ.1) {
            return true;
        }
    }

    false
}

/// The compositor-pair cases of Particle Valid (Restriction) between two model groups. `r_occ`/`b_occ`
/// are the derived/base groups' *effective* occurrence ranges (multiplied through any pointless
/// single-particle wrappers), used by the XSD 1.0 `MapAndSum` occurrence-sum clause.
pub(super) fn group_group_invalid(
    rg: &Group,
    bg: &Group,
    r_occ: (u32, MaxOccurs),
    b_occ: (u32, MaxOccurs),
    ctx: &Ctx,
    depth: u32,
) -> bool {
    // A single-particle group (any compositor) is equivalent to its sole member (pointless-particle
    // rule), so when both sides reduce to one particle compare the members directly — this crosses
    // compositor kinds, e.g. a one-branch `choice` restricting a one-element `sequence` (XSTS
    // Element_w3c/elemZ027c), which the compositor-pair arms below otherwise leave lenient. A
    // `maxOccurs="0"` particle never occurs (it is filtered by the sequence matcher), so exclude it
    // and fall through to the general logic (XSTS Particles_w3c/particlesJq010).
    if rg.particles.len() == 1
        && bg.particles.len() == 1
        && !matches!(rg.particles[0].max_occurs, MaxOccurs::Bounded(0))
        && !matches!(bg.particles[0].max_occurs, MaxOccurs::Bounded(0))
    {
        return particle_restriction_invalid(
            Occ::of(&rg.particles[0]),
            Occ::of(&bg.particles[0]),
            ctx,
            depth + 1,
        );
    }
    match (rg.compositor, bg.compositor) {
        // A sequence restricting a sequence: an order-preserving mapping into the base must exist,
        // with skipped base particles emptiable or wildcards (Recurse).
        (Compositor::Sequence, Compositor::Sequence) => {
            !seq_ordered_match(&rg.particles, &bg.particles, ctx, depth)
        }
        // An `all` restricting an `all`: in XSD 1.1 the mapping is order-*independent* (`all` is
        // unordered), so match derived to base particles by name/restriction regardless of order
        // (XSTS Particles_w3c/particlesS002, All/all201); XSD 1.0 keeps the order-preserving Recurse.
        (Compositor::All, Compositor::All) => {
            if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11 {
                all_all_invalid(rg, bg, ctx, depth)
            } else {
                !seq_ordered_match(&rg.particles, &bg.particles, ctx, depth)
            }
        }
        // A choice restricting a choice: an order-preserving injective mapping of the derived
        // branches into the base branches must exist, each a valid restriction (RecurseLax; base
        // branches may be freely dropped, but derived branches may not be reordered — XSTS
        // Particles_w3c/particlesT002).
        (Compositor::Choice, Compositor::Choice) => {
            !choice_lax_match(&rg.particles, &bg.particles, ctx, depth)
        }
        // Sequence restricting an `all`: every derived particle must restrict some base particle,
        // AND every *required* base all-member must remain producible — dropping a required base
        // element makes L(derived) ⊄ L(base) (RecurseUnordered; XSTS saxonData All/all214). A derived
        // wildcard is valid when it is a subset of the *union* of the base's wildcards, not only of a
        // single one (XSTS Wild/wild049).
        // Sequence restricting an `all` (RecurseUnordered).
        (Compositor::Sequence, Compositor::All) => {
            sequence_restricts_all_invalid(rg, bg, ctx, depth)
        }
        // Sequence restricting a choice (MapAndSum).
        (Compositor::Sequence, Compositor::Choice) => {
            sequence_restricts_choice_invalid(rg, bg, r_occ, b_occ, ctx, depth)
        }
        // The remaining compositor pairs are not among the allowed mappings of Particle Valid
        // (Restriction) (which is syntactic): a derived `all` may only restrict an `all`, and a
        // derived `choice` only a `choice` — so `all`→`sequence`/`choice` and `choice`→`sequence`/
        // `all` are always invalid. Guarded to genuine multi-particle groups so pointless
        // single-member groups (equivalent to their sole member) are left alone (XSTS
        // Particles_w3c/particlesHb006,particlesHb007,particlesHb009).
        (Compositor::All, Compositor::Sequence | Compositor::Choice)
        | (Compositor::Choice, Compositor::Sequence) => {
            rg.particles.len() >= 2 && bg.particles.len() >= 2
        }
        // A derived `choice` restricting a base `all` has no structural case in XSD 1.0 (always
        // invalid), but under XSD 1.1's semantic restriction it is valid when every choice branch is
        // subsumed by the base `all` (XSTS saxonData All/all231,all232).
        (Compositor::Choice, Compositor::All) => {
            if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11 {
                choice_restricts_all_invalid(rg, bg)
            } else {
                rg.particles.len() >= 2 && bg.particles.len() >= 2
            }
        }
    }
}

/// Collect the leaf element/wildcard particles of a group, descending into nested groups, so a
/// derived model that nests groups (e.g. a `sequence` containing a `choice`) can be checked
/// particle-by-particle against a base `all`'s members.
fn collect_leaf_particles<'a>(g: &'a Group, out: &mut Vec<&'a Particle>) {
    for p in &g.particles {
        match &p.term {
            Term::Group(inner) => collect_leaf_particles(inner, out),
            _ => out.push(p),
        }
    }
}

/// Whether a derived group that restricts a base `xs:all` fails to keep every *required* base member
/// producible: a base all-member that is a required (`minOccurs` > 0) element absent from the derived
/// group's element names makes the derived language not a subset of the base's. Conservative — a
/// derived wildcard (which could produce the name) or a substitutable base head defers to valid, so
/// no valid restriction is rejected (XSTS saxonData All/all214).
pub(super) fn base_all_required_uncovered(derived: &Group, base_all: &Group) -> bool {
    let mut elems: Vec<&ElementDecl> = Vec::new();
    let mut wilds: Vec<&Wildcard> = Vec::new();
    collect_terms(derived, &mut elems, &mut wilds);
    if !wilds.is_empty() {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    let names: BTreeSet<&str> = elems.iter().map(|e| e.name.as_str()).collect();
    base_all.particles.iter().any(|bp| {
        !matches!(bp.max_occurs, MaxOccurs::Bounded(0))
            && bp.min_occurs > 0
            && matches!(&bp.term, Term::Element(e)
                if e.substitution_group.is_empty() && !names.contains(e.name.as_str()))
    })
}

/// Whether a derived `choice` is *not* a valid restriction of a base `all` under XSD 1.1's semantic
/// restriction. Every derived choice branch, flattened to its element occurrences, must be an
/// instance the base `all` accepts: each element it produces must exist in the base with the branch
/// range inside the base range, and every element the base `all` requires (`minOccurs` > 0) must be
/// produced by the branch. Conservative — a branch containing a wildcard or a non-flattenable nested
/// group defers to valid, so no valid restriction is rejected (XSTS saxonData All/all231,all232).
pub(super) fn choice_restricts_all_invalid(rg: &Group, bg: &Group) -> bool {
    // Base `all` element ranges by name; a non-element base particle makes the base non-flat -> defer.
    let mut base: BTreeMap<&str, (u64, Option<u64>)> = BTreeMap::new();
    for p in &bg.particles {
        let Term::Element(e) = normalize_term(&p.term) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        let max = match p.max_occurs {
            MaxOccurs::Bounded(n) => Some(u64::from(n)),
            MaxOccurs::Unbounded => None,
        };
        base.insert(e.name.as_str(), (u64::from(p.min_occurs), max));
    }
    for rp in rg
        .particles
        .iter()
        .filter(|p| !matches!(p.max_occurs, MaxOccurs::Bounded(0)))
    {
        // Flatten the branch to summed element occurrences; give up (defer) on anything non-element.
        let mut branch: BTreeMap<&str, (u64, Option<u64>)> = BTreeMap::new();
        if !flatten_branch_elements(rp, 1, Some(1), &mut branch) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        }
        // Every element the branch produces must be within the base's range for that name.
        for (name, (bmin, bmax)) in &branch {
            let Some((base_min, base_max)) = base.get(name) else {
                return true;
            };
            if *bmin < *base_min {
                return true;
            }
            if let (Some(bmax), Some(base_max)) = (bmax, base_max)
                && *bmax > *base_max
            {
                return true;
            }
        }
        // Every base element the `all` requires must be produced by the branch.
        for (name, (base_min, _)) in &base {
            if *base_min > 0 && !branch.contains_key(name) {
                return true;
            }
        }
    }
    false
}

/// Flatten a particle into summed element occurrences (name -> (min, max)), scaled by an enclosing
/// occurrence. Returns false when the particle contains a wildcard or an unbounded-choice shape that
/// cannot be soundly summed. `inherited_max = None` means unbounded.
pub(super) fn flatten_branch_elements<'a>(
    particle: &'a Particle,
    inherited_min: u64,
    inherited_max: Option<u64>,
    out: &mut BTreeMap<&'a str, (u64, Option<u64>)>,
) -> bool {
    let pmax = match particle.max_occurs {
        MaxOccurs::Bounded(n) => Some(u64::from(n)),
        MaxOccurs::Unbounded => None,
    };
    let min = inherited_min.saturating_mul(u64::from(particle.min_occurs));
    let max = inherited_max.zip(pmax).map(|(a, b)| a.saturating_mul(b));
    match normalize_term(&particle.term) {
        Term::Element(e) => {
            let entry = out.entry(e.name.as_str()).or_insert((0, Some(0)));
            entry.0 = entry.0.saturating_add(min);
            entry.1 = entry.1.zip(max).map(|(a, b)| a.saturating_add(b));
            true
        }
        // A sequence/all produces all its members; a choice is ambiguous to sum, so defer.
        Term::Group(g) if matches!(g.compositor, Compositor::Sequence | Compositor::All) => g
            .particles
            .iter()
            .all(|p| flatten_branch_elements(p, min, max, out)),
        _ => false,
    }
}

/// Whether a derived `all` is *not* a valid restriction of a base `all` (order-independent Recurse):
/// every occurring derived particle must be a valid restriction of some base particle, and every
/// required (non-emptiable) base particle must be covered by some derived particle. Conservative —
/// it only reasons about all-element groups and defaults to "valid" for anything with nested groups
/// or wildcards, so no valid restriction is rejected (XSTS `Particles_w3c/particlesS002`, All/all201).
pub(super) fn all_all_invalid(rg: &Group, bg: &Group, ctx: &Ctx, depth: u32) -> bool {
    /// Each particle with the local name of the element it normalizes to, or `None` when one of
    /// them is not an element.
    fn element_particles(g: &Group) -> Option<Vec<(&str, &Particle)>> {
        g.particles
            .iter()
            .map(|p| match normalize_term(&p.term) {
                Term::Element(e) => Some((e.name.as_str(), p)),
                _ => None,
            })
            .collect()
    }
    fn by_name<'g>(particles: &[(&'g str, &'g Particle)]) -> BTreeMap<&'g str, Vec<&'g Particle>> {
        let mut index: BTreeMap<&str, Vec<&Particle>> = BTreeMap::new();
        for &(name, p) in particles {
            index.entry(name).or_default().push(p);
        }
        index
    }
    let (Some(derived), Some(base)) = (element_particles(rg), element_particles(bg)) else {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    };
    // If a derived element is a member of the substitution group of a base element, the sound
    // subsumption is a substitution-group MapAndSum: the derived members that substitute for one
    // base element sum into that element's occurrence range (XSD 1.1 §3.9.6 clause 2.1 treats a
    // substitution-group affiliation as a choice of its members; XSTS saxonData All/all221,all224n,
    // all226). Route to the occurrence-summing check when any derived element substitutes a base one.
    let base_heads = BaseHeads::new(ctx, base.iter().map(|&(name, _)| name));
    let substitution_involved = derived
        .iter()
        .any(|&(name, _)| base_heads.substituted(ctx, name).0 > 0);
    if substitution_involved {
        return all_all_substitution_invalid(rg, bg, ctx);
    }
    // Past that route no derived element substitutes for a differently-named base element, so a
    // pair with different local names is never a valid restriction, and each particle is compared
    // only with the same-named particles of the other group.
    let base_by_name = by_name(&base);
    // Every occurring derived particle must restrict some base particle (same name, valid
    // occurrence) — otherwise it introduces content absent from the base.
    for &(name, rp) in derived
        .iter()
        .filter(|(_, p)| !matches!(p.max_occurs, MaxOccurs::Bounded(0)))
    {
        if base_by_name.get(name).is_none_or(|bps| {
            bps.iter()
                .all(|bp| particle_restriction_invalid(Occ::of(rp), Occ::of(bp), ctx, depth + 1))
        }) {
            return true;
        }
    }
    // Every required base particle must be covered by some derived particle — otherwise the derived
    // model cannot always produce content the base mandates.
    let derived_by_name = by_name(&derived);
    for &(name, bp) in &base {
        if !particle_emptiable(bp)
            && derived_by_name.get(name).is_none_or(|rps| {
                rps.iter().all(|rp| {
                    particle_restriction_invalid(Occ::of(rp), Occ::of(bp), ctx, depth + 1)
                })
            })
        {
            return true;
        }
    }
    false
}

/// Whether a derived `all` is *not* a valid restriction of a base `all` when substitution-group
/// members are involved (XSD 1.1 §3.9.6 clause 2.1: a base element that is a substitution-group
/// affiliation acts as a choice of its members). Each occurring derived element maps to the base
/// element it *is* or *substitutes for*; the derived occurrences mapping to one base element sum,
/// and that summed range must be a valid restriction of the base element's range (Occurrence Range
/// OK). Conservative: an ambiguous mapping (a derived element substitutes for several base elements)
/// defers to valid (XSTS saxonData All/all221 valid, all224n invalid — sum's max exceeds base max).
pub(super) fn all_all_substitution_invalid(rg: &Group, bg: &Group, ctx: &Ctx) -> bool {
    let occ = |p: &Particle| -> (u64, Option<u64>) {
        (
            u64::from(p.min_occurs),
            match p.max_occurs {
                MaxOccurs::Bounded(n) => Some(u64::from(n)),
                MaxOccurs::Unbounded => None,
            },
        )
    };
    // Base element particles as (name, min, max).
    let bases: Vec<(&str, u64, Option<u64>)> = bg
        .particles
        .iter()
        .filter_map(|p| {
            if let Term::Element(e) = normalize_term(&p.term) {
                Some((e.name.as_str(), occ(p).0, occ(p).1))
            } else {
                None
            }
        })
        .collect();
    // Accumulate the summed (min, max) of derived occurrences mapping to each base element.
    let mut sums: BTreeMap<&str, (u64, Option<u64>)> = bases
        .iter()
        .map(|(n, _, _)| (*n, (0u64, Some(0u64))))
        .collect();
    let base_heads = BaseHeads::new(ctx, bases.iter().map(|&(name, _, _)| name));
    for rp in rg
        .particles
        .iter()
        .filter(|p| !matches!(p.max_occurs, MaxOccurs::Bounded(0)))
    {
        let Term::Element(re) = normalize_term(&rp.term) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        // The base element(s) this derived element maps to: same name, or a base element it
        // substitutes for.
        let own = base_heads.own(&re.name);
        let (substituted, first) = base_heads.substituted(ctx, &re.name);
        let head = if own > 0 {
            Some(re.name.as_str())
        } else {
            first
        };
        match (own + substituted, head) {
            // A derived element that maps to no base element introduces content absent from the base.
            (0, _) => return true,
            (1, Some(head)) => {
                let (rmin, rmax) = occ(rp);
                let entry = sums.get_mut(head).expect("base head present");
                entry.0 = entry.0.saturating_add(rmin);
                entry.1 = entry.1.zip(rmax).map(|(a, b)| a.saturating_add(b));
            }
            // Ambiguous mapping: defer to valid rather than reason unsoundly.
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "This single return-only arm returns false, exactly the bool default")]
            _ => return false,
        }
    }
    // Each base element's summed derived range must be a valid restriction of its own range
    // (Occurrence Range OK): the sum's minimum may not fall below the base minimum, nor its maximum
    // rise above the base maximum.
    for (name, bmin, bmax) in &bases {
        let (smin, smax) = sums[name];
        if smin < *bmin {
            return true;
        }
        if let (Some(smax), Some(bmax)) = (smax, *bmax)
            && smax > bmax
        {
            return true;
        }
    }
    false
}

/// Whether an order-preserving injective mapping of the derived choice branches into the base
/// choice branches exists, each derived branch a valid restriction of its image (`RecurseLax`). Base
/// branches may be skipped; derived branches that can never occur are dropped.
fn choice_lax_match(r: &[Particle], b: &[Particle], ctx: &Ctx, depth: u32) -> bool {
    let derived: Vec<&Particle> = r
        .iter()
        .filter(|p| !matches!(p.max_occurs, MaxOccurs::Bounded(0)))
        .collect();
    // XSD 1.1 restriction is semantic (cos-content-act-restrict): a choice is unordered, so a
    // derived branch may restrict *any* base branch regardless of position. XSD 1.0's RecurseLax
    // requires an order-preserving mapping (XSTS Particles_w3c/particlesT002,particlesT009 are
    // invalid under 1.0 but valid under 1.1).
    if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11 {
        return !choice_unordered_invalid(&derived, b, ctx, depth);
    }
    ChoiceMapping {
        r: &derived,
        b,
        ctx,
        depth,
    }
    .maps_from(0, 0)
}

/// Whether a derived `choice` is *not* a valid restriction of a base `choice` under XSD 1.1's
/// order-independent (semantic) restriction: every occurring derived branch must be a valid
/// restriction of *some* base branch. Conservative — a derived branch that restricts some base
/// branch is accepted, so no valid restriction is rejected.
fn choice_unordered_invalid(r: &[&Particle], b: &[Particle], ctx: &Ctx, depth: u32) -> bool {
    r.iter().any(|rp| {
        b.iter().all(|bp| {
            if let Term::Element(re) = normalize_term(&rp.term)
                && matches!(normalize_term(&bp.term), Term::Group(grp) if grp.compositor == Compositor::Sequence)
            {
                element_restricts_sequence_invalid(re, rp.min_occurs, Occ::of(bp), ctx, true)
            } else {
                particle_restriction_invalid(Occ::of(rp), Occ::of(bp), ctx, depth + 1)
            }
        })
    })
}

fn saturating_particle_count(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
pub(super) fn choice_lax_from(
    r: &[&Particle],
    b: &[Particle],
    i: usize,
    j: usize,
    ctx: &Ctx,
    depth: u32,
) -> bool {
    ChoiceMapping { r, b, ctx, depth }.maps_from(i, j)
}

/// The invariants of one injective choice-branch mapping search. `depth` is deliberately constant
/// across the search — only the two cursors move — so it is held here rather than threaded through
/// every recursive call, where a stray adjustment to it would silently spend the derivation budget.
struct ChoiceMapping<'a> {
    r: &'a [&'a Particle],
    b: &'a [Particle],
    ctx: &'a Ctx,
    depth: u32,
}

impl ChoiceMapping<'_> {
    fn maps_from(&self, i: usize, j: usize) -> bool {
        if i == self.r.len() {
            return true;
        }
        if j == self.b.len() {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        }
        // In a choice-branch mapping a derived element restricts the *whole* base branch, so use the
        // strict element-onto-sequence check (which rejects a differently-named required member the
        // homogeneous element cannot produce — XSTS particlesM034).
        let bad = if let Term::Element(re) = normalize_term(&self.r[i].term)
            && matches!(normalize_term(&self.b[j].term), Term::Group(grp) if grp.compositor == Compositor::Sequence)
        {
            element_restricts_sequence_invalid(
                re,
                self.r[i].min_occurs,
                Occ::of(&self.b[j]),
                self.ctx,
                true,
            )
        } else {
            particle_restriction_invalid(
                Occ::of(self.r[i]),
                Occ::of(&self.b[j]),
                self.ctx,
                self.depth + 1,
            )
        };
        if !bad && self.maps_from(i + 1, j + 1) {
            return true;
        }
        self.maps_from(i, j + 1)
    }
}

/// Whether an order-preserving mapping of the derived sequence into the base sequence exists. A
/// base particle may be skipped when it is emptiable or a wildcard, and a base wildcard may absorb
/// several consecutive derived particles. Derived particles that can never occur are dropped.
fn seq_ordered_match(r: &[Particle], b: &[Particle], ctx: &Ctx, depth: u32) -> bool {
    let mut derived: Vec<&Particle> = Vec::new();
    let mut base: Vec<&Particle> = Vec::new();
    // Pointless-particle elimination surfaces an arity mismatch (more derived particles than the
    // base can absorb) that makes a restriction invalid under XSD 1.0's *syntactic* Recurse. Under
    // XSD 1.1 restriction is *semantic* (L(derived) ⊆ L(base)), where wrapping particles in a
    // pointless group is harmless, so only flatten for 1.0 (XSTS Particles_w3c/particlesZ023,Z028
    // are invalid in 1.0 but valid in 1.1). For 1.1 keep the plain never-occurs filter.
    if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10 {
        flatten_sequence_particles(
            r,
            &mut derived,
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "flatten_sequence_particles is iterative and never reads its _depth parameter.")]
            0,
        );
        flatten_sequence_particles(
            b, &mut base,
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "flatten_sequence_particles is iterative and never reads its _depth parameter.")]
            0,
        );
    } else {
        derived.extend(
            r.iter()
                .filter(|p| !matches!(p.max_occurs, MaxOccurs::Bounded(0))),
        );
        base.extend(
            b.iter()
                .filter(|p| !matches!(p.max_occurs, MaxOccurs::Bounded(0))),
        );
    }
    // A memo of exhausted `(i, j)` states. Without it the three-way branch (absorb into a base
    // wildcard / consume the base particle / skip an emptiable base particle) revisits the same
    // states exponentially often: a 1.4 KB schema took ~37 s.
    let mut failed = BTreeSet::new();
    SeqMatch {
        r: &derived,
        b: &base,
        ctx,
        depth,
        failed: &mut failed,
    }
    .matches_from(0, 0)
}

/// Applies §3.9.6 pointless-particle elimination to a `sequence`'s particle list: a `{1,1}`
/// single-particle group is replaced by its sole member and a `{1,1}` `sequence` group is spliced
/// into the enclosing sequence (sequence associativity), recursively. This exposes the true arity of
/// a derived model that wraps several particles inside a pointless group, so the Recurse mapping can
/// see that more derived particles remain than base particles can absorb (XSTS
/// `Particles_w3c/particlesZ023`). `maxOccurs="0"` particles never occur and are dropped.
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "_depth is never read; traversal uses the iterative pending stack, so shadowing this unused parameter changes no behavior.")]
pub(super) fn flatten_sequence_particles<'a>(
    particles: &'a [Particle],
    out: &mut Vec<&'a Particle>,
    _depth: u32,
) {
    let mut pending = vec![particles.iter()];
    while let Some(iter) = pending.last_mut() {
        let Some(p) = iter.next() else {
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "An exhausted traversal frame must be removed.")]
            pending.pop();
            continue;
        };
        if matches!(p.max_occurs, MaxOccurs::Bounded(0)) {
            continue;
        }
        if p.min_occurs == 1
            && matches!(p.max_occurs, MaxOccurs::Bounded(1))
            && let Term::Group(g) = &p.term
        {
            // A `{1,1}` sequence directly inside a sequence is pointless — splice its members.
            if g.compositor == Compositor::Sequence {
                pending.push(g.particles.iter());
                continue;
            }
            // A single-particle `{1,1}` group (any compositor) is equivalent to its sole member.
            if g.particles.len() == 1 {
                pending.push(g.particles.iter());
                continue;
            }
        }
        out.push(p);
    }
}

#[cfg(test)]
fn seq_match_from(
    r: &[&Particle],
    b: &[&Particle],
    i: usize,
    j: usize,
    ctx: &Ctx,
    depth: u32,
    failed: &mut BTreeSet<(usize, usize)>,
) -> bool {
    SeqMatch {
        r,
        b,
        ctx,
        depth,
        failed,
    }
    .matches_from(i, j)
}

/// The invariants of one ordered sequence match. `depth` is constant across the search — only the
/// two cursors move — so it is held here rather than passed to every recursive call, where a stray
/// adjustment to it would silently spend the derivation budget. That constancy is also what makes
/// the `failed` memo sound: the outcome depends only on `(i, j)`.
struct SeqMatch<'a, 'f> {
    r: &'a [&'a Particle],
    b: &'a [&'a Particle],
    ctx: &'a Ctx,
    depth: u32,
    failed: &'f mut BTreeSet<(usize, usize)>,
}

impl SeqMatch<'_, '_> {
    fn matches_from(&mut self, i: usize, j: usize) -> bool {
        if i == self.r.len() {
            return self.b[j..]
                .iter()
                .all(|&p| particle_emptiable(p) || is_wildcard_particle(p));
        }
        if j == self.b.len() {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        }
        // A state already proven unmatchable can never become matchable.
        if self.failed.contains(&(i, j)) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        }
        if !particle_restriction_invalid(
            Occ::of(self.r[i]),
            Occ::of(self.b[j]),
            self.ctx,
            self.depth + 1,
        ) {
            // A base wildcard can absorb this derived particle and remain available for the next.
            if is_wildcard_particle(self.b[j]) && self.matches_from(i + 1, j) {
                return true;
            }
            if self.matches_from(i + 1, j + 1) {
                return true;
            }
        }
        let skippable = particle_emptiable(self.b[j]) || is_wildcard_particle(self.b[j]);
        if skippable && self.matches_from(i, j + 1) {
            return true;
        }
        self.failed.insert((i, j));
        false
    }
}

fn is_wildcard_particle(p: &Particle) -> bool {
    matches!(normalize_term(&p.term), Term::Any(_))
}

/// `NameAndTypeOK` block clause: the derived element's disallowed substitutions must be a superset
/// of the base element's, so a base-blocked derivation may not be re-enabled (XSTS
/// `Particles_w3c/particlesIg006`).
fn block_not_superset(re: &ElementDecl, be: &ElementDecl) -> bool {
    // An element's {disallowed substitutions} has exactly three members (substitution, extension,
    // restriction), so `#all` is equivalent to the explicit set of all three — `parse_derivation_set`
    // already sets those three flags for `#all`. An explicit `substitution extension restriction`
    // is therefore a valid superset of a base `#all` (XSTS Particles_w3c/particlesIg004).
    (be.block.extension && !re.block.extension)
        || (be.block.restriction && !re.block.restriction)
        || (be.block.substitution && !re.block.substitution)
}

/// Whether the derivation chain from complex type `derived` down to `base` uses an `extension` step.
/// `NameAndTypeOK` (elt:elt restriction) disallows extension: the derived element's type must derive
/// from the base element's type by *restriction* only (XSTS `Particles_w3c/particlesIj008`).
pub(super) fn complex_derivation_uses_extension(derived: &str, base: &str, ctx: &Ctx) -> bool {
    let base_local = local_ref(base);
    let mut current = local_ref(derived).to_string();
    #[cfg(test)]
    tests::EXTENSION_NAME_COPIES.with(|count| count.set(count.get() + current.len()));
    let mut used_ext = false;
    for _ in 0..128 {
        if current == base_local {
            return used_ext;
        }
        let Some(&(idx, node)) = ctx.complex_types.get(current.as_str()) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        let doc = ctx.doc(idx);
        let Some(derivation) = xsd_children(NodeRef::new(doc as &dyn Navigator, node))
            .find(|&c| matches!(c.local_name(), Some("simpleContent" | "complexContent")))
        else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        let Some(step) = xsd_children(derivation)
            .find(|&c| matches!(c.local_name(), Some("restriction" | "extension")))
        else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        if step.local_name() == Some("extension") {
            used_ext = true;
        }
        current = match attr(step, "base") {
            Some(b) => local_ref(&b).to_string(),
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "This single return-only arm returns false, exactly the bool default")]
            None => return false,
        };
    }
    false
}

/// Whether the derived element's type reaches the base element's type through an `extension` step —
/// disallowed by `NameAndTypeOK`, which requires derivation by restriction only.
fn element_type_derived_by_extension(re: &ElementDecl, be: &ElementDecl, ctx: &Ctx) -> bool {
    let (TypeRef::Named { local: rt, .. }, TypeRef::Named { local: bt, .. }) =
        (&re.type_ref, &be.type_ref)
    else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    rt != bt && complex_derivation_uses_extension(rt, bt, ctx)
}

/// `NameAndTypeOK` type clause: the derived element's type must be validly derived from the base
/// element's. Applied whenever both are named types; it reports a violation only when it can *prove*
/// the derived type is not derived from the base (following user restriction chains and the built-in
/// hierarchy), leaving lists/unions and unknowns to pass (XSTS `Particles_w3c/particlesIk002+`).
pub(super) fn element_type_not_derived(re: &ElementDecl, be: &ElementDecl, ctx: &Ctx) -> bool {
    // An element with no explicit type has the ur-type `anyType`, which is not a valid restriction
    // of any narrower base type (XSTS Particles_w3c/particlesIk016).
    if re.implicit_any_type {
        return match &be.type_ref {
            TypeRef::Named { local: bt, .. } => {
                !matches!(bt.as_str(), "anyType" | "anySimpleType" | "anyAtomicType")
            }
            TypeRef::Inline(_) => !be.implicit_any_type,
        };
    }
    let (TypeRef::Named { local: rt, .. }, TypeRef::Named { local: bt, .. }) =
        (&re.type_ref, &be.type_ref)
    else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    type_provably_not_derived(rt, bt, ctx)
}

/// Whether a union (given its `xs:union` node) has a member whose variety is a list or union,
/// following `memberTypes` and inline members.
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "The sole production caller passes depth=0, and this nonrecursive inspection never changes it. Shadowing depth with its default zero is therefore an exact no-op; all other calls are tests.")]
pub(super) fn union_has_composite_member(union_node: SchemaRef<'_>, ctx: &Ctx, depth: u32) -> bool {
    if !ctx.admit_derivation_depth(depth as usize) {
        return
            // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
            false;
    }
    let member_is_composite = |mnode: SchemaRef<'_>| {
        xsd_children(mnode).any(|c| matches!(c.local_name(), Some("list" | "union")))
    };
    for m in xsd_children(union_node).filter(|&c| c.local_name() == Some("simpleType")) {
        if member_is_composite(m) {
            return true;
        }
    }
    if let Some(mt) = attr(union_node, "memberTypes") {
        for name in mt.split_whitespace() {
            if let Some(&(mi, mn)) = ctx.simple_types.get(local_ref(name))
                && member_is_composite(NodeRef::new(ctx.doc(mi), mn))
            {
                return true;
            }
        }
    }
    false
}

/// `true` only when type `derived` is provably *not* derived from type `base`.
pub(super) fn type_provably_not_derived(derived: &str, base: &str, ctx: &Ctx) -> bool {
    if derived.contains('\u{1f}') || base.contains('\u{1f}') {
        if !ctx.ns_is_knowable(key_ns(base)) || !ctx.ns_is_knowable(key_ns(derived)) {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
            return false;
        }
        return !element_restriction_type_ok(ctx, derived, base, 0);
    }
    let base_local = local_ref(base);
    // Every type is derived from the ur-types, so a derivation from them can never be disproved.
    if matches!(base_local, "anyType" | "anySimpleType" | "anyAtomicType") {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    }
    let base_is_user =
        ctx.simple_types.contains_key(base_local) || ctx.complex_types.contains_key(base_local);
    // A restriction of a union may be one of its members, which the name-chain walk below cannot
    // see, so derivation from a union base can't be disproved (XSTS Additional_w3c/addB150) — unless
    // the derived type is a fresh list/union and the union has no list/union member, or the derived
    // type is an ur-type (never a union member), in which cases the walk *can* prove non-derivation
    // (XSTS Particles_w3c/particlesIk).
    if let Some(&(idx, node)) = ctx.simple_types.get(base_local) {
        let effective =
            unwrap_inline_simple_restriction(NodeRef::new(ctx.doc(idx) as &dyn Navigator, node));
        if let Some(union) = xsd_children(effective).find(|&c| c.local_name() == Some("union")) {
            let derived_is_ur = matches!(
                local_ref(derived),
                "anyType" | "anySimpleType" | "anyAtomicType"
            );
            let derived_is_fresh_composite =
                ctx.simple_types
                    .get(local_ref(derived))
                    .is_some_and(|&(di, dn)| {
                        let eff = unwrap_inline_simple_restriction(NodeRef::new(
                            ctx.doc(di) as &dyn Navigator,
                            dn,
                        ));
                        xsd_children(eff).any(|c| matches!(c.local_name(), Some("list" | "union")))
                    });
            if !derived_is_ur
                && (!derived_is_fresh_composite
                    || union_has_composite_member(
                        union, ctx,
                        // #[gamma::skip(literal.int_increment, tag="equivalent", reason="union_has_composite_member is not recursive: it checks only immediate inline/named members. Initial depths zero and one both pass the same fixed MAX_COMPILE_DEPTH guard and charge exactly one expansion; all subsequent work and results are identical.")]
                        0,
                    ))
            {
                return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                false;
            }
        }
    }
    let base_builtin =
    // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "The only newly admitted guard case is Unsupported. At the final comparison cur is supported, and no supported built-in ancestry contains Unsupported, so Some(Unsupported) yields !false=true, exactly the None branch. The extra ancestry walk is bounded by the fixed built-in hierarchy and charges no work.")]
    match (base_is_user, BuiltIn::resolve(base)) {
        (false, b) if !matches!(b, BuiltIn::Unsupported) => Some(b),
        _ => None,
    };
    // When an unloaded `<xs:import>` is present and `base` is neither a known user type nor a
    // known XSD built-in, `base` may be defined in the unloaded namespace, so non-derivation cannot
    // be proved.
    if !base_is_user && base_builtin.is_none() && ctx.imports_present {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
        return false;
    }
    let mut current = local_ref(derived).to_string();
    for _ in 0..128 {
        if current == base_local {
            return
                // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
                false;
        }
        // The ur-types head every derivation chain; reaching one without having passed `base`
        // proves `derived` is not derived from `base`.
        if matches!(
            current.as_str(),
            "anyType" | "anySimpleType" | "anyAtomicType"
        ) {
            return true;
        }
        if let Some(&(idx, node)) = ctx.simple_types.get(current.as_str()) {
            let effective = unwrap_inline_simple_restriction(NodeRef::new(
                ctx.doc(idx) as &dyn Navigator,
                node,
            ));
            match xsd_children(effective)
                .find(|&c| c.local_name() == Some("restriction"))
                .and_then(|r| attr(r, "base"))
            {
                // Follow the user restriction chain toward its base.
                Some(b) => current = local_ref(&b).to_string(),
                None => {
                    // A fresh list/union derives only from `anySimpleType`, so it is provably not
                    // derived from the concrete `base` (XSTS Particles_w3c/particlesIk). A plain
                    // restriction with no base can't be decided — stay lenient.
                    return xsd_children(effective)
                        .any(|c| matches!(c.local_name(), Some("list" | "union")));
                }
            }
            continue;
        }
        if let Some(&(idx, node)) = ctx.complex_types.get(current.as_str()) {
            // Follow the complex-type derivation chain; a type with no explicit base derives from
            // the ur-type.
            current = complex_type_base(NodeRef::new(ctx.doc(idx) as &dyn Navigator, node))
                .map_or_else(|| "anyType".to_string(), |b| local_ref(&b).to_string());
            continue;
        }
        // `current` is a built-in (or unknown). A built-in never derives from a user type, and its
        // derivation from another built-in follows the fixed hierarchy.
        return match BuiltIn::resolve(&current) {
            BuiltIn::Unsupported => false,
            cur => match base_builtin {
                Some(bt) => !builtin_derived_from(cur, bt),
                None => true,
            },
        };
    }
    false
}

/// The base type name, derivation method (`"extension"`/`"restriction"`), and step node of a
/// complex type.
fn complex_type_base_and_method_step(
    node: SchemaRef<'_>,
) -> Option<(CompactString, CompactString, SchemaRef<'_>)> {
    let derivation = xsd_children(node)
        .find(|&c| matches!(c.local_name(), Some("simpleContent" | "complexContent")))?;
    let step = xsd_children(derivation)
        .find(|&c| matches!(c.local_name(), Some("restriction" | "extension")))?;
    let method = CompactString::from(
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding find predicate selected this read-only element only after local_name returned Some(restriction) or Some(extension), so the same local name is present.")]
        step.local_name()?,
    );
    Some((attr(step, "base")?, method, step))
}

/// Walk the complex-type derivation chain starting at `node`; if it reaches `head_local` (either
/// an expanded `\u{1f}` key or a local name), return which derivation methods (extension,
/// restriction) were used along the way.
pub(super) fn complex_chain_methods_to(
    node: SchemaRef<'_>,
    head_local: &str,
    ctx: &Ctx,
) -> Option<(bool, bool)> {
    let expanded = head_local.contains('\u{1f}');
    let (mut used_ext, mut used_restr) = (false, false);
    let mut cur_node = node;
    for _ in 0..128 {
        let (base, method, step) = complex_type_base_and_method_step(cur_node)?;
        if method == "extension" {
            used_ext = true;
        } else {
            // `complex_type_base_and_method_step` reports only these two derivation steps, so the
            // remaining case is `"restriction"` — testing for it again would be unreachable.
            used_restr = true;
        }
        if expanded {
            let base_key = type_reference_key(ctx, step, &base);
            if base_key == head_local {
                return Some((used_ext, used_restr));
            }
            let &(idx, n) = ctx.complex_types_ns.get(&base_key)?;
            cur_node = NodeRef::new(ctx.doc(idx), n);
        } else {
            let base_local = local_ref(&base);
            if base_local == head_local {
                return Some((used_ext, used_restr));
            }
            let &(idx, n) = ctx.complex_types.get(base_local)?;
            cur_node = NodeRef::new(ctx.doc(idx), n);
        }
    }
    None
}

/// The base type name of a complex type, taken from its `simpleContent`/`complexContent`
/// restriction/extension. A complex type with a direct content model (or none) has no explicit base.
pub(super) fn complex_type_base(node: SchemaRef<'_>) -> Option<CompactString> {
    let derivation = xsd_children(node)
        .find(|&c| matches!(c.local_name(), Some("simpleContent" | "complexContent")))?;
    let step = xsd_children(derivation)
        .find(|&c| matches!(c.local_name(), Some("restriction" | "extension")))?;
    attr(step, "base")
}

/// Whether built-in datatype `derived` is `base`, or is transitively derived from it through the
/// XSD built-in datatype hierarchy.
pub(super) fn builtin_derived_from(derived: BuiltIn, base: BuiltIn) -> bool {
    let mut current = Some(derived);
    while let Some(t) = current {
        if t == base {
            return true;
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The builtin ancestry walk must advance to the base.")]
        current = builtin_base(t);
    }
    false
}

/// The immediate base type of a built-in datatype in the XSD hierarchy, or `None` for a type that
/// derives directly from `anySimpleType`/`anyAtomicType`.
fn builtin_base(t: BuiltIn) -> Option<BuiltIn> {
    use BuiltIn as B;
    Some(match t {
        B::NormalizedString => B::String,
        B::Token => B::NormalizedString,
        B::Language | B::Name | B::NmToken => B::Token,
        B::NcName => B::Name,
        B::Integer => B::Decimal,
        B::Long | B::NonNegativeInteger | B::NonPositiveInteger => B::Integer,
        B::Int => B::Long,
        B::Short => B::Int,
        B::Byte => B::Short,
        B::PositiveInteger | B::UnsignedLong => B::NonNegativeInteger,
        B::UnsignedInt => B::UnsignedLong,
        B::UnsignedShort => B::UnsignedInt,
        B::UnsignedByte => B::UnsignedShort,
        B::NegativeInteger => B::NonPositiveInteger,
        B::DateTimeStamp => B::DateTime,
        B::YearMonthDuration | B::DayTimeDuration => B::Duration,
        _ => return None,
    })
}

fn particle_emptiable(p: &Particle) -> bool {
    particle_occurrence_bounds(p).0 == 0
}

/// Collapse a single-particle group into its sole member (pointless particle elimination) so
/// synthetic occurrence wrappers and one-member groups don't distort the compositor comparison.
fn normalize_term(mut term: &Term) -> &Term {
    loop {
        if let Term::Group(g) = term
            && g.particles.len() == 1
        {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The wrapper walk must advance to its nested term.")]
            term = &g.particles[0].term;
            continue;
        }
        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "The wrapper walk must terminate at a non-wrapper.")]
        break;
    }
    term
}

pub(super) fn mul_max(a: MaxOccurs, b: MaxOccurs) -> MaxOccurs {
    match (a, b) {
        (MaxOccurs::Bounded(0), _) | (_, MaxOccurs::Bounded(0)) => MaxOccurs::Bounded(0),
        (MaxOccurs::Unbounded, _) | (_, MaxOccurs::Unbounded) => MaxOccurs::Unbounded,
        (MaxOccurs::Bounded(x), MaxOccurs::Bounded(y)) => MaxOccurs::Bounded(x.saturating_mul(y)),
    }
}

fn occ_subset(r_min: u32, r_max: MaxOccurs, b_min: u32, b_max: MaxOccurs) -> bool {
    r_min >= b_min && max_le(r_max, b_max)
}

fn max_le(a: MaxOccurs, b: MaxOccurs) -> bool {
    match (a, b) {
        (_, MaxOccurs::Unbounded) => true,
        (MaxOccurs::Unbounded, _) => false,
        (MaxOccurs::Bounded(x), MaxOccurs::Bounded(y)) => x <= y,
    }
}

/// Whether a wildcard permits an element in namespace `ns` (ignoring `notQName`, to stay
/// conservative).
pub(super) fn wildcard_permits(w: &Wildcard, ns: Option<&str>, target: Option<&str>) -> bool {
    match &w.namespace {
        WildcardNs::Any => true,
        WildcardNs::Other => ns.is_some() && ns != target,
        WildcardNs::List(list) => list.iter().any(|n| n.as_deref() == ns),
        WildcardNs::NotList(list) => !list.iter().any(|n| n.as_deref() == ns),
    }
}

/// Whether two wildcard namespace constraints *provably* overlap (share at least one namespace an
/// instance element could have). Only clear overlaps are reported; undecidable `notNamespace` cases
/// return `false` so no valid schema is rejected (XSD wildcard intersection; XSTS
/// `Wildcards_w3c/wildI009`).
pub(super) fn wildcard_ns_overlap(a: &WildcardNs, b: &WildcardNs, target: Option<&str>) -> bool {
    use WildcardNs::{Any, List, Other};
    match (a, b) {
        (Any, _) | (_, Any) | (Other, Other) => true,
        (Other, List(l)) | (List(l), Other) => l
            .iter()
            .any(|n| n.as_deref().is_some_and(|u| Some(u) != target)),
        (List(x), List(y)) => x.iter().any(|n| y.contains(n)),
        _ => false,
    }
}

/// Wildcard Subset (§3.10.6): a derived wildcard is a valid restriction of a base wildcard when its
/// namespace is a subset AND every explicit-QName the base disallows that the derived wildcard's
/// namespace could still admit is also disallowed by the derived wildcard (else the derived admits
/// an element the base excludes — XSTS Wild/wild051). `##defined`/`##definedSibling` are lenient.
pub(super) fn wildcard_is_valid_restriction(
    dw: &Wildcard,
    bw: &Wildcard,
    target: Option<&str>,
) -> bool {
    if !wildcard_ns_subset(&dw.namespace, &bw.namespace, target) {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    bw.not_qnames.iter().all(|nq| match nq {
        NotQName::QName(key) => {
            !wildcard_permits(dw, key_ns(key), target)
                || dw
                    .not_qnames
                    .iter()
                    .any(|d| matches!(d, NotQName::QName(k) if k == key))
        }
        _ => true,
    })
}

/// Whether the union of the base wildcards' namespace constraints provably covers *every* namespace
/// (`##any`): some base wildcard is `##any`, or a `notNamespace(n)` whose excluded namespaces are
/// each named by another base wildcard's list (e.g. `##local` + `notNamespace="##local"`).
pub(super) fn base_wildcard_ns_union_is_any(bws: &[&Wildcard]) -> bool {
    if bws.iter().any(|b| matches!(b.namespace, WildcardNs::Any)) {
        return true;
    }
    bws.iter().any(|b| {
        matches!(&b.namespace, WildcardNs::NotList(n)
            if n.iter().all(|ns| bws.iter().any(|o|
                matches!(&o.namespace, WildcardNs::List(l) if l.contains(ns)))))
    })
}

/// Whether a derived content wildcard is *provably* a subset of the union of the base's wildcards —
/// needed when a base content model has several wildcards whose namespaces jointly cover the derived
/// one (e.g. `##local` + `notNamespace="##local"`) (XSTS Wild/wild049). Sound but conservative:
/// returns `false` (deferring to the per-wildcard subset check) whenever it cannot prove the subset.
pub(super) fn wildcard_subset_of_union(
    dw: &Wildcard,
    bws: &[&Wildcard],
    target: Option<&str>,
) -> bool {
    // The union of the base wildcards' namespaces must cover the derived one; only the
    // "covers every namespace" case is proven here.
    if !base_wildcard_ns_union_is_any(bws) {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    }
    // Every name the union *excludes* — a QName no base wildcard admits — must also be excluded by the
    // derived wildcard, else the derived admits an element the base cannot. A non-QName base exclusion
    // (`##defined`/`##definedSibling`) is not modelled, so defer.
    for (i, bw) in bws.iter().enumerate() {
        for nq in &bw.not_qnames {
            let NotQName::QName(key) = nq else {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                    false;
            };
            let ns = key_ns(key);
            let readmitted = bws.iter().enumerate().any(|(j, o)| {
                (
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The current wildcard necessarily contains this exact excluded QName, so the following not_qnames check rejects self-readmission even without the index inequality")]
                    j != i && wildcard_permits(o, ns, target)
                ) && !o
                    .not_qnames
                    .iter()
                    .any(|d| matches!(d, NotQName::QName(k) if k == key))
            });
            if readmitted {
                continue;
            }
            let dw_admits = wildcard_permits(dw, ns, target)
                && !dw
                    .not_qnames
                    .iter()
                    .any(|d| matches!(d, NotQName::QName(k) if k == key));
            if dw_admits {
                return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                false;
            }
        }
    }
    true
}

/// Whether wildcard namespace set `sub` is definitely a subset of `sup`. Returns `true` when it
/// cannot decide (e.g. anything involving `##other`, whose absent-namespace semantics vary between
/// XSD 1.0 and 1.1), so only clear non-subsets are reported.
pub(super) fn wildcard_ns_subset(sub: &WildcardNs, sup: &WildcardNs, target: Option<&str>) -> bool {
    match (sub, sup) {
        (_, WildcardNs::Any) => true,
        // `##any` is a subset only of `##any`; and `##other` (infinitely many namespaces) is never
        // a subset of a finite list (XSTS Particles_w3c/particlesOb021).
        (WildcardNs::Any, _) | (WildcardNs::Other, WildcardNs::List(_)) => false,
        (WildcardNs::List(s), WildcardNs::List(l)) => s.iter().all(|n| l.iter().any(|m| m == n)),
        // A finite list is a subset of `##other` iff every namespace it names falls in `##other`:
        // in XSD 1.1 that is any namespace distinct from the target (no-namespace included, unless
        // the target is itself absent) (XSTS Particles_w3c/particlesOb013/014/016/018).
        (WildcardNs::List(s), WildcardNs::Other) => s.iter().all(|n| n.as_deref() != target),
        // `List(s)` ⊆ `notNamespace(n)` (any namespace except `n`) iff no listed namespace is
        // excluded (XSTS Wild/wild020). A `notNamespace(s)` ⊆ `notNamespace(n)` iff every namespace
        // `n` excludes is also excluded by `s` (i.e. n ⊆ s; XSTS Wild/wild021). Both are exact.
        (WildcardNs::List(s), WildcardNs::NotList(n)) => s.iter().all(|x| !n.contains(x)),
        (WildcardNs::NotList(s), WildcardNs::NotList(n)) => n.iter().all(|x| s.contains(x)),
        // `##other` ⊆ `##other`, and remaining XSD 1.1 `notNamespace` combinations, are left lenient.
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::format_push_string,
        clippy::redundant_clone,
        clippy::too_many_lines,
        clippy::unwrap_used,
        clippy::cast_possible_truncation,
        reason = "exhaustive mutation regression fixtures"
    )]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use core::slice;
    std::thread_local! {
        pub(super) static EXTENSION_NAME_COPIES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn zero_dec11_sequence_particle_count_saturates_without_allocating_particles() {
        assert_eq!(saturating_particle_count(0), 0);
        assert_eq!(saturating_particle_count(3), 3);
        assert_eq!(saturating_particle_count(u32::MAX as usize), u32::MAX);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(saturating_particle_count(u32::MAX as usize + 1), u32::MAX);
    }

    #[test]
    fn zero_dec11_mapping_cursor_offsets_preserve_consumed_prefixes() {
        let mut ctx = test_ctx(Vec::new());
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd10);
        let a = particle("a", 1, MaxOccurs::Bounded(1));
        let b = particle("b", 1, MaxOccurs::Bounded(1));
        let derived = [&a, &b];
        let bases = [a.clone(), b.clone()];
        assert!(choice_lax_from(&derived, &bases, 1, 1, &ctx, 0));
        assert!(!choice_lax_from(&derived, &bases, 0, 1, &ctx, 0));
        let bases = [&a, &b];
        assert!(seq_match_from(
            &derived,
            &bases,
            1,
            1,
            &ctx,
            0,
            &mut BTreeSet::new()
        ));
        assert!(!seq_match_from(
            &derived,
            &bases,
            0,
            1,
            &ctx,
            0,
            &mut BTreeSet::new()
        ));
        let same = [a.clone()];
        let different = [b.clone()];
        assert!(choice_lax_match(&same, &same, &ctx, 0));
        assert!(!choice_lax_match(&same, &different, &ctx, 0));
        assert!(seq_ordered_match(&same, &same, &ctx, 0));
        assert!(!seq_ordered_match(&same, &different, &ctx, 0));
        assert!(!seq_match_from(
            &derived,
            &bases,
            1,
            0,
            &ctx,
            0,
            &mut BTreeSet::new()
        ));
        let a_only = [&a];
        assert!(choice_lax_from(
            &a_only,
            &[a.clone(), b.clone()],
            0,
            0,
            &ctx,
            0
        ));
        assert!(!choice_lax_from(
            &a_only,
            &[a.clone(), b.clone()],
            0,
            1,
            &ctx,
            0
        ));
    }

    #[test]
    fn zero_dec11_excluded_base_names_are_irrelevant_outside_the_derived_namespace() {
        let derived = wildcard(
            WildcardNs::List(vec![Some("urn:allowed".into())]),
            ProcessContents::Strict,
        );
        let mut base = wildcard(WildcardNs::Any, ProcessContents::Strict);
        base.not_qnames = vec![NotQName::QName(expanded_key(Some("urn:other"), "v"))];
        assert!(wildcard_is_valid_restriction(&derived, &base, None));
        base.not_qnames = vec![NotQName::QName(expanded_key(Some("urn:allowed"), "v"))];
        assert!(!wildcard_is_valid_restriction(&derived, &base, None));
    }

    #[test]
    fn dec10_late_mixed_expanded_and_lexical_type_keys_keep_incompatibility() {
        let context = test_ctx(Vec::new());
        assert!(type_provably_not_derived(
            &expanded_key(Some(XSD_NS), "string"),
            "xs:int",
            &context,
        ));
        assert!(!type_provably_not_derived(
            "xs:string",
            &expanded_key(Some(XSD_NS), "anyType"),
            &context,
        ));
    }

    fn dec10_type_context(source: &str) -> Ctx {
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(source))
                .expect("schema document");
        let mut context = test_ctx(vec![document]);
        context.target_ns = Some("urn:user".into());
        context.doc_effective_ns = vec![Some("urn:user".into())];
        let definitions: Vec<_> = context
            .doc(0)
            .root()
            .child_elements()
            .next()
            .expect("schema")
            .as_node()
            .child_elements()
            .map(|node| {
                let node = node.as_node();
                (
                    node.local_name().expect("kind").to_string(),
                    attr(node, "name").expect("name"),
                    node.handle(),
                )
            })
            .collect();
        for (kind, name, handle) in definitions {
            let key = expanded_key(Some("urn:user"), &name);
            match kind.as_str() {
                "simpleType" => {
                    context.simple_types.insert(name, (0, handle));
                    context.simple_types_ns.insert(key, (0, handle));
                }
                "complexType" => {
                    context.complex_types.insert(name, (0, handle));
                    context.complex_types_ns.insert(key, (0, handle));
                }
                _ => {}
            }
        }
        context
    }

    #[test]
    fn dec10_qualified_user_ur_spellings_do_not_hide_incompatible_restriction_types() {
        let context = dec10_type_context(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='urn:user' targetNamespace='urn:user'><xs:simpleType name='anyType'><xs:restriction base='xs:int'/></xs:simpleType></xs:schema>",
        );
        let base = expanded_key(Some("urn:user"), "anyType");
        let derived = expanded_key(Some(XSD_NS), "string");
        assert!(type_provably_not_derived(&derived, &base, &context));
        assert!(type_provably_not_derived("xs:string", &base, &context));
        assert!(!element_restriction_type_ok(&context, &derived, &base, 0));
    }

    #[test]
    fn dec10_union_member_derivation_keeps_exactly_the_admitted_recursive_depth() {
        for count in [MAX_COMPILE_DEPTH, MAX_COMPILE_DEPTH + 1] {
            let mut source = String::from(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='urn:user' targetNamespace='urn:user'>",
            );
            for index in 0..count {
                let member = if index + 1 == count {
                    "xs:int".into()
                } else {
                    format!("t:U{}", index + 1)
                };
                source.push_str(&format!("<xs:simpleType name='U{index}'><xs:union memberTypes='{member}'/></xs:simpleType>"));
            }
            source.push_str("</xs:schema>");
            let context = dec10_type_context(&source);
            let derived = expanded_key(Some(XSD_NS), "int");
            let base = expanded_key(Some("urn:user"), "U0");
            let admitted = count == MAX_COMPILE_DEPTH;
            assert_eq!(
                element_restriction_type_ok(&context, &derived, &base, 0),
                admitted
            );
            assert_eq!(context.resource_exhausted(), !admitted);
            if admitted {
                let context = dec10_type_context(&source);
                assert!(!type_provably_not_derived(&derived, &base, &context));
                assert!(!context.resource_exhausted());
            }
        }
    }

    #[test]
    fn dec10_all_restrictions_cover_required_expanded_names_and_charge_the_depth_boundary() {
        let namespaced = |namespace: &str, required| {
            let mut value = particle("same", u32::from(required), MaxOccurs::Bounded(1));
            let Term::Element(element) = &mut value.term else {
                unreachable!()
            };
            element.namespace = Some(namespace.into());
            value
        };
        let base = group(
            Compositor::All,
            vec![namespaced("urn:a", false), namespaced("urn:b", true)],
        );
        for (derived, invalid) in [
            (
                group(
                    Compositor::All,
                    vec![namespaced("urn:a", true), namespaced("urn:b", true)],
                ),
                false,
            ),
            (
                group(Compositor::All, vec![namespaced("urn:a", true)]),
                true,
            ),
        ] {
            let context = test_ctx(Vec::new());
            assert_eq!(all_all_invalid(&derived, &base, &context, 0), invalid);
            assert!(!context.resource_exhausted());
        }
        let matching = group(Compositor::All, vec![namespaced("urn:b", true)]);
        let depth = u32::try_from(MAX_COMPILE_DEPTH).expect("depth fits");
        for (parent_depth, exhausted) in [(depth - 1, false), (depth, true)] {
            let context = test_ctx(Vec::new());
            assert!(!all_all_invalid(
                &matching,
                &matching,
                &context,
                parent_depth
            ));
            assert_eq!(
                context.resource_exhausted(),
                exhausted,
                "parent depth {parent_depth}"
            );
        }
    }

    #[test]
    fn dec10_late_required_all_base_checks_depth_when_derived_particle_cannot_occur() {
        let base = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let derived = group(
            Compositor::All,
            vec![particle("a", 0, MaxOccurs::Bounded(0))],
        );
        let context = test_ctx(Vec::new());
        assert!(all_all_invalid(&derived, &base, &context, 0));
        assert!(!context.resource_exhausted());
        let context = test_ctx(Vec::new());
        assert!(!all_all_invalid(
            &derived,
            &base,
            &context,
            u32::try_from(MAX_COMPILE_DEPTH).expect("depth fits"),
        ));
        assert!(context.resource_exhausted());
    }

    #[test]
    fn dec10_substitution_chains_keep_the_last_depth_step_and_stop_revisiting_heads() {
        for cycle in [false, true] {
            let tail = if cycle { "a" } else { "head" };
            let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(&format!(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='a' substitutionGroup='b'/><xs:element name='b' substitutionGroup='{tail}'/><xs:element name='head'/></xs:schema>"
            ))).expect("schema");
            let mut context = test_ctx(vec![document]);
            let definitions: Vec<_> = context
                .doc(0)
                .root()
                .child_elements()
                .next()
                .expect("schema")
                .as_node()
                .child_elements()
                .map(|node| {
                    let node = node.as_node();
                    (attr(node, "name").expect("name").to_string(), node.handle())
                })
                .collect();
            for (name, handle) in definitions {
                context.elements.insert(name.into(), (0, handle));
            }
            let depth = if cycle {
                0
            } else {
                u32::try_from(MAX_COMPILE_DEPTH).expect("depth fits")
            };
            assert!(!element_substitutes_for(
                &context,
                "a",
                &declaration("head"),
                depth,
                &mut BTreeSet::new()
            ));
            assert_eq!(context.resource_exhausted(), !cycle);
        }
    }

    #[test]
    fn dec10_composite_union_members_remain_visible_at_the_last_admitted_depth() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:simpleType name='U'><xs:union><xs:simpleType><xs:list itemType='xs:int'/></xs:simpleType></xs:union></xs:simpleType></xs:schema>",
        )).expect("schema");
        let context = test_ctx(vec![document]);
        let union = context
            .doc(0)
            .root()
            .child_elements()
            .next()
            .expect("schema")
            .as_node()
            .child_elements()
            .next()
            .expect("type")
            .as_node()
            .child_elements()
            .next()
            .expect("union")
            .as_node();
        assert!(union_has_composite_member(
            union,
            &context,
            u32::try_from(MAX_COMPILE_DEPTH).expect("depth fits")
        ));
        assert!(!context.resource_exhausted());
    }

    #[test]
    fn campaign_restriction_initial_depth_preserves_the_final_nested_choice_allowance() {
        let mut nested = group(
            Compositor::Choice,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        for index in 1..MAX_COMPILE_DEPTH {
            nested = group(
                Compositor::Choice,
                vec![
                    Particle {
                        term: Term::Group(nested),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                    particle(&format!("other{index}"), 1, MaxOccurs::Bounded(1)),
                ],
            );
        }
        let mut ctx = mutation_ctx("");
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd10);
        let content = Content::Elements(nested);
        check_restriction_structure(&content, &content, &ctx);
        assert!(!ctx.depth_exhausted.get());
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn campaign_restriction_type_checks_start_union_members_at_zero_and_continue_after_unmatched_alternatives()
     {
        let mut body = String::new();
        for index in 0..MAX_COMPILE_DEPTH {
            let member = if index + 1 == MAX_COMPILE_DEPTH {
                "xs:string".into()
            } else {
                format!("U{}", index + 1)
            };
            body.push_str(&format!(
                "<xs:simpleType name='U{index}'><xs:union memberTypes='{member}'/></xs:simpleType>"
            ));
        }
        let ctx = mutation_ctx(&body);
        let derived = declaration("a");
        let base = ElementDecl {
            type_ref: TypeRef::named_local("U0"),
            ..declaration("a")
        };
        check_restriction_element_types(&derived, &base, &ctx);
        assert!(!ctx.depth_exhausted.get());
        assert!(ctx.errors.borrow().is_empty());
        let alternative = |test: &str, name: &str| TypeAlternative {
            test: Some(test.into()),
            type_ref: TypeRef::named_local(name),
            namespaces: Rc::default(),
            default_ns: None,
        };
        let derived = ElementDecl {
            alternatives: vec![
                alternative("missing()", "xs:string"),
                alternative("selected()", "xs:string"),
            ],
            ..declaration("a")
        };
        let mut base = ElementDecl {
            alternatives: vec![alternative("selected()", "U0")],
            ..declaration("a")
        };
        check_alternative_type_restriction(&derived, &base, &ctx);
        assert!(!ctx.depth_exhausted.get());
        assert!(ctx.errors.borrow().is_empty());
        base.alternatives[0].type_ref = TypeRef::named_local("xs:int");
        check_alternative_type_restriction(&derived, &base, &ctx);
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(last_error(&ctx).contains("alternative type"));
    }

    #[test]
    fn campaign_never_occurring_bases_namespace_exclusions_and_unknown_nfa_types_stay_distinct() {
        let mut ctx = mutation_ctx("");
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd10);
        let derived = group(
            Compositor::Sequence,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let base = group(
            Compositor::Choice,
            vec![
                particle("c", 1, MaxOccurs::Bounded(1)),
                particle("d", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let absent_base = Content::Elements(group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Group(base),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(0),
            }],
        ));
        check_restriction_structure(&Content::Elements(derived.clone()), &absent_base, &ctx);
        assert!(ctx.errors.borrow().is_empty());
        let absent = group(
            Compositor::All,
            vec![particle("never", 1, MaxOccurs::Bounded(0))],
        );
        assert!(!base_all_required_uncovered(&derived, &absent));
        let wrapped = [Particle {
            term: Term::Group(derived.clone()),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }];
        assert!(seq_ordered_match(&wrapped, &derived.particles, &ctx, 0));
        let mut first = wildcard(WildcardNs::Any, ProcessContents::Strict);
        first.not_qnames.push(NotQName::QName(expanded_key(
            Some("urn:excluded"),
            "blocked",
        )));
        let only_other = wildcard(
            WildcardNs::List(vec![Some("urn:other".into())]),
            ProcessContents::Strict,
        );
        assert!(wildcard_subset_of_union(&only_other, &[&first], None));
        let mut incompatible = declaration("a");
        incompatible.nillable = true;
        assert_eq!(
            content_language_subset(
                &Content::Elements(group(
                    Compositor::Sequence,
                    vec![Particle {
                        term: Term::Element(incompatible),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1)
                    }]
                )),
                &Content::Elements(group(
                    Compositor::Sequence,
                    vec![particle("a", 1, MaxOccurs::Bounded(1))]
                )),
                &ctx
            ),
            None
        );
        let long_name = "unchanged".repeat(128);
        let element = ElementDecl {
            type_ref: TypeRef::named_local(&long_name),
            ..declaration("a")
        };
        EXTENSION_NAME_COPIES.with(|count| count.set(0));
        assert!(!element_type_derived_by_extension(&element, &element, &ctx));
        assert_eq!(EXTENSION_NAME_COPIES.with(Cell::get), 0);
    }

    #[test]
    fn campaign_imported_absent_namespace_wildcards_are_checked_even_in_the_schema_namespace() {
        let main = format!(
            "<xs:schema xmlns:xs='{XSD_NS}' targetNamespace='{XSD_NS}'><xs:import/><xs:complexType name='D'><xs:complexContent><xs:restriction base='B'/></xs:complexContent></xs:complexType></xs:schema>"
        );
        let imported = format!(
            "<xs:schema xmlns:xs='{XSD_NS}'><xs:complexType name='B'><xs:sequence><xs:any namespace='urn:allowed'/></xs:sequence></xs:complexType></xs:schema>"
        );
        let read = |xml: &str| Document::parse(StringEventReader::from_str(xml)).unwrap();
        let mut ctx = test_ctx(vec![read(&main), read(&imported)]);
        ctx.target_ns = Some(XSD_NS.into());
        ctx.doc_effective_ns = vec![Some(XSD_NS.into()), None];
        ctx.imports_present = true;
        ctx.namespaceless_import = true;
        register_top_level(&mut ctx, 0);
        register_top_level(&mut ctx, 1);
        let restriction = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "restriction"))
            .unwrap();
        let derived = Content::Elements(group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(
                    WildcardNs::List(vec![Some("urn:forbidden".into())]),
                    ProcessContents::Strict,
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        ));
        check_restriction_derivation(
            restriction,
            &ctx,
            &mut Vec::new(),
            "B",
            &derived,
            false,
            &[],
            None,
        );
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(last_error(&ctx).contains("valid restriction"));
    }

    fn test_ctx(docs: Vec<Document>) -> Ctx {
        let len = docs.len();
        Ctx {
            docs: docs
                .into_iter()
                .map(|d| Box::new(d) as OwnedDocument)
                .collect(),
            regex_scratch: RefCell::new(crate::xsd::validate::regex::MatchScratch::default()),
            value_work: Cell::new(crate::xsd::validate::schema::DEFAULT_VALIDATION_WORK_LIMIT),
            enumeration_namespace_pool: RefCell::default(),
            loaded_schemas: SecureMap::new(),
            namespace_copies: BTreeMap::new(),
            doc_effective_ns: vec![None; len],
            target_ns: None,
            attribute_form_qualified: false,
            elements: BTreeMap::new(),
            elements_ns: BTreeMap::new(),
            attributes: BTreeMap::new(),
            attributes_ns: BTreeMap::new(),
            groups: BTreeMap::new(),
            attribute_groups: BTreeMap::new(),
            complex_types: BTreeMap::new(),
            simple_types: BTreeMap::new(),
            complex_types_ns: BTreeMap::new(),
            simple_types_ns: BTreeMap::new(),
            notations: BTreeSet::new(),
            notations_ns: BTreeSet::new(),
            imports_present: false,
            type_locals_unambiguous: OnceCell::new(),
            namespaceless_import: false,
            depth: Cell::new(0),
            depth_exhausted: Cell::new(false),
            group_depth_exhausted: Cell::new(false),
            parsing: RefCell::new(Vec::new()),
            options: crate::xsd::schema_options::SchemaOptions::default(),
            errors: RefCell::new(Vec::new()),
            error_context: RefCell::new(BTreeMap::new()),
            ic_index: RefCell::new(None),
            attribute_closures: RefCell::new(None),
            redefine_attribute_closures: RefCell::new(None),
            default_open_content: RefCell::new(BTreeMap::new()),
            top_level_definitions: RefCell::new(BTreeMap::new()),
            substitution_forest: OnceCell::new(),
            substitution_ancestry: RefCell::new(BTreeMap::new()),
            complex_type_cache: RefCell::new(BTreeMap::new()),
            simple_type_cache: RefCell::new(BTreeMap::new()),
            model_pool: ModelPool::default(),
            type_peak_depth: Cell::new(0),
            type_cycle_failures: Cell::new(0),
            component_expansions: Cell::new(0),
            regex_instructions: Cell::new(0),
            regex_table_work: Cell::new(0),
            regex_cache: RefCell::new(BTreeMap::new()),
            resource_failure: Cell::new(None),
        }
    }

    fn declaration(name: &str) -> ElementDecl {
        ElementDecl {
            name: name.to_string().into(),
            namespace: None,
            type_ref: TypeRef::named_local("xs:string"),
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            fixed: None,
            default: None,
            substitution_group: Vec::new(),
            block: DerivationSet::default(),
            constraints: Vec::new(),
            alternatives: Vec::new(),
            reference: false,
            recursive: false,
        }
    }

    fn particle(name: &str, min_occurs: u32, max_occurs: MaxOccurs) -> Particle {
        Particle {
            term: Term::Element(declaration(name)),
            min_occurs,
            max_occurs,
        }
    }

    fn group(compositor: Compositor, particles: Vec<Particle>) -> Group {
        Group {
            compositor,
            particles,
        }
    }

    fn wildcard(namespace: WildcardNs, process: ProcessContents) -> Wildcard {
        Wildcard {
            namespace,
            process,
            not_qnames: Vec::new(),
        }
    }

    fn last_error(ctx: &Ctx) -> String {
        ctx.errors.borrow().last().cloned().unwrap()
    }

    fn mutation_ctx(body: &str) -> Ctx {
        let source =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#);
        let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        ctx
    }

    #[test]
    fn campaign_choice_and_sequence_mapping_keep_depth_and_never_occurring_branches_distinct() {
        let derived = [particle("a", 2, MaxOccurs::Bounded(2))];
        let base = [particle("a", 1, MaxOccurs::Bounded(1))];
        for mode in 0..3 {
            for (depth, exhausted) in [
                (MAX_COMPILE_DEPTH as u32 - 1, false),
                (MAX_COMPILE_DEPTH as u32, true),
            ] {
                let ctx = mutation_ctx("");
                let invalid = match mode {
                    0 => !choice_lax_match(&derived, &base, &ctx, depth),
                    1 => !seq_ordered_match(&derived, &base, &ctx, depth),
                    _ => choice_unordered_invalid(&[&derived[0]], &base, &ctx, depth),
                };
                assert_eq!(invalid, !exhausted, "{mode}: {depth}");
                assert_eq!(ctx.depth_exhausted.get(), exhausted, "{mode}: {depth}");
            }
        }
        let derived = [
            particle("ghost", 0, MaxOccurs::Bounded(0)),
            particle("a", 1, MaxOccurs::Bounded(1)),
        ];
        let ctx = mutation_ctx("");
        assert!(choice_lax_match(&derived, &base, &ctx, 0));
        assert!(seq_ordered_match(&derived, &base, &ctx, 0));
        let repeated = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(2),
        };
        let input = [repeated];
        let mut flattened = Vec::new();
        flatten_sequence_particles(&input, &mut flattened, 0);
        assert_eq!(flattened.len(), 1);
        assert!(matches!(flattened[0].term, Term::Group(_)));
        let mut ctx = mutation_ctx("");
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd10);
        assert!(sequence_restricts_choice_invalid(
            &group(
                Compositor::Sequence,
                vec![particle("a", 1, MaxOccurs::Bounded(1))]
            ),
            &group(Compositor::Choice, base.to_vec()),
            (1, MaxOccurs::Bounded(2)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
    }

    #[test]
    fn latest_derivation_mapping_propagates_the_exact_depth_edge_in_each_compositor() {
        let derived = group(
            Compositor::Sequence,
            vec![particle("a", 2, MaxOccurs::Bounded(2))],
        );
        let base = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        for mode in 0..3 {
            let ctx = mutation_ctx("");
            let invalid = match mode {
                0 => all_all_invalid(&derived, &base, &ctx, MAX_COMPILE_DEPTH as u32 - 1),
                1 => sequence_restricts_all_invalid(
                    &derived,
                    &base,
                    &ctx,
                    MAX_COMPILE_DEPTH as u32 - 1,
                ),
                _ => sequence_restricts_choice_invalid(
                    &derived,
                    &base,
                    (1, MaxOccurs::Bounded(1)),
                    (1, MaxOccurs::Bounded(1)),
                    &ctx,
                    MAX_COMPILE_DEPTH as u32 - 1,
                ),
            };
            assert!(invalid, "last admitted child depth, mode {mode}");
            assert!(
                !ctx.depth_exhausted.get(),
                "last admitted child depth, mode {mode}"
            );
            let ctx = mutation_ctx("");
            let invalid = match mode {
                0 => all_all_invalid(&derived, &base, &ctx, MAX_COMPILE_DEPTH as u32),
                1 => {
                    sequence_restricts_all_invalid(&derived, &base, &ctx, MAX_COMPILE_DEPTH as u32)
                }

                _ => sequence_restricts_choice_invalid(
                    &derived,
                    &base,
                    (1, MaxOccurs::Bounded(1)),
                    (1, MaxOccurs::Bounded(1)),
                    &ctx,
                    MAX_COMPILE_DEPTH as u32,
                ),
            };
            assert!(!invalid);
            assert!(ctx.depth_exhausted.get(), "mapping mode {mode}");
        }
        let ctx = mutation_ctx(
            r#"<xs:element name="head"/><xs:element name="member" substitutionGroup="head"/>"#,
        );
        assert!(!element_substitutes_for(
            &ctx,
            "member",
            &declaration("head"),
            MAX_COMPILE_DEPTH as u32 + 1,
            &mut BTreeSet::new()
        ));
        assert!(ctx.depth_exhausted.get());
        let ctx = mutation_ctx("");
        let absent = group(
            Compositor::Sequence,
            vec![particle("other", 1, MaxOccurs::Bounded(0))],
        );
        assert!(!sequence_restricts_choice_invalid(
            &absent,
            &base,
            (0, MaxOccurs::Bounded(0)),
            (0, MaxOccurs::Bounded(1)),
            &ctx,
            0
        ));
    }

    #[test]
    fn campaign_choice_mapping_does_not_reuse_an_already_consumed_wildcard_branch() {
        let ctx = mutation_ctx("");
        let derived = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let mut other = particle("c", 1, MaxOccurs::Bounded(1));
        let Term::Element(declaration) = &mut other.term else {
            unreachable!()
        };
        declaration.namespace = Some("urn:other".into());
        let bases = [
            Particle {
                term: Term::Any(wildcard(WildcardNs::List(vec![None]), ProcessContents::Lax)),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            },
            other,
        ];
        assert!(!choice_lax_from(
            &[&derived[0], &derived[1]],
            &bases,
            0,
            0,
            &ctx,
            0,
        ));
    }

    #[test]
    fn campaign_incomplete_complex_derivation_metadata_returns_none_without_panicking() {
        let ctx = mutation_ctx(
            r#"<xs:complexType name="NoStep"><xs:complexContent/></xs:complexType><xs:complexType name="NoBase"><xs:complexContent><xs:extension/></xs:complexContent></xs:complexType><xs:complexType name="UnknownBase"><xs:complexContent><xs:extension base="Missing"/></xs:complexContent></xs:complexType>"#,
        );
        for name in ["NoStep", "NoBase"] {
            let (index, handle) = ctx.complex_types[name];
            assert!(
                complex_type_base_and_method_step(NodeRef::new(ctx.doc(index), handle)).is_none()
            );
        }
        let (index, handle) = ctx.complex_types["UnknownBase"];
        assert!(
            complex_chain_methods_to(NodeRef::new(ctx.doc(index), handle), "Other", &ctx,)
                .is_none()
        );
    }

    #[test]
    fn campaign_composite_union_inspection_requires_its_expansion_unit() {
        let mut ctx = mutation_ctx(
            r#"<xs:simpleType name="U"><xs:union><xs:simpleType><xs:list itemType="xs:string"/></xs:simpleType></xs:union></xs:simpleType>"#,
        );
        ctx.options = ctx.options.with_max_component_expansions(0);
        let union = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "union"))
            .unwrap();
        assert!(!union_has_composite_member(union, &ctx, 0));
        assert!(ctx.resource_exhausted());
    }

    #[test]
    fn campaign_restriction_keeps_shared_nillability_extension_blocks_and_other_namespaces() {
        let ctx = mutation_ctx("");
        let mut base = declaration("a");
        let mut derived = base.clone();
        base.nillable = true;
        derived.nillable = true;
        assert!(!element_decl_incompatible(&derived, &base, &ctx));
        base.block.extension = true;
        assert!(block_not_superset(&derived, &base));
        derived.block.extension = true;
        assert!(!block_not_superset(&derived, &base));
        let other = wildcard(WildcardNs::Other, ProcessContents::Strict);
        assert!(!wildcard_permits(&other, None, Some("urn:target")));
        assert!(!wildcard_permits(
            &other,
            Some("urn:target"),
            Some("urn:target")
        ));
        assert!(wildcard_permits(
            &other,
            Some("urn:other"),
            Some("urn:target")
        ));
    }

    #[test]
    fn latest_all_mapping_checks_type_compatibility_against_every_same_named_candidate() {
        let ctx = mutation_ctx("");
        let derived = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let mut incompatible = particle("a", 0, MaxOccurs::Bounded(1));
        let Term::Element(decl) = &mut incompatible.term else {
            unreachable!()
        };
        decl.type_ref = TypeRef::named_local("xs:int");
        let bad = group(Compositor::All, vec![incompatible.clone()]);
        assert!(all_all_invalid(&derived, &bad, &ctx, 0));
        let good = group(
            Compositor::All,
            vec![particle("a", 0, MaxOccurs::Bounded(1))],
        );
        assert!(!all_all_invalid(&derived, &good, &ctx, 0));
        let alternative = group(
            Compositor::All,
            vec![incompatible, particle("a", 0, MaxOccurs::Bounded(1))],
        );
        assert!(!all_all_invalid(&derived, &alternative, &ctx, 0));
    }

    #[test]
    fn latest_type_derivation_respects_expanded_names_shadowed_builtins_and_union_depth() {
        let ctx = mutation_ctx("");
        assert!(type_provably_not_derived(
            &expanded_key(Some(XSD_NS), "string"),
            &expanded_key(Some(XSD_NS), "integer"),
            &ctx,
        ));
        assert!(!type_provably_not_derived(
            &expanded_key(Some(XSD_NS), "string"),
            &expanded_key(Some(XSD_NS), "string"),
            &ctx,
        ));
        assert!(type_provably_not_derived(
            "xs:string",
            &expanded_key(Some(XSD_NS), "integer"),
            &ctx
        ));
        assert!(type_provably_not_derived(
            &expanded_key(Some(XSD_NS), "string"),
            "xs:int",
            &ctx
        ));
        for body in [
            r#"<xs:simpleType name="decimal"><xs:restriction base="xs:string"/></xs:simpleType>"#,
            r#"<xs:complexType name="decimal"/>"#,
        ] {
            let ctx = mutation_ctx(body);
            assert!(type_provably_not_derived("xs:integer", "decimal", &ctx));
        }
        let mut body = String::new();
        for i in 0..MAX_COMPILE_DEPTH {
            let member = if i + 1 == MAX_COMPILE_DEPTH {
                "xs:string".into()
            } else {
                format!("U{}", i + 1)
            };
            body.push_str(&format!(
                r#"<xs:simpleType name="U{i}"><xs:union memberTypes="{member}"/></xs:simpleType>"#
            ));
        }
        let ctx = mutation_ctx(&body);
        assert!(!type_provably_not_derived(
            &expanded_key(Some(XSD_NS), "string"),
            &expanded_key(None, "U0"),
            &ctx
        ));
        assert!(!ctx.depth_exhausted.get());
    }

    #[test]
    fn latest_restriction_wildcard_shadowing_checks_namespace_and_simple_content_exception() {
        let ctx = mutation_ctx(
            r#"<xs:complexType name="S"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>"#,
        );
        let base_type = parse_complex_type(
            NodeRef::new(ctx.doc(0), ctx.complex_types["S"].1),
            &ctx,
            &mut Vec::new(),
        );
        check_restriction_content_constraints(&base_type, true, &[], &ctx);
        let any = Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let restricted = Particle {
            term: Term::Any(wildcard(
                WildcardNs::List(vec![Some("urn:a".into())]),
                ProcessContents::Strict,
            )),
            ..any.clone()
        };
        let mut optional = particle("b", 0, MaxOccurs::Bounded(1));
        let Term::Element(decl) = &mut optional.term else {
            unreachable!()
        };
        decl.namespace = Some("urn:b".into());
        check_restriction_subsumption(
            &Content::Elements(group(Compositor::All, vec![restricted])),
            &Content::Elements(group(Compositor::All, vec![optional, any])),
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    #[test]
    fn latest_sequence_wildcard_skips_absorption_and_failed_memo_remain_distinct() {
        let a = particle("a", 1, MaxOccurs::Bounded(1));
        let b = particle("b", 1, MaxOccurs::Bounded(1));
        let c = particle("c", 1, MaxOccurs::Bounded(1));
        let excluded = Particle {
            term: Term::Any(wildcard(
                WildcardNs::List(vec![Some("urn:x".into())]),
                ProcessContents::Strict,
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let any = Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        assert!(seq_ordered_match(
            slice::from_ref(&a),
            &[excluded, a.clone()],
            &ctx,
            0
        ));
        assert!(!seq_ordered_match(slice::from_ref(&a), &[any, c], &ctx, 0));
        assert!(!seq_ordered_match(
            slice::from_ref(&b),
            &[a.clone(), b.clone()],
            &ctx,
            0
        ));
        let mut failed = BTreeSet::new();
        assert!(!seq_match_from(&[&b], &[&a], 0, 0, &ctx, 0, &mut failed));
        let used = ctx.component_expansions.get();
        assert!(!seq_match_from(&[&b], &[&a], 0, 0, &ctx, 0, &mut failed));
        assert_eq!(ctx.component_expansions.get(), used);
    }

    #[test]
    fn nfa_budget_and_derivation_edge_guards() {
        // L716 & L725: exact MAX_STEPS count starting from 0 with +1 increments.
        let mut b = NameNfaBuilder::new();
        let mut budget = NfaBudget::for_builder(&b);
        let mut ok = true;
        for _ in 0..NfaBudget::MAX_STEPS {
            assert!(budget.charge_step(&mut ok));
        }
        assert!(ok);
        assert!(!budget.charge_step(&mut ok));
        assert!(!ok);

        // L749 & L751: position refuses when !self.ok and returns 0.
        let decl = declaration("a");
        b.ok = false;
        assert_eq!(b.position(&decl), 0);
        assert_eq!(b.sym.len(), 0);

        // L770, L771, L778: link_with allows exact MAX_FOLLOW_EDGES and increments follow_edges by 1.
        let mut b = NameNfaBuilder::new();
        let p0 = b.position(&decl);
        let mut budget = NfaBudget::for_builder(&b);
        budget.follow_edges = NfaBudget::MAX_FOLLOW_EDGES - 1;
        b.link_with(&[p0], &[p0], &mut budget);
        assert!(b.ok);
        assert_eq!(budget.follow_edges, NfaBudget::MAX_FOLLOW_EDGES);

        // L802: build_term_with returns bail_frag() when position hits MAX_POSITIONS.
        let mut b = NameNfaBuilder::new();
        for _ in 0..NfaBudget::MAX_POSITIONS {
            b.position(&decl);
        }
        let mut budget = NfaBudget::for_builder(&b);
        let elem_term = Term::Element(decl.clone());
        let frag = b.build_term_with(&elem_term, &mut budget);
        assert!(!b.ok && frag.first.is_empty() && frag.last.is_empty());

        // L820: concat_with returns bail_frag() when link_with exceeds MAX_FOLLOW_EDGES.
        let mut b = NameNfaBuilder::new();
        let p0 = b.position(&decl);
        let mut budget = NfaBudget::for_builder(&b);
        budget.follow_edges = NfaBudget::MAX_FOLLOW_EDGES;
        let f1 = NfaFrag {
            nullable: false,
            first: vec![p0],
            last: vec![p0],
        };
        let f2 = NfaFrag {
            nullable: false,
            first: vec![p0],
            last: vec![p0],
        };
        let cat = b.concat_with(f1, f2, &mut budget);
        assert!(!b.ok && cat.first.is_empty() && cat.last.is_empty());

        // L850, L868, L916: build_group_with / build_particle_with charge exact step counts.
        let mut b = NameNfaBuilder::new();
        let mut budget = NfaBudget::for_builder(&b);
        let g = group(
            Compositor::Sequence,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let _ = b.build_group_with(&g, &mut budget);
        // 1 (group) + 1 (particle) + 1 (copy loop) + 1 (term) = 4.
        assert_eq!(budget.steps, 4);

        // L953: Choice returns bail_frag() (empty first/last) when a later branch fails.
        let mut b = NameNfaBuilder::new();
        let choice = group(
            Compositor::Choice,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        );
        let cfrag = b.build_group(&choice);
        assert!(!b.ok && cfrag.first.is_empty() && cfrag.last.is_empty());

        // L2366: known user base with imports_present still proves non-derivation.
        let mut ctx =
            mutation_ctx(r#"<xs:complexType name="MyUser"><xs:sequence/></xs:complexType>"#);
        ctx.imports_present = true;
        assert!(type_provably_not_derived("xs:int", "MyUser", &ctx));

        // L2466: expanded complex_chain_methods_to cleanly returns None on missing base type.
        let ctx = mutation_ctx(
            r#"<xs:complexType name="Sub"><xs:complexContent><xs:extension base="MissingBase"/></xs:complexContent></xs:complexType>"#,
        );
        let (idx, handle) = ctx.complex_types_ns[&expanded_key(None, "Sub")];
        assert!(
            complex_chain_methods_to(
                NodeRef::new(ctx.doc(idx), handle),
                &expanded_key(None, "Other"),
                &ctx,
            )
            .is_none()
        );
    }

    #[test]
    fn latest_choice_mapping_advances_past_a_rejected_first_branch() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let derived = particle("b", 1, MaxOccurs::Bounded(1));
        let bases = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        assert!(
            ChoiceMapping {
                r: &[&derived],
                b: &bases,
                ctx: &ctx,
                depth: 0
            }
            .maps_from(0, 0)
        );
    }

    #[test]
    fn latest_substitution_consistency_skips_every_noncontributing_local_before_the_conflict() {
        let mut ctx = mutation_ctx(
            r#"<xs:element name="h"/><xs:element name="a1" type="xs:string"/><xs:element name="a2" type="xs:int" substitutionGroup="other"/><xs:element name="a3" type="xs:int" substitutionGroup="h" abstract="true"/><xs:element name="a4" substitutionGroup="h"/><xs:element name="z" type="xs:int" substitutionGroup="h"/>"#,
        );
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd10);
        let mut head = declaration("h");
        head.reference = true;
        let locals: Vec<_> = ["a0", "a1", "a2", "a3", "a4", "z"]
            .into_iter()
            .map(declaration)
            .collect();
        let mut elements = vec![&head];
        elements.extend(&locals);
        check_substitution_members_consistent(&elements, &ctx);
        assert_eq!(*ctx.errors.borrow(), vec!["element \"z\" (a substitution-group member) has a type inconsistent with a same-named local element (Element Declarations Consistent)".to_string()]);
        let ctx = mutation_ctx(
            r#"<xs:element name="other"/><xs:element name="z" type="xs:int" substitutionGroup="other"/>"#,
        );
        let other = declaration("other");
        let z = declaration("z");
        check_substitution_members_consistent(&[&head, &other, &z], &ctx);
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn latest_element_consistency_separates_equal_local_names_in_distinct_namespaces() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let mut left = declaration("a");
        left.namespace = Some("urn:left".into());
        let mut right = declaration("a");
        right.namespace = Some("urn:right".into());
        right.type_ref = TypeRef::named_local("xs:int");
        let content = Content::Elements(group(
            Compositor::Choice,
            vec![
                Particle {
                    term: Term::Element(left),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(right),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        ));
        check_element_declarations_consistent(&content, &ctx);
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn mutation_derivation_dispatch_admits_exactly_the_child_depth_budget() {
        let bound = u32::try_from(MAX_COMPILE_DEPTH - 1).unwrap();
        for (derived, base, version) in [
            (
                Compositor::Sequence,
                Compositor::Sequence,
                crate::xsd::SchemaVersion::Xsd11,
            ),
            (
                Compositor::All,
                Compositor::All,
                crate::xsd::SchemaVersion::Xsd11,
            ),
            (
                Compositor::All,
                Compositor::All,
                crate::xsd::SchemaVersion::Xsd10,
            ),
            (
                Compositor::Choice,
                Compositor::Choice,
                crate::xsd::SchemaVersion::Xsd11,
            ),
            (
                Compositor::Sequence,
                Compositor::All,
                crate::xsd::SchemaVersion::Xsd11,
            ),
            (
                Compositor::Sequence,
                Compositor::Choice,
                crate::xsd::SchemaVersion::Xsd11,
            ),
        ] {
            let r = group(
                derived,
                vec![
                    particle("a", 2, MaxOccurs::Bounded(2)),
                    particle("b", 2, MaxOccurs::Bounded(2)),
                ],
            );
            let b = group(
                base,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            );
            for depth in [0, bound] {
                let mut ctx = test_ctx(vec![Document::new().unwrap()]);
                ctx.options = ctx.options.with_version(version);
                assert!(group_group_invalid(
                    &r,
                    &b,
                    (1, MaxOccurs::Bounded(1)),
                    (1, MaxOccurs::Bounded(1)),
                    &ctx,
                    depth
                ));
                assert!(
                    !ctx.depth_exhausted.get(),
                    "{derived:?}/{base:?}/{version:?}/{depth}"
                );
                let rp = Particle {
                    term: Term::Group(r.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                };
                let bp = Particle {
                    term: Term::Group(b.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                };
                assert!(particle_restriction_invalid(
                    Occ::of(&rp),
                    Occ::of(&bp),
                    &ctx,
                    depth
                ));
                assert!(!ctx.depth_exhausted.get(), "outer particle at {depth}");
            }
        }
    }

    #[test]
    fn mutation_restriction_names_keep_namespace_and_affiliation_admission_separate() {
        for (same_name, affiliation) in [(true, true), (false, false)] {
            let mut ctx = test_ctx(vec![Document::new().unwrap()]);
            ctx.options = ctx.options.with_max_component_expansions(1);
            let mut r = particle(if same_name { "a" } else { "b" }, 1, MaxOccurs::Bounded(1));
            if let Term::Element(decl) = &mut r.term {
                decl.substitution_group = if affiliation {
                    vec![(None, "unused".into())]
                } else {
                    Vec::new()
                };
            }
            let b = particle("a", 1, MaxOccurs::Bounded(1));
            assert_eq!(
                particle_restriction_invalid(Occ::of(&r), Occ::of(&b), &ctx, 0),
                !same_name
            );
            assert!(
                !ctx.resource_exhausted(),
                "an irrelevant affiliation must not spend the last expansion"
            );
        }
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let mut r = particle("a", 1, MaxOccurs::Bounded(1));
        if let Term::Element(decl) = &mut r.term {
            decl.namespace = Some("urn:derived".into());
        }
        assert!(particle_restriction_invalid(
            Occ::of(&r),
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(1))),
            &ctx,
            0
        ));
        let wrapper = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![particle("a", 1, MaxOccurs::Bounded(1))],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(2),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&wrapper),
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(2))),
            &ctx,
            0
        ));
    }

    #[test]
    fn mutation_sequence_mapping_preserves_wildcards_and_disabled_base_particles() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let any = |min_occurs, max_occurs| Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Skip)),
            min_occurs,
            max_occurs,
        };
        assert!(seq_ordered_match(
            &[particle("a", 1, MaxOccurs::Bounded(1))],
            &[
                particle("a", 1, MaxOccurs::Bounded(1)),
                any(1, MaxOccurs::Bounded(1))
            ],
            &ctx,
            0,
        ));
        assert!(group_group_invalid(
            &group(
                Compositor::Sequence,
                vec![particle("a", 1, MaxOccurs::Bounded(1))]
            ),
            &group(Compositor::Sequence, vec![any(0, MaxOccurs::Bounded(0))]),
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
        let terms = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    Particle {
                        term: Term::Any(wildcard(
                            WildcardNs::List(vec![Some("urn:a".into())]),
                            ProcessContents::Skip,
                        )),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                    Particle {
                        term: Term::Any(wildcard(
                            WildcardNs::List(vec![Some("urn:b".into())]),
                            ProcessContents::Skip,
                        )),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&terms),
            Occ::of(&any(1, MaxOccurs::Bounded(1))),
            &ctx,
            0
        ));
        let base = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("a", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let mut member = declaration("a");
        member.substitution_group = vec![(None, "head".into())];
        assert!(!element_restricts_sequence_invalid(
            &member,
            1,
            Occ::of(&base),
            &ctx,
            true
        ));
        member.substitution_group = Vec::new();
        member.namespace = Some("urn:other".into());
        assert!(element_restricts_sequence_invalid(
            &member,
            2,
            Occ::of(&base),
            &ctx,
            true
        ));
    }

    #[test]
    fn mutation_subsumption_skips_unused_affiliations_and_preserves_nillable_wildcards() {
        let source = r#"<xs:element name="h1"/><xs:element name="h2"/><xs:element name="m" substitutionGroup="h1 h2"/>"#;
        let mut ctx = mutation_ctx(source);
        ctx.options = ctx.options.with_max_component_expansions(0);
        ctx.component_expansions.set(0);
        let empty = Content::Elements(group(Compositor::Sequence, Vec::new()));
        let base = Content::Elements(group(
            Compositor::Sequence,
            vec![particle("m", 1, MaxOccurs::Bounded(1))],
        ));
        check_restriction_subsumption(&empty, &base, &ctx);
        assert!(!ctx.resource_exhausted());
        assert!(ctx.substitution_forest.get().is_none());
        let mut ctx = mutation_ctx(source);
        ctx.options = ctx.options.with_max_component_expansions(2);
        ctx.component_expansions.set(0);
        check_restriction_subsumption(&base, &base, &ctx);
        assert!(!ctx.resource_exhausted());
        assert!(ctx.substitution_forest.get().is_some_and(Option::is_none));
        assert!(ctx.errors.borrow().is_empty());
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let mut element = particle("n", 1, MaxOccurs::Bounded(1));
        if let Term::Element(decl) = &mut element.term {
            decl.nillable = true;
        }
        let derived = Content::Elements(group(Compositor::Sequence, vec![element]));
        let base = Content::Elements(group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Skip)),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        ));
        check_restriction_subsumption(&derived, &base, &ctx);
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    #[test]
    fn mutation_mixed_expanded_and_lexical_type_keys_keep_builtin_identity() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        for (derived, base) in [
            (expanded_key(Some(XSD_NS), "int"), "xs:string".to_string()),
            ("xs:int".to_string(), expanded_key(Some(XSD_NS), "string")),
            (
                "xs:int".to_string(),
                expanded_key(Some("urn:foreign"), "int"),
            ),
            (
                "xs:string".to_string(),
                expanded_key(Some("urn:foreign"), "string"),
            ),
        ] {
            assert!(
                type_provably_not_derived(&derived, &base, &ctx),
                "{derived}/{base}"
            );
        }
    }

    #[test]
    fn mutation_substitution_affiliation_keeps_the_zero_based_depth_allowance() {
        use core::fmt::Write as _;
        let mut source = String::from(r#"<xs:element name="head"/>"#);
        for index in 0..=MAX_COMPILE_DEPTH {
            let head = if index == MAX_COMPILE_DEPTH {
                "head".to_string()
            } else {
                format!("m{}", index + 1)
            };
            write!(
                source,
                r#"<xs:element name="m{index}" substitutionGroup="{head}"/>"#
            )
            .unwrap();
        }
        let ctx = mutation_ctx(&source);
        let mut member = particle("m0", 1, MaxOccurs::Bounded(1));
        if let Term::Element(decl) = &mut member.term {
            decl.substitution_group = vec![(None, "m1".into())];
        }
        assert!(!particle_restriction_invalid(
            Occ::of(&member),
            Occ::of(&particle("head", 1, MaxOccurs::Bounded(1))),
            &ctx,
            0
        ));
        assert!(!ctx.depth_exhausted.get());
    }

    #[test]
    fn occurrence_bounds_and_namespace_algebra_keep_boundary_meaning() {
        let sequence = group(
            Compositor::Sequence,
            vec![
                particle("a", 2, MaxOccurs::Bounded(3)),
                particle("b", 0, MaxOccurs::Unbounded),
            ],
        );
        assert_eq!(group_occurrence_bounds(&sequence), (2, None));
        assert_eq!(
            group_occurrence_bounds(&group(
                Compositor::Choice,
                vec![
                    particle("a", 2, MaxOccurs::Bounded(3)),
                    particle("b", 0, MaxOccurs::Bounded(4)),
                ],
            )),
            (0, Some(4))
        );
        assert_eq!(
            group_occurrence_bounds(&group(
                Compositor::Choice,
                vec![particle("never", 1, MaxOccurs::Bounded(0))],
            )),
            (0, Some(0))
        );
        assert_eq!(content_occurrence_bounds(&Content::Empty), (0, Some(0)));
        assert!(matches!(
            mul_max(MaxOccurs::Bounded(4), MaxOccurs::Bounded(3)),
            MaxOccurs::Bounded(12)
        ));
        assert!(matches!(
            mul_max(MaxOccurs::Bounded(0), MaxOccurs::Unbounded),
            MaxOccurs::Bounded(0)
        ));
        assert!(matches!(
            mul_max(MaxOccurs::Unbounded, MaxOccurs::Bounded(3)),
            MaxOccurs::Unbounded
        ));

        let target = Some("urn:target");
        let any = wildcard(WildcardNs::Any, ProcessContents::Strict);
        let other = wildcard(WildcardNs::Other, ProcessContents::Strict);
        let local = wildcard(
            WildcardNs::List(vec![None, Some("urn:other".to_string())]),
            ProcessContents::Lax,
        );
        let excluded = wildcard(
            WildcardNs::NotList(vec![Some("urn:blocked".to_string())]),
            ProcessContents::Skip,
        );
        assert!(wildcard_permits(&any, None, target));
        assert!(wildcard_permits(&other, Some("urn:other"), target));
        assert!(!wildcard_permits(&other, Some("urn:target"), target));
        assert!(wildcard_permits(&local, None, target));
        assert!(!wildcard_permits(&local, Some("urn:target"), target));
        assert!(wildcard_permits(&excluded, Some("urn:target"), target));
        assert!(!wildcard_permits(&excluded, Some("urn:blocked"), target));
        assert!(wildcard_ns_overlap(
            &WildcardNs::Other,
            &WildcardNs::List(vec![Some("urn:other".to_string())]),
            target
        ));
        assert!(!wildcard_ns_overlap(
            &WildcardNs::List(vec![Some("urn:left".to_string())]),
            &WildcardNs::List(vec![Some("urn:right".to_string())]),
            target
        ));
        assert!(wildcard_ns_subset(
            &WildcardNs::List(vec![Some("urn:other".to_string())]),
            &WildcardNs::Other,
            target
        ));
        assert!(!wildcard_ns_subset(
            &WildcardNs::List(vec![Some("urn:target".to_string())]),
            &WildcardNs::Other,
            target
        ));
        assert!(wildcard_ns_subset(
            &WildcardNs::NotList(vec![
                Some("urn:left".to_string()),
                Some("urn:right".to_string())
            ]),
            &WildcardNs::NotList(vec![Some("urn:left".to_string())]),
            target
        ));
        assert!(!wildcard_ns_subset(
            &WildcardNs::Any,
            &WildcardNs::List(vec![None]),
            target
        ));
        assert_eq!(process_contents_rank(ProcessContents::Strict), 2);
        assert_eq!(process_contents_rank(ProcessContents::Lax), 1);
        assert_eq!(process_contents_rank(ProcessContents::Skip), 0);
    }

    #[test]
    fn restriction_diagnostics_describe_the_exact_violation() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let derived = Content::Elements(group(
            Compositor::Sequence,
            vec![particle("a", 2, MaxOccurs::Bounded(2))],
        ));
        let base = Content::Elements(group(
            Compositor::Sequence,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        ));
        check_restriction_cardinality(&derived, &base, &ctx);
        assert_eq!(
            ctx.errors.borrow().as_slice(),
            [
                "restriction requires more element occurrences than the base type permits",
                "restriction permits more element occurrences than the base type allows",
            ]
        );

        let lower_min = Content::Elements(group(
            Compositor::Sequence,
            vec![particle("a", 0, MaxOccurs::Bounded(1))],
        ));
        check_restriction_cardinality(&lower_min, &base, &ctx);
        assert_eq!(
            last_error(&ctx),
            "restriction permits fewer element occurrences than the base type requires"
        );

        let derived_open = OpenContent {
            mode: OpenContentMode::Interleave,
            wildcard: wildcard(WildcardNs::Any, ProcessContents::Skip),
        };
        check_open_content_restriction(None, Some(&derived_open), false, false, &ctx);
        assert_eq!(
            last_error(&ctx),
            "a restriction may not add open content absent from the base type"
        );

        let base_open = OpenContent {
            mode: OpenContentMode::Suffix,
            wildcard: wildcard(
                WildcardNs::List(vec![Some("urn:base".to_string())]),
                ProcessContents::Strict,
            ),
        };
        check_open_content_restriction(Some(&base_open), Some(&derived_open), false, false, &ctx);
        assert_eq!(
            &ctx.errors.borrow()[4..],
            [
                "a restriction may not widen suffix open content to interleave with a non-empty content model",
                "a restriction's open content wildcard must be a subset of the base's",
                "a restriction's open content may not weaken processContents",
            ]
        );

        let derived_content = Content::Elements(group(
            Compositor::Sequence,
            vec![particle("introduced", 1, MaxOccurs::Bounded(1))],
        ));
        check_restriction_subsumption(&derived_content, &base, &ctx);
        assert_eq!(
            last_error(&ctx),
            "restriction introduces element \"introduced\" not permitted by the base type"
        );
    }

    #[test]
    fn nfa_and_language_subset_distinguish_acceptance_and_bailout() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let derived = Content::Elements(group(
            Compositor::Sequence,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        ));
        let same = Content::Elements(group(
            Compositor::Sequence,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        ));
        let reordered = Content::Elements(group(
            Compositor::Sequence,
            vec![
                particle("b", 1, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        ));
        assert_eq!(content_language_subset(&derived, &same, &ctx), Some(true));
        assert_eq!(
            content_language_subset(&derived, &reordered, &ctx),
            Some(false)
        );
        assert_eq!(
            content_language_subset(
                &derived,
                &Content::Elements(group(
                    Compositor::All,
                    vec![particle("a", 1, MaxOccurs::Bounded(1))]
                )),
                &ctx
            ),
            None
        );

        let optional = Particle {
            term: Term::Element(declaration("optional")),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let repeated = Particle {
            term: Term::Element(declaration("many")),
            min_occurs: 1,
            max_occurs: MaxOccurs::Unbounded,
        };
        let mut builder = NameNfaBuilder::new();
        let optional_frag = builder.build_particle(&optional);
        assert!(optional_frag.nullable);
        assert_eq!(optional_frag.first.len(), 1);
        let repeated_frag = builder.build_particle(&repeated);
        assert!(!repeated_frag.nullable);
        assert_eq!(repeated_frag.first.len(), 1);
        assert_eq!(repeated_frag.last.len(), 2);

        let empty_choice = group(Compositor::Choice, Vec::new());
        let empty_frag = NameNfaBuilder::new().build_group(&empty_choice);
        assert!(!empty_frag.nullable);
        assert_eq!(empty_frag.first.len(), 0);
        let wildcard_group = group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        );
        let mut wildcard_builder = NameNfaBuilder::new();
        wildcard_builder.build_group(&wildcard_group);
        assert!(!wildcard_builder.ok);
    }

    #[test]
    fn particle_and_group_mappings_reject_invalid_shapes() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let derived = particle("derived", 1, MaxOccurs::Bounded(1));
        let base = particle("base", 1, MaxOccurs::Bounded(1));
        assert!(particle_restriction_invalid(
            Occ::of(&derived),
            Occ::of(&base),
            &ctx,
            0
        ));

        let derived_any = Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Skip)),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&derived_any),
            Occ::of(&base),
            &ctx,
            0
        ));

        let all_base = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let missing_required = group(Compositor::Sequence, Vec::new());
        assert!(sequence_restricts_all_invalid(
            &missing_required,
            &all_base,
            &ctx,
            0
        ));
        assert!(base_all_required_uncovered(&missing_required, &all_base));

        let choice_base = group(
            Compositor::Choice,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let reversed_choice = group(
            Compositor::Choice,
            vec![
                particle("b", 1, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let mut xsd10_ctx = test_ctx(vec![Document::new().unwrap()]);
        xsd10_ctx.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        assert!(group_group_invalid(
            &reversed_choice,
            &choice_base,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &xsd10_ctx,
            0
        ));

        let one_member_wrapper = Content::Elements(group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Group(group(
                    Compositor::Sequence,
                    vec![particle("a", 2, MaxOccurs::Bounded(3))],
                )),
                min_occurs: 2,
                max_occurs: MaxOccurs::Bounded(4),
            }],
        ));
        let (_, min, max) = effective_root_group(&one_member_wrapper).unwrap();
        assert_eq!(min, 2);
        assert!(matches!(max, MaxOccurs::Bounded(4)));

        let leaves = group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Group(group(
                    Compositor::Choice,
                    vec![
                        particle("a", 1, MaxOccurs::Bounded(1)),
                        particle("b", 1, MaxOccurs::Bounded(1)),
                    ],
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        );
        let mut flat = Vec::new();
        collect_leaf_particles(&leaves, &mut flat);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0].min_occurs, 1);

        let flattened_input = [
            Particle {
                term: Term::Group(group(
                    Compositor::Sequence,
                    vec![particle("a", 1, MaxOccurs::Bounded(1))],
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            },
            particle("never", 0, MaxOccurs::Bounded(0)),
        ];
        let mut sequence = Vec::new();
        flatten_sequence_particles(&flattened_input, &mut sequence, 0);
        assert_eq!(sequence.len(), 1);
        assert!(matches!(&sequence[0].term, Term::Element(e) if e.name == "a"));
    }

    #[test]
    fn element_restrictions_collect_nested_terms_and_report_inconsistency() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let mut derived = declaration("same");
        derived.type_ref = TypeRef::named_local("xs:string");
        let mut base = declaration("same");
        base.type_ref = TypeRef::named_local("xs:int");
        check_restriction_element_types(&derived, &base, &ctx);
        assert_eq!(
            last_error(&ctx),
            "restriction element \"same\" type \"string\" is not validly derived from the base element's type \"int\""
        );

        let mut nillable = declaration("same");
        nillable.nillable = true;
        check_restriction_subsumption(
            &Content::Elements(group(
                Compositor::Sequence,
                vec![Particle {
                    term: Term::Element(nillable),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            )),
            &Content::Elements(group(
                Compositor::Sequence,
                vec![particle("same", 1, MaxOccurs::Bounded(1))],
            )),
            &ctx,
        );
        assert_eq!(
            last_error(&ctx),
            "restriction makes non-nillable element \"same\" nillable"
        );

        let inconsistent = Content::Elements(group(
            Compositor::Sequence,
            vec![
                particle("duplicate", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Element(ElementDecl {
                        type_ref: TypeRef::named_local("xs:int"),
                        ..declaration("duplicate")
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        ));
        check_element_declarations_consistent(&inconsistent, &ctx);
        assert_eq!(
            last_error(&ctx),
            "element \"duplicate\" is declared with inconsistent types in one content model"
        );

        let nested = group(
            Compositor::Sequence,
            vec![
                Particle {
                    term: Term::Group(group(
                        Compositor::Choice,
                        vec![
                            particle("kept", 1, MaxOccurs::Bounded(1)),
                            Particle {
                                term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                                min_occurs: 1,
                                max_occurs: MaxOccurs::Bounded(1),
                            },
                        ],
                    )),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                particle("never", 0, MaxOccurs::Bounded(0)),
            ],
        );
        let mut elements = Vec::new();
        let mut wildcards = Vec::new();
        collect_terms(&nested, &mut elements, &mut wildcards);
        assert_eq!(
            elements.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["kept"]
        );
        assert_eq!(wildcards.len(), 1);
    }

    #[test]
    fn all_choice_and_sequence_mappings_cover_required_and_summed_occurrences() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let base_all = group(
            Compositor::All,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(2)),
            ],
        );
        let choice_missing = group(
            Compositor::Choice,
            vec![particle("b", 0, MaxOccurs::Bounded(2))],
        );
        assert!(choice_restricts_all_invalid(&choice_missing, &base_all));

        let choice_extra = group(
            Compositor::Choice,
            vec![particle("extra", 1, MaxOccurs::Bounded(1))],
        );
        assert!(choice_restricts_all_invalid(&choice_extra, &base_all));

        let all_extra = group(
            Compositor::All,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("extra", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(all_all_invalid(&all_extra, &base_all, &ctx, 0));

        let complete_all = group(
            Compositor::All,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(!all_all_invalid(&complete_all, &base_all, &ctx, 0));

        let sequence_base = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(element_restricts_sequence_invalid(
            &declaration("a"),
            1,
            Occ::of(&sequence_base),
            &ctx,
            true
        ));
        assert!(!element_restricts_sequence_invalid(
            &declaration("a"),
            1,
            Occ::of(&sequence_base),
            &ctx,
            false
        ));

        let mut flattened = BTreeMap::new();
        let branch = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 2, MaxOccurs::Bounded(3)),
                    particle("a", 1, MaxOccurs::Bounded(2)),
                ],
            )),
            min_occurs: 2,
            max_occurs: MaxOccurs::Bounded(4),
        };
        assert!(flatten_branch_elements(&branch, 1, Some(1), &mut flattened));
        assert_eq!(flattened.get("a"), Some(&(6, Some(20))));

        let base_choice = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let derived_choice = [particle("b", 1, MaxOccurs::Bounded(1))];
        assert!(choice_lax_from(
            &[&derived_choice[0]],
            &base_choice,
            0,
            0,
            &ctx,
            0
        ));

        let base_sequence = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 0, MaxOccurs::Bounded(1)),
        ];
        let derived_sequence = [particle("a", 1, MaxOccurs::Bounded(1))];
        assert!(seq_ordered_match(
            &derived_sequence,
            &base_sequence,
            &ctx,
            0
        ));
    }

    #[test]
    fn type_provably_not_derived_sees_annotated_composites_and_user_type_chains() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="AnnotatedList"><xs:annotation><xs:documentation>items</xs:documentation></xs:annotation><xs:list itemType="xs:string"/></xs:simpleType>
              <xs:simpleType name="PlainUnion"><xs:union memberTypes="xs:int xs:boolean"/></xs:simpleType>
              <xs:simpleType name="Text"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="Text2"><xs:restriction base="Text"/></xs:simpleType>
            </xs:schema>"#))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);

        assert!(type_provably_not_derived("AnnotatedList", "string", &ctx));
        assert!(type_provably_not_derived(
            "AnnotatedList",
            "PlainUnion",
            &ctx
        ));
        assert!(type_provably_not_derived("Text2", "int", &ctx));
        assert!(!type_provably_not_derived("Text2", "string", &ctx));
    }

    #[test]
    fn type_derivation_and_builtin_hierarchy_follow_bases_and_extensions() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Text"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="Number"><xs:restriction base="xs:int"/></xs:simpleType>
              <xs:simpleType name="Listed"><xs:list itemType="xs:string"/></xs:simpleType>
              <xs:complexType name="Base"><xs:sequence/></xs:complexType>
              <xs:complexType name="Restricted"><xs:complexContent><xs:restriction base="Base"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
              <xs:complexType name="Extended"><xs:complexContent><xs:extension base="Restricted"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);

        assert!(builtin_derived_from(
            BuiltIn::UnsignedByte,
            BuiltIn::Integer
        ));
        assert!(builtin_derived_from(
            BuiltIn::DateTimeStamp,
            BuiltIn::DateTime
        ));
        assert!(!builtin_derived_from(BuiltIn::String, BuiltIn::Decimal));
        assert!(!type_provably_not_derived("Text", "string", &ctx));
        assert!(type_provably_not_derived("Text", "int", &ctx));
        assert!(type_provably_not_derived("Listed", "string", &ctx));
        assert!(complex_derivation_uses_extension("Extended", "Base", &ctx));
        assert!(!complex_derivation_uses_extension(
            "Restricted",
            "Base",
            &ctx
        ));

        let root = ctx.doc(0).document_element_handle().unwrap();
        let extended = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| attr(node, "name").as_deref() == Some("Extended"))
            .unwrap();
        assert_eq!(
            complex_chain_methods_to(extended, "Base", &ctx),
            Some((true, true))
        );
        assert_eq!(complex_type_base(extended).as_deref(), Some("Restricted"));
    }

    #[test]
    fn automaton_and_recursion_limits_keep_their_inclusive_boundaries() {
        let elements: Vec<ElementDecl> = (0..250)
            .map(|index| declaration(&format!("e{index}")))
            .collect();
        let at_cap = group(
            Compositor::Sequence,
            elements
                .iter()
                .map(|element| Particle {
                    term: Term::Element(element.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                })
                .collect(),
        );
        let mut builder = NameNfaBuilder::new();
        builder.build_group(&at_cap);
        assert!(builder.ok);
        assert_eq!(builder.sym.len(), 250);

        let one_past_cap = group(
            Compositor::Sequence,
            (0..251)
                .map(|index| particle(&format!("overflow{index}"), 1, MaxOccurs::Bounded(1)))
                .collect(),
        );
        let mut builder = NameNfaBuilder::new();
        builder.build_group(&one_past_cap);
        assert!(!builder.ok);

        let links = [
            declaration("from"),
            declaration("to"),
            declaration("optional"),
        ];
        let mut builder = NameNfaBuilder::new();
        let from = builder.position(&links[0]);
        let to = builder.position(&links[1]);
        let optional = builder.position(&links[2]);
        builder.link(&[from, optional], &[to]);
        assert_eq!(builder.follow[from], [to]);
        assert_eq!(builder.follow[optional], [to]);

        let sixteen = Particle {
            term: Term::Element(declaration("sixteen")),
            min_occurs: 16,
            max_occurs: MaxOccurs::Bounded(16),
        };
        let mut builder = NameNfaBuilder::new();
        let exact_cap = builder.build_particle(&sixteen);
        assert!(builder.ok);
        assert_eq!(exact_cap.first.len(), 1);
        assert_eq!(exact_cap.last.len(), 1);

        let seventeen = Particle {
            term: Term::Element(declaration("seventeen")),
            min_occurs: 17,
            max_occurs: MaxOccurs::Bounded(17),
        };
        let mut builder = NameNfaBuilder::new();
        assert!(builder.build_particle(&seventeen).nullable);
        assert!(!builder.ok);

        let mut referenced = declaration("referenced");
        referenced.reference = true;
        let mut builder = NameNfaBuilder::new();
        let referenced_term = Term::Element(referenced);
        assert!(builder.build_term(&referenced_term).nullable);
        assert!(!builder.ok);

        let mut substitutable = declaration("substitutable");
        substitutable.substitution_group = vec![(None, "head".into())];
        let mut builder = NameNfaBuilder::new();
        let substitutable_term = Term::Element(substitutable);
        assert!(builder.build_term(&substitutable_term).nullable);
        assert!(!builder.ok);

        let mut term = Term::Element(declaration("leaf"));
        for depth in 0..64 {
            term = Term::Group(group(
                Compositor::Sequence,
                vec![Particle {
                    term,
                    min_occurs: u32::from(depth == 0) + 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            ));
        }
        let (minimum, maximum) = effective_group_occ(&term, 1, MaxOccurs::Bounded(1));
        assert_eq!(minimum, 2);
        assert!(matches!(maximum, MaxOccurs::Bounded(1)));

        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let left = particle("left", 1, MaxOccurs::Bounded(1));
        let right = particle("right", 1, MaxOccurs::Bounded(1));
        assert!(particle_restriction_invalid(
            Occ::of(&left),
            Occ::of(&right),
            &ctx,
            40
        ));
        assert!(particle_restriction_invalid(
            Occ::of(&left),
            Occ::of(&right),
            &ctx,
            41
        ));
    }

    #[test]
    fn nfa_product_search_processes_the_final_allowed_state() {
        let count = 19_999usize;
        let symbols: Vec<String> = (0..count).map(|index| index.to_string()).collect();
        let mut follow = vec![Vec::new(); count];
        for (index, next) in follow.iter_mut().enumerate().take(count - 1) {
            next.push(index + 1);
        }
        let mut derived = NameNfaBuilder {
            sym: symbols.clone(),
            follow: follow.clone(),
            decls: Vec::new(),
            ok: true,
        };
        let mut base = NameNfaBuilder {
            sym: symbols,
            follow,
            decls: Vec::new(),
            ok: true,
        };
        let chain = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![count - 1],
        };
        assert!(nfa_language_subset(&derived, &chain, &base, &chain));
        derived.sym.push("tail".into());
        base.sym.push("tail".into());
        derived.follow[count - 1].push(count);
        base.follow[count - 1].push(count);
        derived.follow.push(Vec::new());
        base.follow.push(Vec::new());
        let next = NfaFrag {
            last: vec![count],
            ..chain
        };
        assert!(!nfa_language_subset(&derived, &next, &base, &next));
    }

    #[test]
    fn subsumption_uses_any_permitted_base_term_and_checks_every_shadow() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let any = wildcard(WildcardNs::Any, ProcessContents::Strict);

        let empty_all = Content::Elements(group(Compositor::All, Vec::new()));
        let base_all = Content::Elements(group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        ));
        check_restriction_subsumption(&empty_all, &base_all, &ctx);
        assert!(ctx.errors.borrow().is_empty());

        let mut substituted = declaration("unregistered-member");
        substituted.substitution_group = vec![(None, "head".into())];
        check_restriction_subsumption(
            &Content::Elements(group(
                Compositor::Sequence,
                vec![Particle {
                    term: Term::Element(substituted),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            )),
            &base_all,
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty());

        let mut derived = declaration("a");
        derived.nillable = true;
        let mut non_nillable = declaration("a");
        non_nillable.type_ref = TypeRef::named_local("xs:string");
        let mut nillable = declaration("a");
        nillable.nillable = true;
        check_restriction_subsumption(
            &Content::Elements(group(
                Compositor::Sequence,
                vec![Particle {
                    term: Term::Element(derived),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            )),
            &Content::Elements(group(
                Compositor::Sequence,
                vec![
                    Particle {
                        term: Term::Element(non_nillable),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                    Particle {
                        term: Term::Element(nillable),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                ],
            )),
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty());

        let namespace = Some("urn:allowed".to_string());
        let allowed = wildcard(
            WildcardNs::List(vec![namespace.clone()]),
            ProcessContents::Strict,
        );
        let blocked = wildcard(
            WildcardNs::List(vec![Some("urn:blocked".to_string())]),
            ProcessContents::Strict,
        );
        let namespaced = ElementDecl {
            namespace: Some("urn:allowed".into()),
            ..declaration("wild")
        };
        check_restriction_subsumption(
            &Content::Elements(group(
                Compositor::Sequence,
                vec![Particle {
                    term: Term::Element(namespaced),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            )),
            &Content::Elements(group(
                Compositor::Sequence,
                vec![
                    Particle {
                        term: Term::Any(blocked),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                    Particle {
                        term: Term::Any(allowed),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                ],
            )),
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty());

        let shadows_second = Content::Elements(group(
            Compositor::All,
            vec![
                particle("kept", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Any(any.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        ));
        let base_two = Content::Elements(group(
            Compositor::All,
            vec![
                particle("kept", 1, MaxOccurs::Bounded(1)),
                particle("shadowed", 1, MaxOccurs::Bounded(1)),
            ],
        ));
        check_restriction_subsumption(&shadows_second, &base_two, &ctx);
        assert_eq!(
            last_error(&ctx),
            "restriction wildcard shadows base element \"shadowed\""
        );

        let wildcard_restriction = Content::Elements(group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(
                    WildcardNs::List(vec![Some("urn:derived".to_string())]),
                    ProcessContents::Strict,
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        ));
        let wildcard_base = Content::Elements(group(
            Compositor::Sequence,
            vec![
                Particle {
                    term: Term::Any(wildcard(
                        WildcardNs::List(vec![Some("urn:other".to_string())]),
                        ProcessContents::Strict,
                    )),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Any(wildcard(
                        WildcardNs::List(vec![Some("urn:derived".to_string())]),
                        ProcessContents::Strict,
                    )),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        ));
        let errors_before_wildcard = ctx.errors.borrow().len();
        check_restriction_subsumption(&wildcard_restriction, &wildcard_base, &ctx);
        assert_eq!(ctx.errors.borrow().len(), errors_before_wildcard);
    }

    #[test]
    fn wildcard_restriction_and_union_rules_preserve_qname_exclusions() {
        let target = Some("urn:target");
        let key = expanded_key(Some("urn:blocked"), "name");
        let base = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::QName(key.clone())],
        };
        let admitting = wildcard(WildcardNs::Any, ProcessContents::Strict);
        let excluding = Wildcard {
            not_qnames: vec![NotQName::QName(key.clone())],
            ..admitting.clone()
        };
        assert!(!wildcard_is_valid_restriction(&admitting, &base, target));
        assert!(wildcard_is_valid_restriction(&excluding, &base, target));

        let local = wildcard(WildcardNs::List(vec![None]), ProcessContents::Strict);
        let not_local = wildcard(WildcardNs::NotList(vec![None]), ProcessContents::Strict);
        assert!(!base_wildcard_ns_union_is_any(&[&local]));
        assert!(base_wildcard_ns_union_is_any(&[&local, &not_local]));
        assert!(!wildcard_subset_of_union(&admitting, &[&local], target));
        assert!(wildcard_subset_of_union(
            &admitting,
            &[&local, &not_local],
            target
        ));

        let excluded_by_one = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::QName(key.clone())],
        };
        let readmitting_other = wildcard(
            WildcardNs::List(vec![Some("urn:blocked".to_string())]),
            ProcessContents::Strict,
        );
        assert!(wildcard_subset_of_union(
            &admitting,
            &[&excluded_by_one, &readmitting_other],
            target
        ));
        assert!(!wildcard_subset_of_union(
            &admitting,
            &[&excluded_by_one],
            target
        ));
        assert!(wildcard_subset_of_union(
            &excluding,
            &[&excluded_by_one],
            target
        ));
        assert!(
            !wildcard_subset_of_union(&admitting, &[&excluded_by_one, &excluded_by_one], target),
            "a base wildcard excluding the same name does not readmit it"
        );
        assert!(wildcard_subset_of_union(
            &excluding,
            &[&excluded_by_one, &excluded_by_one],
            target
        ));
    }

    #[test]
    fn content_and_attribute_restrictions_retain_every_constraint() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let base = ComplexType {
            attributes: Vec::new(),
            attribute_wildcard: None,
            content: Content::Elements(group(
                Compositor::Sequence,
                vec![particle("child", 1, MaxOccurs::Bounded(1))],
            )),
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        check_restriction_content_constraints(&base, true, &[], &ctx);
        assert_eq!(
            last_error(&ctx),
            "a restriction may not make non-mixed base content mixed"
        );

        let attribute =
            |namespace: Option<&str>, required, fixed: Option<&str>, inheritable| AttributeDecl {
                name: "attribute".into(),
                namespace: namespace.map(Into::into),
                simple_namespace: None,
                simple: SimpleRef::Named("xs:string".into()),
                required,
                prohibited: false,
                fixed: fixed.map(Into::into),
                default: None,
                inheritable,
            };
        let base = ComplexType {
            attributes: vec![
                attribute(Some("urn:other"), false, None, false),
                attribute(None, true, Some("fixed value"), true),
            ],
            attribute_wildcard: None,
            content: Content::Empty,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        let derived = attribute(None, false, None, false);
        let error_count = ctx.errors.borrow().len();
        check_restriction_content_constraints(&base, false, &[derived], &ctx);
        assert_eq!(
            &ctx.errors.borrow()[error_count..],
            [
                "restriction relaxes or prohibits required attribute \"attribute\"",
                "restriction drops the fixed value of attribute \"attribute\"",
                "restriction changes the inheritability of attribute \"attribute\"",
            ]
        );

        let changed_fixed = attribute(None, true, Some("different value"), true);
        check_restriction_content_constraints(&base, false, &[changed_fixed], &ctx);
        assert_eq!(
            last_error(&ctx),
            "restriction changes the fixed value of attribute \"attribute\""
        );

        let suffix = OpenContent {
            mode: OpenContentMode::Suffix,
            wildcard: wildcard(WildcardNs::Any, ProcessContents::Strict),
        };
        let interleave = OpenContent {
            mode: OpenContentMode::Interleave,
            wildcard: wildcard(WildcardNs::Any, ProcessContents::Strict),
        };
        let errors_before_modes = ctx.errors.borrow().len();
        check_open_content_restriction(Some(&suffix), Some(&suffix), false, false, &ctx);
        check_open_content_restriction(Some(&interleave), Some(&interleave), false, false, &ctx);
        check_open_content_restriction(Some(&suffix), Some(&interleave), false, true, &ctx);
        assert_eq!(ctx.errors.borrow().len(), errors_before_modes);
    }

    #[test]
    fn compositor_mappings_cover_order_occurrence_and_wildcard_paths() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);

        let sequence = group(
            Compositor::Sequence,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let all = group(
            Compositor::All,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let choice = group(
            Compositor::Choice,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(group_group_invalid(
            &all,
            &sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0
        ));
        assert!(group_group_invalid(
            &choice,
            &sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0
        ));
        assert!(group_group_invalid(
            &choice,
            &all,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0
        ));
        assert!(group_group_invalid(
            &choice,
            &all,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &xsd10,
            0
        ));

        let base_choice = group(
            Compositor::Choice,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let repeated_sequence = group(
            Compositor::Sequence,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(group_group_invalid(
            &repeated_sequence,
            &base_choice,
            (1, MaxOccurs::Bounded(1)),
            (3, MaxOccurs::Bounded(3)),
            &xsd10,
            0
        ));

        let any = Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let derived = [
            particle("first", 1, MaxOccurs::Bounded(1)),
            particle("second", 1, MaxOccurs::Bounded(1)),
        ];
        assert!(seq_ordered_match(&derived, &[any], &ctx, 0));
        assert!(!seq_ordered_match(
            &[particle("derived", 1, MaxOccurs::Bounded(1))],
            &[particle("base", 1, MaxOccurs::Bounded(1))],
            &ctx,
            0
        ));
        assert!(seq_ordered_match(
            &[particle("a", 1, MaxOccurs::Bounded(1))],
            &[
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("optional", 0, MaxOccurs::Bounded(1)),
            ],
            &ctx,
            0
        ));

        let derived_refs: Vec<&Particle> = derived.iter().collect();
        let base = [
            particle("first", 1, MaxOccurs::Bounded(1)),
            particle("other", 0, MaxOccurs::Bounded(1)),
        ];
        let base_refs: Vec<&Particle> = base.iter().collect();
        let mut failed = BTreeSet::new();
        assert!(!seq_match_from(
            &derived_refs,
            &base_refs,
            0,
            0,
            &ctx,
            0,
            &mut failed
        ));
        assert!(failed.contains(&(0, 0)));
        assert!(!seq_match_from(
            &derived_refs,
            &base_refs,
            0,
            0,
            &ctx,
            0,
            &mut failed
        ));

        let nested_choice = group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Group(group(
                    Compositor::Choice,
                    vec![
                        particle("a", 1, MaxOccurs::Bounded(1)),
                        particle("b", 1, MaxOccurs::Bounded(1)),
                    ],
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        );
        let mut leaves = Vec::new();
        collect_leaf_particles(&nested_choice, &mut leaves);
        assert_eq!(leaves.len(), 2);
        assert!(sequence_restricts_all_invalid(
            &nested_choice,
            &group(
                Compositor::All,
                vec![particle("missing", 1, MaxOccurs::Bounded(1))]
            ),
            &ctx,
            0
        ));
    }

    #[test]
    fn nested_mapping_passes_the_recursion_budget_to_every_particle_comparison() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let last_admitted_parent = u32::try_from(MAX_COMPILE_DEPTH).unwrap() - 1;
        let derived_sequence = group(
            Compositor::Sequence,
            vec![particle("derived", 1, MaxOccurs::Bounded(1))],
        );
        let base_sequence = group(
            Compositor::Sequence,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        );
        assert!(group_group_invalid(
            &derived_sequence,
            &base_sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            last_admitted_parent
        ));

        let base_all = group(
            Compositor::All,
            vec![particle("base", 0, MaxOccurs::Bounded(1))],
        );
        assert!(sequence_restricts_all_invalid(
            &derived_sequence,
            &base_all,
            &ctx,
            last_admitted_parent
        ));

        let base_choice = group(
            Compositor::Choice,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        );
        assert!(sequence_restricts_choice_invalid(
            &derived_sequence,
            &base_choice,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            last_admitted_parent
        ));

        let derived_all = group(
            Compositor::All,
            vec![particle("derived", 1, MaxOccurs::Bounded(1))],
        );
        assert!(all_all_invalid(
            &derived_all,
            &base_all,
            &ctx,
            last_admitted_parent
        ));

        let derived_choice = group(
            Compositor::Choice,
            vec![particle("derived", 1, MaxOccurs::Bounded(1))],
        );
        assert!(choice_unordered_invalid(
            &[&derived_choice.particles[0]],
            &base_choice.particles,
            &ctx,
            last_admitted_parent
        ));
        assert!(!choice_lax_from(
            &[&derived_choice.particles[0]],
            &base_choice.particles,
            0,
            0,
            &ctx,
            last_admitted_parent
        ));
        assert!(!ctx.depth_exhausted.get());
        let exhausted = test_ctx(vec![Document::new().unwrap()]);
        assert!(!group_group_invalid(
            &derived_sequence,
            &base_sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &exhausted,
            u32::try_from(MAX_COMPILE_DEPTH).unwrap()
        ));
        assert!(exhausted.depth_exhausted.get());
    }

    #[test]
    fn nfa_particles_and_mapping_boundaries_are_observable() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);

        let optional_a = particle("a", 0, MaxOccurs::Bounded(1));
        let required_b = particle("b", 1, MaxOccurs::Bounded(1));
        let mut builder = NameNfaBuilder::new();
        let optional_then_required = group(
            Compositor::Sequence,
            vec![optional_a.clone(), required_b.clone()],
        );
        let sequence = builder.build_group(&optional_then_required);
        assert!(!sequence.nullable);
        assert_eq!(sequence.first, [0, 1]);
        assert_eq!(sequence.last, [1]);
        assert_eq!(builder.follow, [vec![1], vec![]]);
        assert_eq!(
            element_key(&ElementDecl {
                namespace: Some("urn:namespace".into()),
                ..declaration("local")
            }),
            "urn:namespace\u{1f}local"
        );

        let mut builder = NameNfaBuilder::new();
        let unbounded_particle = Particle {
            term: Term::Element(declaration("loop")),
            min_occurs: 0,
            max_occurs: MaxOccurs::Unbounded,
        };
        let unbounded = builder.build_particle(&unbounded_particle);
        assert!(unbounded.nullable);
        assert_eq!(unbounded.first, [0]);
        assert_eq!(unbounded.last, [0]);
        assert_eq!(builder.follow, [vec![0]]);

        let mut builder = NameNfaBuilder::new();
        let choice = builder.build_group(&group(
            Compositor::Choice,
            vec![optional_a.clone(), required_b.clone()],
        ));
        assert!(choice.nullable);
        assert_eq!(choice.first, [0, 1]);
        assert_eq!(choice.last, [0, 1]);
        let mut builder = NameNfaBuilder::new();
        let zero_particle = Particle {
            term: Term::Element(declaration("zero")),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(0),
        };
        assert!(builder.build_particle(&zero_particle).nullable);
        assert_eq!(builder.sym.len(), 0);

        let terminal = |name: &str| NameNfaBuilder {
            sym: vec![name.to_string()],
            follow: vec![Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let d_terminal = terminal("a");
        let b_missing = terminal("b");
        let d_frag = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![0],
        };
        assert!(!nfa_language_subset(
            &d_terminal,
            &d_frag,
            &b_missing,
            &d_frag
        ));
        let b_nonterminal = NameNfaBuilder {
            sym: vec!["a".to_string(), "tail".to_string()],
            follow: vec![vec![1], Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let b_frag = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![1],
        };
        assert!(!nfa_language_subset(
            &d_terminal,
            &d_frag,
            &b_nonterminal,
            &b_frag
        ));
        assert!(!nfa_language_subset(
            &terminal("a"),
            &NfaFrag {
                nullable: true,
                first: vec![0],
                last: vec![0],
            },
            &terminal("a"),
            &d_frag,
        ));

        let mut nillable = declaration("same");
        nillable.nillable = true;
        assert!(particle_restriction_invalid(
            Occ::of(&Particle {
                term: Term::Element(nillable),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }),
            Occ::of(&particle("same", 1, MaxOccurs::Bounded(1))),
            &ctx,
            0,
        ));
        let strict_any = Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let lax_any = Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Lax)),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&lax_any),
            Occ::of(&strict_any),
            &ctx,
            0,
        ));
        assert!(!particle_restriction_invalid(
            Occ::of(&strict_any),
            Occ::of(&lax_any),
            &ctx,
            0,
        ));

        let matching_group = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![particle("a", 1, MaxOccurs::Bounded(1))],
            )),
            min_occurs: 2,
            max_occurs: MaxOccurs::Bounded(2),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&matching_group),
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(2))),
            &ctx,
            0,
        ));
        let base_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(2)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 2,
            max_occurs: MaxOccurs::Bounded(2),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(5))),
            Occ::of(&base_choice),
            &ctx,
            0,
        ));
        assert!(particle_restriction_invalid(
            Occ::of(&particle("missing", 1, MaxOccurs::Bounded(1))),
            Occ::of(&base_choice),
            &ctx,
            0,
        ));

        let sequence_base = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 2, MaxOccurs::Bounded(2)),
                    particle("a", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 2,
            max_occurs: MaxOccurs::Bounded(2),
        };
        assert!(element_restricts_sequence_invalid(
            &declaration("a"),
            3,
            Occ::of(&sequence_base),
            &ctx,
            false,
        ));
        assert!(element_restricts_sequence_invalid(
            &declaration("missing"),
            1,
            Occ::of(&sequence_base),
            &ctx,
            true,
        ));

        let base_all = group(
            Compositor::All,
            vec![
                particle("needed", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        );
        let wildcard_sequence = group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        );
        assert!(!base_all_required_uncovered(&wildcard_sequence, &base_all));
        assert!(!sequence_restricts_all_invalid(
            &wildcard_sequence,
            &base_all,
            &ctx,
            0,
        ));
        assert!(sequence_restricts_all_invalid(
            &group(
                Compositor::Sequence,
                vec![particle("unrelated", 1, MaxOccurs::Bounded(1))],
            ),
            &base_all,
            &ctx,
            0,
        ));

        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        let sequence_choice = group(
            Compositor::Sequence,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let repeated_choice = group(
            Compositor::Choice,
            vec![particle("a", 2, MaxOccurs::Bounded(2))],
        );
        assert!(sequence_restricts_choice_invalid(
            &sequence_choice,
            &repeated_choice,
            (1, MaxOccurs::Bounded(1)),
            (2, MaxOccurs::Bounded(2)),
            &xsd10,
            0,
        ));
        let at_min_sequence = group(
            Compositor::Sequence,
            vec![particle("a", 2, MaxOccurs::Bounded(2))],
        );
        assert!(!sequence_restricts_choice_invalid(
            &at_min_sequence,
            &repeated_choice,
            (2, MaxOccurs::Bounded(2)),
            (2, MaxOccurs::Bounded(2)),
            &xsd10,
            0,
        ));
    }

    #[test]
    fn all_choice_and_sequence_boundary_checks_preserve_exact_ranges() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let base_all = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(2))],
        );
        let at_range = group(
            Compositor::Choice,
            vec![particle("a", 1, MaxOccurs::Bounded(2))],
        );
        let below_min = group(
            Compositor::Choice,
            vec![particle("a", 0, MaxOccurs::Bounded(2))],
        );
        let above_max = group(
            Compositor::Choice,
            vec![particle("a", 1, MaxOccurs::Bounded(3))],
        );
        assert!(!choice_restricts_all_invalid(&at_range, &base_all));
        assert!(choice_restricts_all_invalid(&below_min, &base_all));
        assert!(choice_restricts_all_invalid(&above_max, &base_all));

        let nested_sequence = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![particle("a", 2, MaxOccurs::Bounded(3))],
            )),
            min_occurs: 2,
            max_occurs: MaxOccurs::Bounded(4),
        };
        let mut flattened = BTreeMap::new();
        assert!(flatten_branch_elements(
            &nested_sequence,
            3,
            Some(5),
            &mut flattened,
        ));
        assert_eq!(flattened["a"], (6, Some(20)));
        let choice_branch = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!flatten_branch_elements(
            &choice_branch,
            1,
            Some(1),
            &mut BTreeMap::new(),
        ));

        let complete_all = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(2))],
        );
        assert!(!all_all_invalid(&complete_all, &base_all, &ctx, 0));
        assert!(all_all_invalid(
            &group(
                Compositor::All,
                vec![particle("a", 1, MaxOccurs::Bounded(3))],
            ),
            &base_all,
            &ctx,
            0,
        ));

        let ordered_base = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let reversed = [
            particle("b", 1, MaxOccurs::Bounded(1)),
            particle("a", 1, MaxOccurs::Bounded(1)),
        ];
        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        assert!(!choice_lax_match(&reversed, &ordered_base, &xsd10, 0));
        assert!(choice_lax_match(&reversed, &ordered_base, &ctx, 0));
        assert!(choice_unordered_invalid(
            &[&particle("missing", 1, MaxOccurs::Bounded(1))],
            &ordered_base,
            &ctx,
            0,
        ));

        let flattened_input = [Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }];
        let mut flattened = Vec::new();
        flatten_sequence_particles(&flattened_input, &mut flattened, 0);
        assert_eq!(flattened.len(), 2);
        assert!(matches!(&flattened[0].term, Term::Element(e) if e.name == "a"));
        assert!(matches!(&flattened[1].term, Term::Element(e) if e.name == "b"));

        let base = [
            Particle {
                term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            },
            particle("tail", 1, MaxOccurs::Bounded(1)),
        ];
        let derived = [
            particle("one", 1, MaxOccurs::Bounded(1)),
            particle("two", 1, MaxOccurs::Bounded(1)),
            particle("tail", 1, MaxOccurs::Bounded(1)),
        ];
        assert!(seq_ordered_match(&derived, &base, &ctx, 0));

        let mut group_term = Term::Element(declaration("leaf"));
        for multiplier in [2, 3, 5] {
            group_term = Term::Group(group(
                Compositor::Sequence,
                vec![Particle {
                    term: group_term,
                    min_occurs: multiplier,
                    max_occurs: MaxOccurs::Bounded(multiplier),
                }],
            ));
        }
        let (minimum, maximum) = effective_group_occ(&group_term, 1, MaxOccurs::Bounded(1));
        assert_eq!(minimum, 30);
        assert!(matches!(maximum, MaxOccurs::Bounded(30)));
    }

    #[test]
    fn type_and_wildcard_boundary_checks_follow_every_decision_path() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Member"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="PlainUnion"><xs:union memberTypes="Member"/></xs:simpleType>
              <xs:simpleType name="CompositeUnion"><xs:union><xs:simpleType><xs:list itemType="xs:string"/></xs:simpleType></xs:union></xs:simpleType>
              <xs:simpleType name="FreshList"><xs:list itemType="xs:string"/></xs:simpleType>
              <xs:complexType name="Base"><xs:sequence/></xs:complexType>
              <xs:complexType name="Mid"><xs:complexContent><xs:restriction base="Base"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
              <xs:complexType name="Leaf"><xs:complexContent><xs:extension base="Mid"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
              <xs:complexType name="Standalone"><xs:sequence/></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let plain_union = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| attr(node, "name").as_deref() == Some("PlainUnion"))
            .unwrap();
        let composite_union = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| attr(node, "name").as_deref() == Some("CompositeUnion"))
            .unwrap();
        let plain_union_node = xsd_children(plain_union)
            .find(|&node| node.local_name() == Some("union"))
            .unwrap();
        let composite_union_node = xsd_children(composite_union)
            .find(|&node| node.local_name() == Some("union"))
            .unwrap();
        assert!(!union_has_composite_member(plain_union_node, &ctx, 0,));
        assert!(union_has_composite_member(composite_union_node, &ctx, 0,));
        assert!(type_provably_not_derived("FreshList", "PlainUnion", &ctx));
        assert!(!type_provably_not_derived(
            "FreshList",
            "CompositeUnion",
            &ctx,
        ));
        assert!(type_provably_not_derived("Standalone", "Member", &ctx));
        assert!(complex_derivation_uses_extension("Leaf", "Base", &ctx));
        assert!(!complex_derivation_uses_extension("Mid", "Base", &ctx));

        assert!(builtin_derived_from(BuiltIn::Byte, BuiltIn::Decimal));
        assert!(builtin_derived_from(
            BuiltIn::YearMonthDuration,
            BuiltIn::Duration,
        ));
        assert!(!builtin_derived_from(BuiltIn::String, BuiltIn::Token));

        let target = Some("urn:target");
        let only_left = WildcardNs::List(vec![Some("urn:left".into())]);
        let both = WildcardNs::List(vec![Some("urn:left".into()), Some("urn:right".into())]);
        assert!(wildcard_ns_overlap(&only_left, &WildcardNs::Any, target,));
        assert!(!wildcard_ns_overlap(
            &only_left,
            &WildcardNs::List(vec![Some("urn:right".into())]),
            target,
        ));
        assert!(wildcard_ns_subset(&only_left, &both, target));
        assert!(!wildcard_ns_subset(&both, &only_left, target));
        let not_left = WildcardNs::NotList(vec![Some("urn:left".into())]);
        let not_both = WildcardNs::NotList(vec![Some("urn:left".into()), Some("urn:right".into())]);
        assert!(wildcard_ns_subset(&not_both, &not_left, target));
        assert!(!wildcard_ns_subset(&not_left, &not_both, target));

        let base = wildcard(
            WildcardNs::List(vec![Some("urn:left".into())]),
            ProcessContents::Strict,
        );
        let derived = wildcard(
            WildcardNs::List(vec![Some("urn:right".into())]),
            ProcessContents::Strict,
        );
        assert!(!wildcard_is_valid_restriction(&derived, &base, target));
        let single = wildcard(
            WildcardNs::NotList(vec![Some("urn:blocked".into())]),
            ProcessContents::Strict,
        );
        let cover = wildcard(
            WildcardNs::List(vec![Some("urn:blocked".into())]),
            ProcessContents::Strict,
        );
        assert!(base_wildcard_ns_union_is_any(&[&single, &cover]));
        assert!(wildcard_subset_of_union(
            &wildcard(WildcardNs::Any, ProcessContents::Strict),
            &[&single, &cover],
            target,
        ));
    }

    #[test]
    fn subsumption_and_consistency_checks_distinguish_each_candidate() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let derived_nillable = declaration("a");
        let base_non_nillable = ElementDecl {
            type_ref: TypeRef::named_local("xs:int"),
            ..declaration("a")
        };
        let base_nillable = declaration("a");
        check_restriction_subsumption(
            &Content::Elements(group(
                Compositor::Sequence,
                vec![Particle {
                    term: Term::Element(derived_nillable),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            )),
            &Content::Elements(group(
                Compositor::Sequence,
                vec![
                    Particle {
                        term: Term::Element(base_non_nillable),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                    Particle {
                        term: Term::Element(base_nillable),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                ],
            )),
            &ctx,
        );
        assert_eq!(
            last_error(&ctx),
            "restriction element \"a\" type \"string\" is not validly derived from the base element's type \"int\"",
        );

        let wildcard_derived = Content::Elements(group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(
                    WildcardNs::List(vec![Some("urn:derived".into())]),
                    ProcessContents::Strict,
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        ));
        let wildcard_base = Content::Elements(group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(
                    WildcardNs::List(vec![Some("urn:base".into())]),
                    ProcessContents::Strict,
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        ));
        check_restriction_subsumption(&wildcard_derived, &wildcard_base, &ctx);
        assert_eq!(
            last_error(&ctx),
            "restriction wildcard is not a subset of a base-type wildcard",
        );

        let mut ignored_head = declaration("ignored");
        ignored_head.substitution_group = vec![(None, "head".into())];
        let base = Content::Elements(group(
            Compositor::All,
            vec![
                Particle {
                    term: Term::Element(ignored_head),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                particle("shadowed", 1, MaxOccurs::Bounded(1)),
            ],
        ));
        let shadows = Content::Elements(group(
            Compositor::All,
            vec![Particle {
                term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        ));
        let errors_before_shadows = ctx.errors.borrow().len();
        check_restriction_subsumption(&shadows, &base, &ctx);
        assert_eq!(
            &ctx.errors.borrow()[errors_before_shadows..],
            [
                "restriction wildcard is not a subset of a base-type wildcard",
                "restriction wildcard shadows base element \"shadowed\"",
            ],
        );

        let retained = Content::Elements(group(
            Compositor::All,
            vec![
                particle("shadowed", 1, MaxOccurs::Bounded(1)),
                particle("other", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        ));
        let errors_before_retained = ctx.errors.borrow().len();
        check_restriction_subsumption(&retained, &base, &ctx);
        assert_eq!(
            &ctx.errors.borrow()[errors_before_retained..],
            [
                "restriction introduces element \"other\" not permitted by the base type",
                "restriction wildcard is not a subset of a base-type wildcard",
            ],
        );

        let distinct_then_inconsistent = Content::Elements(group(
            Compositor::Sequence,
            vec![
                particle("first", 1, MaxOccurs::Bounded(1)),
                particle("duplicate", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Element(ElementDecl {
                        type_ref: TypeRef::named_local("xs:int"),
                        ..declaration("duplicate")
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        ));
        check_element_declarations_consistent(&distinct_then_inconsistent, &ctx);
        assert_eq!(
            last_error(&ctx),
            "element \"duplicate\" is declared with inconsistent types in one content model",
        );

        let no_alternatives = declaration("a");
        let alternative = ElementDecl {
            alternatives: vec![TypeAlternative {
                test: Some("true()".into()),
                type_ref: TypeRef::named_local("xs:string"),
                namespaces: Rc::default(),
                default_ns: None,
            }],
            ..declaration("a")
        };
        assert!(type_tables_differ(&no_alternatives, &alternative));
        assert!(!type_tables_differ(&no_alternatives, &no_alternatives));
    }

    #[test]
    fn imported_restrictions_apply_structure_except_for_the_xsd_schema_namespace() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"><xs:sequence><xs:element name="a"/><xs:element name="b"/></xs:sequence></xs:complexType>
          <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="Base"><xs:sequence><xs:element name="b"/><xs:element name="a"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
        </xs:schema>"#;
        let doc = Document::parse(StringEventReader::from_str(schema)).unwrap();
        let mut ctx = test_ctx(vec![doc]);
        ctx.imports_present = true;
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let derived = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| attr(node, "name").as_deref() == Some("Derived"))
            .unwrap();
        let restriction = derived
            .descendants()
            .find(|&node| node.local_name() == Some("restriction"))
            .unwrap();
        let derived_content = Content::Elements(group(
            Compositor::Sequence,
            vec![
                particle("b", 1, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        ));
        check_restriction_derivation(
            restriction,
            &ctx,
            &mut Vec::new(),
            "Base",
            &derived_content,
            false,
            &[],
            None,
        );
        assert_eq!(
            last_error(&ctx),
            "content model is not a valid restriction of the base type"
        );
    }

    #[test]
    fn unknowable_namespaceless_bases_keep_the_xsd_namespace_exception_narrow() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Base"><xs:sequence><xs:element name="a"/><xs:element name="b"/></xs:sequence></xs:complexType>
              <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="Base"><xs:sequence><xs:element name="b"/><xs:element name="a"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        ctx.imports_present = true;
        ctx.namespaceless_import = true;
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let derived = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| attr(node, "name").as_deref() == Some("Derived"))
            .unwrap();
        let restriction = derived
            .descendants()
            .find(|&node| node.local_name() == Some("restriction"))
            .unwrap();
        let reversed = Content::Elements(group(
            Compositor::Sequence,
            vec![
                particle("b", 1, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        ));

        let restriction = restriction.handle();
        ctx.target_ns = Some(XSD_NS.into());
        check_restriction_derivation(
            NodeRef::new(ctx.doc(0), restriction),
            &ctx,
            &mut Vec::new(),
            "Base",
            &reversed,
            false,
            &[],
            None,
        );
        assert!(ctx.errors.borrow().is_empty());

        ctx.target_ns = None;
        check_restriction_derivation(
            NodeRef::new(ctx.doc(0), restriction),
            &ctx,
            &mut Vec::new(),
            "Base",
            &reversed,
            false,
            &[],
            None,
        );
        assert_eq!(
            last_error(&ctx),
            "content model is not a valid restriction of the base type",
        );
    }

    #[test]
    fn substitution_sums_and_backtracking_keep_every_occurrence_and_index() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="head"/>
              <xs:element name="first" substitutionGroup="head"/>
              <xs:element name="second" substitutionGroup="head"/>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        let base = group(
            Compositor::All,
            vec![particle("head", 2, MaxOccurs::Bounded(2))],
        );
        let mut first = declaration("first");
        first.substitution_group = vec![(None, "head".into())];
        let mut second = declaration("second");
        second.substitution_group = vec![(None, "head".into())];
        let exact = group(
            Compositor::All,
            vec![
                Particle {
                    term: Term::Element(first.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(second.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        );
        assert!(!all_all_invalid(&exact, &base, &ctx, 0));
        let too_many = group(
            Compositor::All,
            vec![
                Particle {
                    term: Term::Element(first),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(2),
                },
                Particle {
                    term: Term::Element(second),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(2),
                },
            ],
        );
        assert!(all_all_invalid(&too_many, &base, &ctx, 0));

        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        let base_choices = [
            particle("skip", 1, MaxOccurs::Bounded(1)),
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let derived_choices = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        assert!(choice_lax_from(
            &[&derived_choices[0], &derived_choices[1]],
            &base_choices,
            0,
            0,
            &xsd10,
            0,
        ));

        let derived_sequence = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let base_sequence = [
            particle("skip", 0, MaxOccurs::Bounded(1)),
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let mut failed = BTreeSet::new();
        assert!(seq_match_from(
            &[&derived_sequence[0], &derived_sequence[1]],
            &[&base_sequence[0], &base_sequence[1], &base_sequence[2]],
            0,
            0,
            &ctx,
            0,
            &mut failed,
        ));
        assert!(failed.is_empty());
    }

    #[test]
    fn particle_restriction_matrix_exercises_valid_and_invalid_mapping_edges() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let unit_wrapper = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![particle("a", 1, MaxOccurs::Bounded(1))],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let a_once = particle("a", 1, MaxOccurs::Bounded(1));
        assert!(!particle_restriction_invalid(
            Occ::of(&unit_wrapper),
            Occ::of(&a_once),
            &ctx,
            0,
        ));
        assert!(particle_restriction_invalid(
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(1))),
            Occ::of(&particle("a", 2, MaxOccurs::Bounded(2))),
            &ctx,
            0,
        ));

        let mut member = declaration("member");
        member.substitution_group = vec![(None, "head".into())];
        let member_particle = Particle {
            term: Term::Element(member),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&member_particle),
            Occ::of(&particle("head", 1, MaxOccurs::Bounded(1))),
            &ctx,
            0,
        ));

        let list_any = Particle {
            term: Term::Any(wildcard(
                WildcardNs::List(vec![Some("urn:allowed".into())]),
                ProcessContents::Strict,
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let allowed = Particle {
            term: Term::Element(ElementDecl {
                namespace: Some("urn:allowed".into()),
                ..declaration("allowed")
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let blocked = Particle {
            term: Term::Element(ElementDecl {
                namespace: Some("urn:blocked".into()),
                ..declaration("blocked")
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&allowed),
            Occ::of(&list_any),
            &ctx,
            0,
        ));
        assert!(particle_restriction_invalid(
            Occ::of(&blocked),
            Occ::of(&list_any),
            &ctx,
            0,
        ));

        let group_allowed = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![allowed.clone(), allowed.clone()],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let group_mixed = Particle {
            term: Term::Group(group(Compositor::Sequence, vec![allowed, blocked])),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&group_allowed),
            Occ::of(&list_any),
            &ctx,
            0,
        ));
        assert!(particle_restriction_invalid(
            Occ::of(&group_mixed),
            Occ::of(&list_any),
            &ctx,
            0,
        ));

        let choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&a_once),
            Occ::of(&choice),
            &ctx,
            0,
        ));
        assert!(particle_restriction_invalid(
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(2))),
            Occ::of(&choice),
            &ctx,
            0,
        ));

        let multi_sequence = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("other", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&a_once),
            Occ::of(&multi_sequence),
            &ctx,
            0,
        ));
        assert!(element_restricts_sequence_invalid(
            &declaration("a"),
            1,
            Occ::of(&multi_sequence),
            &ctx,
            true,
        ));

        let all_two = group(
            Compositor::All,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let sequence_two = group(
            Compositor::Sequence,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let choice_two = group(
            Compositor::Choice,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(group_group_invalid(
            &all_two,
            &sequence_two,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
        assert!(group_group_invalid(
            &choice_two,
            &sequence_two,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
        assert!(group_group_invalid(
            &choice_two,
            &all_two,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
    }

    #[test]
    fn nfa_and_occurrence_helpers_reject_each_distinct_empty_and_cap_case() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let mut builder = NameNfaBuilder::new();
        let empty_group = group(Compositor::Sequence, Vec::new());
        let empty_sequence = builder.build_group(&empty_group);
        assert!(builder.ok);
        assert!(empty_sequence.nullable);
        assert_eq!(empty_sequence.first.len(), 0);
        assert_eq!(empty_sequence.last.len(), 0);

        let any_term = Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict));
        let mut builder = NameNfaBuilder::new();
        let any_fragment = builder.build_term(&any_term);
        assert!(!builder.ok);
        assert!(any_fragment.nullable);
        assert_eq!(any_fragment.first.len(), 0);

        let mut builder = NameNfaBuilder::new();
        let all_group = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let all_fragment = builder.build_group(&all_group);
        assert!(!builder.ok);
        assert!(all_fragment.nullable);

        let required_choice = group(
            Compositor::Choice,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let mut builder = NameNfaBuilder::new();
        let required_choice_fragment = builder.build_group(&required_choice);
        assert!(!required_choice_fragment.nullable);
        assert_eq!(required_choice_fragment.first, [0, 1]);
        assert_eq!(required_choice_fragment.last, [0, 1]);

        assert_eq!(
            content_language_subset(&Content::Empty, &Content::Empty, &ctx),
            None,
        );
        assert_eq!(
            content_language_subset(
                &Content::Elements(group(
                    Compositor::Sequence,
                    vec![Particle {
                        term: any_term,
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    }],
                )),
                &Content::Elements(group(
                    Compositor::Sequence,
                    vec![particle("a", 1, MaxOccurs::Bounded(1))],
                )),
                &ctx,
            ),
            None,
        );
        assert_eq!(
            content_language_subset(
                &Content::Elements(group(
                    Compositor::Sequence,
                    vec![particle("a", 1, MaxOccurs::Bounded(1))],
                )),
                &Content::Elements(group(
                    Compositor::All,
                    vec![particle("a", 1, MaxOccurs::Bounded(1))],
                )),
                &ctx,
            ),
            None,
        );

        let dead_then_live = group(
            Compositor::Sequence,
            vec![
                particle("dead", 5, MaxOccurs::Bounded(0)),
                particle("live", 3, MaxOccurs::Bounded(4)),
            ],
        );
        assert_eq!(group_occurrence_bounds(&dead_then_live), (3, Some(4)));
        let choices = group(
            Compositor::Choice,
            vec![
                particle("one", 1, MaxOccurs::Bounded(3)),
                particle("two", 2, MaxOccurs::Bounded(2)),
            ],
        );
        assert_eq!(group_occurrence_bounds(&choices), (1, Some(3)));
        assert_eq!(
            particle_occurrence_bounds(&Particle {
                term: Term::Group(group(
                    Compositor::Sequence,
                    vec![particle("a", 2, MaxOccurs::Bounded(3))],
                )),
                min_occurs: 3,
                max_occurs: MaxOccurs::Bounded(4),
            }),
            (6, Some(12)),
        );
    }

    #[test]
    fn structural_recursion_and_limit_boundaries_remain_exact() {
        fn unit_wrapper(levels: usize, compositor: Compositor) -> Particle {
            let mut term = Term::Element(declaration("leaf"));
            for _ in 0..levels {
                term = Term::Group(group(
                    compositor,
                    vec![Particle {
                        term,
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    }],
                ));
            }
            Particle {
                term,
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }
        }

        fn is_leaf(particle: &Particle) -> bool {
            matches!(&particle.term, Term::Element(element) if element.name == "leaf")
        }

        fn complex_chain_schema(count: usize) -> String {
            let mut schema =
                String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
            schema.push_str(r#"<xs:complexType name="Base"><xs:sequence/></xs:complexType>"#);
            for i in 1..=count {
                let base = if i == 1 {
                    "Base".to_string()
                } else {
                    format!("C{}", i - 1)
                };
                schema.push_str(&format!(
                    r#"<xs:complexType name="C{i}"><xs:complexContent><xs:extension base="{base}"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>"#
                ));
            }
            schema.push_str("</xs:schema>");
            schema
        }

        let all = |count| {
            group(
                Compositor::All,
                (0..count)
                    .map(|i| particle(&format!("a{i}"), 1, MaxOccurs::Bounded(1)))
                    .collect(),
            )
        };
        let sequence = |count| {
            group(
                Compositor::Sequence,
                (0..count)
                    .map(|i| particle(&format!("b{i}"), 1, MaxOccurs::Bounded(1)))
                    .collect(),
            )
        };
        let choice = |count| {
            group(
                Compositor::Choice,
                (0..count)
                    .map(|i| particle(&format!("c{i}"), 1, MaxOccurs::Bounded(1)))
                    .collect(),
            )
        };
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        for (derived, base, expected) in [
            (all(1), sequence(2), false),
            (all(3), sequence(2), true),
            (all(2), sequence(1), false),
        ] {
            assert_eq!(
                group_group_invalid(
                    &derived,
                    &base,
                    (1, MaxOccurs::Bounded(1)),
                    (1, MaxOccurs::Bounded(1)),
                    &ctx,
                    0,
                ),
                expected,
            );
        }
        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        for (derived, base, expected) in [
            (choice(1), all(2), false),
            (choice(3), all(2), true),
            (choice(2), all(1), false),
        ] {
            assert_eq!(
                group_group_invalid(
                    &derived,
                    &base,
                    (1, MaxOccurs::Bounded(1)),
                    (1, MaxOccurs::Bounded(1)),
                    &xsd10,
                    0,
                ),
                expected,
            );
        }

        let sequence_wrappers = [unit_wrapper(2, Compositor::Sequence)];
        let mut flattened = Vec::new();
        flatten_sequence_particles(&sequence_wrappers, &mut flattened, 40);
        assert!(is_leaf(flattened[0]));
        flattened.clear();
        flatten_sequence_particles(&sequence_wrappers, &mut flattened, 41);
        assert!(is_leaf(flattened[0]));

        let choice_wrappers = [unit_wrapper(2, Compositor::Choice)];
        flattened.clear();
        flatten_sequence_particles(&choice_wrappers, &mut flattened, 40);
        assert!(is_leaf(flattened[0]));
        flattened.clear();
        flatten_sequence_particles(&choice_wrappers, &mut flattened, 41);
        assert!(is_leaf(flattened[0]));

        let at_normalization_limit = unit_wrapper(64, Compositor::Sequence);
        assert!(matches!(
            normalize_term(&at_normalization_limit.term),
            Term::Element(e) if e.name == "leaf"
        ));
        let one_past_normalization_limit = unit_wrapper(65, Compositor::Sequence);
        assert!(matches!(
            normalize_term(&one_past_normalization_limit.term),
            Term::Element(e) if e.name == "leaf"
        ));

        let no_composite_union = Document::parse(StringEventReader::from_str(
            r#"<xs:union xmlns:xs="http://www.w3.org/2001/XMLSchema" memberTypes="xs:string"/>"#,
        ))
        .unwrap();
        let union_ctx = test_ctx(vec![no_composite_union]);
        let union = union_ctx.doc(0).document_element_handle().unwrap();
        assert!(!union_has_composite_member(
            NodeRef::new(union_ctx.doc(0) as &dyn Navigator, union),
            &union_ctx,
            16
        ));
        assert!(!union_has_composite_member(
            NodeRef::new(union_ctx.doc(0) as &dyn Navigator, union),
            &union_ctx,
            17
        ));

        let mut chain_ctx = test_ctx(vec![
            Document::parse(StringEventReader::from_str(&complex_chain_schema(129))).unwrap(),
        ]);
        register_top_level(&mut chain_ctx, 0);
        assert!(complex_derivation_uses_extension(
            "C127", "Base", &chain_ctx
        ));
        assert!(!complex_derivation_uses_extension(
            "C128", "Base", &chain_ctx
        ));
        assert!(type_provably_not_derived("C126", "Absent", &chain_ctx));
        assert!(!type_provably_not_derived("C127", "Absent", &chain_ctx));
        let &(index, c128) = chain_ctx.complex_types.get("C128").unwrap();
        let &(index_129, c129) = chain_ctx.complex_types.get("C129").unwrap();
        assert_eq!(
            complex_chain_methods_to(
                NodeRef::new(chain_ctx.doc(index) as &dyn Navigator, c128),
                "Base",
                &chain_ctx
            ),
            Some((true, false)),
        );
        assert_eq!(
            complex_chain_methods_to(
                NodeRef::new(chain_ctx.doc(index_129) as &dyn Navigator, c129),
                "Base",
                &chain_ctx
            ),
            None,
        );

        let derived = group(
            Compositor::All,
            vec![particle("derived", 1, MaxOccurs::Bounded(1))],
        );
        let required_base = group(
            Compositor::All,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        );
        let optional_base = group(
            Compositor::All,
            vec![particle("base", 0, MaxOccurs::Bounded(1))],
        );
        assert!(all_all_invalid(
            &derived,
            &required_base,
            &ctx,
            u32::try_from(MAX_COMPILE_DEPTH).unwrap() - 1
        ));
        assert!(all_all_invalid(&derived, &required_base, &ctx, 39));
        assert!(all_all_invalid(&derived, &optional_base, &ctx, 39));

        let derived_sequence = [particle("derived", 1, MaxOccurs::Bounded(1))];
        let base_sequence = [particle("base", 1, MaxOccurs::Bounded(1))];
        let base_sequence_refs = [&base_sequence[0]];
        let mut failed = BTreeSet::new();
        assert!(!seq_match_from(
            &[&derived_sequence[0]],
            &base_sequence_refs,
            0,
            0,
            &ctx,
            39,
            &mut failed,
        ));
        failed.clear();
        let exhausted = test_ctx(vec![Document::new().unwrap()]);
        assert!(seq_match_from(
            &[&derived_sequence[0]],
            &base_sequence_refs,
            0,
            0,
            &exhausted,
            u32::try_from(MAX_COMPILE_DEPTH).unwrap(),
            &mut failed,
        ));
        assert!(exhausted.depth_exhausted.get());
    }

    #[test]
    fn substitution_ranges_distinguish_each_maximum_before_summing() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="head"/>
              <xs:element name="first" substitutionGroup="head"/>
              <xs:element name="second" substitutionGroup="head"/>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        let mut first = declaration("first");
        first.substitution_group = vec![(None, "head".into())];
        let mut second = declaration("second");
        second.substitution_group = vec![(None, "head".into())];
        let derived = group(
            Compositor::All,
            vec![
                Particle {
                    term: Term::Element(first),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(2),
                },
                Particle {
                    term: Term::Element(second),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(2),
                },
            ],
        );
        let base = group(
            Compositor::All,
            vec![particle("head", 0, MaxOccurs::Bounded(3))],
        );
        assert!(all_all_invalid(&derived, &base, &ctx, 0));
    }

    #[test]
    fn mutation_edges_preserve_every_candidate_and_mapping_branch() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);

        let mut terms = Vec::new();
        let mut wildcards = Vec::new();
        let dead_then_live = group(
            Compositor::Sequence,
            vec![
                particle("dead", 0, MaxOccurs::Bounded(0)),
                particle("live", 1, MaxOccurs::Bounded(1)),
            ],
        );
        collect_terms(&dead_then_live, &mut terms, &mut wildcards);
        assert_eq!(
            terms
                .iter()
                .map(|element| element.name.as_str())
                .collect::<Vec<_>>(),
            ["live"]
        );
        assert!(wildcards.is_empty());

        let inconsistent = Content::Elements(group(
            Compositor::Sequence,
            vec![
                particle("same", 1, MaxOccurs::Bounded(1)),
                particle("other", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Element(ElementDecl {
                        type_ref: TypeRef::named_local("xs:int"),
                        ..declaration("same")
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        ));
        check_element_declarations_consistent(&inconsistent, &ctx);
        assert_eq!(
            last_error(&ctx),
            "element \"same\" is declared with inconsistent types in one content model",
        );

        let attribute = |name: &str, required: bool| AttributeDecl {
            name: name.into(),
            namespace: None,
            simple_namespace: None,
            simple: SimpleRef::Named("xs:string".into()),
            required,
            prohibited: false,
            fixed: None,
            default: None,
            inheritable: false,
        };
        let base_type = ComplexType {
            attributes: vec![attribute("required", true)],
            attribute_wildcard: None,
            content: Content::Empty,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        check_restriction_content_constraints(
            &base_type,
            false,
            &[attribute("unmatched", false), attribute("required", false)],
            &ctx,
        );
        assert_eq!(
            last_error(&ctx),
            "restriction relaxes or prohibits required attribute \"required\"",
        );

        let empty_derived = Content::Elements(group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Group(group(
                    Compositor::Sequence,
                    vec![particle("different", 1, MaxOccurs::Bounded(1))],
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(0),
            }],
        ));
        let nonempty_base = Content::Elements(group(
            Compositor::Sequence,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        ));
        let error_count = ctx.errors.borrow().len();
        check_restriction_structure(&empty_derived, &nonempty_base, &ctx);
        assert_eq!(ctx.errors.borrow().len(), error_count);

        let d_nonterminal = NameNfaBuilder {
            sym: vec!["a".to_string(), "tail".to_string()],
            follow: vec![vec![1], Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let d_nonterminal_frag = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![1],
        };
        let b_missing = NameNfaBuilder {
            sym: vec!["b".to_string()],
            follow: vec![Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let b_missing_frag = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![0],
        };
        assert!(!nfa_language_subset(
            &d_nonterminal,
            &d_nonterminal_frag,
            &b_missing,
            &b_missing_frag,
        ));

        let d_partially_accepting = NameNfaBuilder {
            sym: vec!["a".to_string(), "a".to_string()],
            follow: vec![Vec::new(), Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let d_partially_accepting_frag = NfaFrag {
            nullable: false,
            first: vec![0, 1],
            last: vec![0],
        };
        let b_nonaccepting = NameNfaBuilder {
            sym: vec!["a".to_string(), "tail".to_string()],
            follow: vec![Vec::new(), Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let b_nonaccepting_frag = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![1],
        };
        assert!(!nfa_language_subset(
            &d_partially_accepting,
            &d_partially_accepting_frag,
            &b_nonaccepting,
            &b_nonaccepting_frag,
        ));
        let d_accepting = NameNfaBuilder {
            sym: vec!["a".to_string()],
            follow: vec![Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let d_accepting_frag = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![0],
        };
        let b_partially_accepting = NameNfaBuilder {
            sym: vec!["a".to_string(), "a".to_string()],
            follow: vec![Vec::new(), Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let b_partially_accepting_frag = NfaFrag {
            nullable: false,
            first: vec![0, 1],
            last: vec![0],
        };
        assert!(nfa_language_subset(
            &d_accepting,
            &d_accepting_frag,
            &b_partially_accepting,
            &b_partially_accepting_frag,
        ));

        let non_unit_wrapper = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![particle("a", 1, MaxOccurs::Bounded(1))],
            )),
            min_occurs: 2,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&non_unit_wrapper),
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(1))),
            &ctx,
            0,
        ));

        let base_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(3)),
                    particle("a", 1, MaxOccurs::Bounded(2)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(3))),
            Occ::of(&base_choice),
            &ctx,
            0,
        ));

        let fixed_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![Particle {
                    term: Term::Element(ElementDecl {
                        fixed: Some("fixed".into()),
                        ..declaration("a")
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(1))),
            Occ::of(&fixed_choice),
            &ctx,
            0,
        ));

        let sequence_base = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("a", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(element_restricts_sequence_invalid(
            &declaration("a"),
            1,
            Occ::of(&sequence_base),
            &ctx,
            false,
        ));
        let mismatched_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("other", 1, MaxOccurs::Bounded(1)),
                    particle("another", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!element_restricts_sequence_invalid(
            &declaration("a"),
            1,
            Occ::of(&mismatched_choice),
            &ctx,
            true,
        ));

        let any_group = Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let one_element_group = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&any_group),
            Occ::of(&one_element_group),
            &ctx,
            0,
        ));

        let base_all = group(
            Compositor::All,
            vec![particle("a", 0, MaxOccurs::Bounded(1))],
        );
        let nested_extra = group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Group(group(
                    Compositor::Choice,
                    vec![
                        particle("a", 1, MaxOccurs::Bounded(1)),
                        particle("extra", 1, MaxOccurs::Bounded(1)),
                    ],
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        );
        assert!(sequence_restricts_all_invalid(
            &nested_extra,
            &base_all,
            &ctx,
            0,
        ));
        let dead_extra = group(
            Compositor::Sequence,
            vec![particle("extra", 0, MaxOccurs::Bounded(0))],
        );
        assert!(!sequence_restricts_all_invalid(
            &dead_extra,
            &base_all,
            &ctx,
            0,
        ));

        let derived_wildcard = group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(
                    WildcardNs::List(vec![Some("urn:derived".into())]),
                    ProcessContents::Strict,
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        );
        let wildcard_base = group(
            Compositor::All,
            vec![Particle {
                term: Term::Any(wildcard(
                    WildcardNs::List(vec![Some("urn:base".into())]),
                    ProcessContents::Strict,
                )),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        );
        assert!(sequence_restricts_all_invalid(
            &derived_wildcard,
            &wildcard_base,
            &ctx,
            0,
        ));

        let unmatched = group(
            Compositor::Sequence,
            vec![particle("extra", 1, MaxOccurs::Bounded(1))],
        );
        assert!(sequence_restricts_all_invalid(
            &unmatched, &base_all, &ctx, 39
        ));
        let choice_base = group(
            Compositor::Choice,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let mixed_sequence = group(
            Compositor::Sequence,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("extra", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(sequence_restricts_choice_invalid(
            &mixed_sequence,
            &choice_base,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));

        let mut wrapper_term = Term::Element(declaration("leaf"));
        for _ in 0..64 {
            wrapper_term = Term::Group(group(
                Compositor::Sequence,
                vec![Particle {
                    term: wrapper_term,
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            ));
        }
        let inner_two = Term::Group(group(
            Compositor::Sequence,
            vec![Particle {
                term: wrapper_term,
                min_occurs: 2,
                max_occurs: MaxOccurs::Bounded(2),
            }],
        ));
        let (minimum, maximum) = effective_group_occ(&inner_two, 1, MaxOccurs::Bounded(1));
        assert_eq!(minimum, 2);
        assert!(matches!(maximum, MaxOccurs::Bounded(2)));

        let derived_a = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let base_a_and_b = group(
            Compositor::All,
            vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(all_all_invalid(&derived_a, &base_a_and_b, &ctx, 39));
    }

    #[test]
    fn mutation_boundaries_cover_type_tables_groups_and_wildcards() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let alternative = |test: &str, type_name: &str| TypeAlternative {
            test: Some(test.into()),
            type_ref: TypeRef::named_local(type_name),
            namespaces: Rc::default(),
            default_ns: None,
        };
        let alternatives_left = ElementDecl {
            alternatives: vec![
                alternative("first()", "xs:string"),
                alternative("second()", "xs:int"),
            ],
            ..declaration("a")
        };
        let alternatives_right = ElementDecl {
            alternatives: vec![
                alternative("first()", "xs:string"),
                alternative("second()", "xs:string"),
            ],
            ..declaration("a")
        };
        assert!(type_tables_differ(&alternatives_left, &alternatives_right));
        let test_only_difference = ElementDecl {
            alternatives: vec![alternative("second()", "xs:string")],
            ..declaration("a")
        };
        let test_only_base = ElementDecl {
            alternatives: vec![alternative("first()", "xs:string")],
            ..declaration("a")
        };
        assert!(type_tables_differ(&test_only_difference, &test_only_base));

        let mismatch_all = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let mismatch_sequence = group(
            Compositor::Sequence,
            vec![particle("b", 1, MaxOccurs::Bounded(1))],
        );
        assert!(group_group_invalid(
            &mismatch_all,
            &mismatch_sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
        let dead_all = group(
            Compositor::All,
            vec![particle("a", 0, MaxOccurs::Bounded(0))],
        );
        let live_sequence = group(
            Compositor::Sequence,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        assert!(!group_group_invalid(
            &dead_all,
            &live_sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
        let empty_all = group(Compositor::All, Vec::new());
        let empty_sequence = group(Compositor::Sequence, Vec::new());
        assert!(!group_group_invalid(
            &empty_all,
            &empty_sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
        assert!(group_group_invalid(
            &mismatch_sequence,
            &mismatch_all,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            39,
        ));

        let nested_sequence = [Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![Particle {
                    term: Term::Group(group(
                        Compositor::Sequence,
                        vec![particle("leaf", 1, MaxOccurs::Bounded(1))],
                    )),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }];
        let mut flattened = Vec::new();
        flatten_sequence_particles(&nested_sequence, &mut flattened, 39);
        assert!(matches!(flattened[0].term, Term::Element(_)));
        let nested_choice = [Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![Particle {
                    term: Term::Group(group(
                        Compositor::Choice,
                        vec![particle("leaf", 1, MaxOccurs::Bounded(1))],
                    )),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }];
        flattened.clear();
        flatten_sequence_particles(&nested_choice, &mut flattened, 39);
        assert!(matches!(flattened[0].term, Term::Element(_)));

        let mut outer_multiplier = Term::Element(declaration("leaf"));
        for multiplier in [2, 1] {
            outer_multiplier = Term::Group(group(
                Compositor::Sequence,
                vec![Particle {
                    term: outer_multiplier,
                    min_occurs: multiplier,
                    max_occurs: MaxOccurs::Bounded(multiplier),
                }],
            ));
        }
        let (minimum, maximum) = effective_group_occ(&outer_multiplier, 1, MaxOccurs::Bounded(1));
        assert_eq!(minimum, 2);
        assert!(matches!(maximum, MaxOccurs::Bounded(2)));

        let list = WildcardNs::List(vec![Some("urn:left".into()), Some("urn:right".into())]);
        assert!(wildcard_permits(
            &wildcard(list.clone(), ProcessContents::Strict),
            Some("urn:right"),
            Some("urn:target"),
        ));
        assert!(wildcard_ns_overlap(
            &list,
            &WildcardNs::List(vec![Some("urn:other".into()), Some("urn:right".into())]),
            Some("urn:target"),
        ));
        assert!(wildcard_ns_overlap(
            &WildcardNs::Other,
            &WildcardNs::List(vec![Some("urn:other".into()), Some("urn:target".into())]),
            Some("urn:target"),
        ));
        assert!(wildcard_ns_subset(
            &WildcardNs::List(vec![Some("urn:right".into())]),
            &WildcardNs::Other,
            Some("urn:target"),
        ));

        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="BothKinds"><xs:union><xs:simpleType><xs:list itemType="xs:string"/><xs:restriction base="xs:string"/></xs:simpleType></xs:union></xs:simpleType>
              <xs:simpleType name="Fresh"><xs:list itemType="xs:string"/><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="Text"><xs:restriction base="xs:string"/></xs:simpleType>
            </xs:schema>"#))
        .unwrap();
        let mut type_ctx = test_ctx(vec![doc]);
        register_top_level(&mut type_ctx, 0);
        let root = type_ctx.doc(0).document_element_handle().unwrap();
        let both = xsd_children(NodeRef::new(type_ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| attr(node, "name").as_deref() == Some("BothKinds"))
            .unwrap();
        let union = xsd_children(both)
            .find(|&node| node.local_name() == Some("union"))
            .unwrap();
        assert!(union_has_composite_member(union, &type_ctx, 0));
        assert!(type_provably_not_derived("Fresh", "Text", &type_ctx));
        assert!(type_provably_not_derived("Text", "Absent", &type_ctx));
    }

    #[test]
    fn mutation_edges_keep_backtracking_occurrences_and_qnames_distinct() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let derived_choice = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let base_choice = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        assert!(choice_lax_from(
            &[&derived_choice[0], &derived_choice[1]],
            &base_choice,
            0,
            0,
            &ctx,
            0,
        ));

        let derived_at_boundary = [particle("derived", 1, MaxOccurs::Bounded(1))];
        let base_at_boundary = [particle("base", 1, MaxOccurs::Bounded(1))];
        assert!(!choice_lax_from(
            &[&derived_at_boundary[0]],
            &base_at_boundary,
            0,
            0,
            &ctx,
            u32::try_from(MAX_COMPILE_DEPTH).unwrap() - 1,
        ));
        assert!(!ctx.depth_exhausted.get());
        let exhausted = test_ctx(vec![Document::new().unwrap()]);
        assert!(choice_lax_from(
            &[&derived_at_boundary[0]],
            &base_at_boundary,
            0,
            0,
            &exhausted,
            u32::try_from(MAX_COMPILE_DEPTH).unwrap(),
        ));
        assert!(exhausted.depth_exhausted.get());

        let single_sequence = group(
            Compositor::Sequence,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let all_sequence = group(
            Compositor::All,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        assert!(!group_group_invalid(
            &single_sequence,
            &all_sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));

        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        let occurrence_sensitive_base = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 2, MaxOccurs::Bounded(2)),
                    particle("optional", 0, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let occurrence_sensitive_choice =
            group(Compositor::Choice, vec![occurrence_sensitive_base.clone()]);
        let one_a = group(
            Compositor::Sequence,
            vec![particle("a", 0, MaxOccurs::Bounded(1))],
        );
        assert!(sequence_restricts_choice_invalid(
            &one_a,
            &occurrence_sensitive_choice,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &xsd10,
            0,
        ));

        let derived_multi = [
            particle("one", 1, MaxOccurs::Bounded(1)),
            particle("two", 1, MaxOccurs::Bounded(1)),
        ];
        let base_wildcard = [Particle {
            term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }];
        assert!(seq_ordered_match(&derived_multi, &base_wildcard, &ctx, 0));

        assert!(!max_le(MaxOccurs::Unbounded, MaxOccurs::Bounded(1)));
        assert!(!wildcard_ns_overlap(
            &WildcardNs::Other,
            &WildcardNs::List(vec![Some("urn:target".into())]),
            Some("urn:target"),
        ));

        let blocked_key = expanded_key(Some("urn:blocked"), "blocked");
        let other_key = expanded_key(Some("urn:other"), "other");
        let excluding_other_namespaces = Wildcard {
            namespace: WildcardNs::NotList(vec![Some("urn:blocked".into())]),
            process: ProcessContents::Strict,
            not_qnames: vec![
                NotQName::QName(blocked_key.clone()),
                NotQName::QName(other_key.clone()),
            ],
        };
        let admitting_blocked = wildcard(
            WildcardNs::List(vec![Some("urn:blocked".into())]),
            ProcessContents::Strict,
        );
        let derived_any = wildcard(WildcardNs::Any, ProcessContents::Strict);
        assert!(!wildcard_subset_of_union(
            &derived_any,
            &[&excluding_other_namespaces, &admitting_blocked],
            Some("urn:target"),
        ));
    }

    #[test]
    fn substitution_consistency_keeps_reference_and_member_filters_separate() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="head" type="xs:string"/>
              <xs:element name="memberA" type="xs:string" substitutionGroup="missing"/>
              <xs:element name="memberB" type="xs:string" substitutionGroup="head missing"/>
              <xs:element name="untypedHead"/>
              <xs:element name="untypedMember" substitutionGroup="untypedHead"/>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        let reference = |name: &str| ElementDecl {
            reference: true,
            ..declaration(name)
        };
        let local_member = |name: &str| ElementDecl {
            type_ref: TypeRef::named_local("xs:int"),
            ..declaration(name)
        };
        let content =
            |particles: Vec<Particle>| Content::Elements(group(Compositor::Sequence, particles));
        check_element_declarations_consistent(
            &content(vec![
                Particle {
                    term: Term::Element(reference("head")),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(local_member("memberB")),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ]),
            &ctx,
        );
        assert_eq!(
            last_error(&ctx),
            "element \"memberB\" (a substitution-group member) has a type inconsistent with a same-named local element (Element Declarations Consistent)",
        );

        let no_error_before = ctx.errors.borrow().len();
        check_element_declarations_consistent(
            &content(vec![
                Particle {
                    term: Term::Element(reference("unrelated")),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(local_member("memberB")),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ]),
            &ctx,
        );
        assert_eq!(ctx.errors.borrow().len(), no_error_before);

        check_element_declarations_consistent(
            &content(vec![
                Particle {
                    term: Term::Element(reference("untypedHead")),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(local_member("untypedMember")),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ]),
            &ctx,
        );
        assert_eq!(
            ctx.errors.borrow().len(),
            no_error_before,
            "a member whose whole head chain is typeless has no named type to compare"
        );

        let referenced_member = ElementDecl {
            reference: true,
            type_ref: TypeRef::named_local("xs:int"),
            ..declaration("memberB")
        };
        check_element_declarations_consistent(
            &content(vec![
                Particle {
                    term: Term::Element(reference("head")),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(referenced_member),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ]),
            &ctx,
        );
        assert_eq!(ctx.errors.borrow().len(), no_error_before);

        let alternative_reference = ElementDecl {
            reference: true,
            alternatives: vec![TypeAlternative {
                test: Some("true()".into()),
                type_ref: TypeRef::named_local("xs:int"),
                namespaces: Rc::default(),
                default_ns: None,
            }],
            ..declaration("head")
        };
        check_element_declarations_consistent(
            &content(vec![
                Particle {
                    term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(alternative_reference),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ]),
            &ctx,
        );
        assert_eq!(ctx.errors.borrow().len(), no_error_before);

        let alternative_local = ElementDecl {
            alternatives: vec![TypeAlternative {
                test: Some("true()".into()),
                type_ref: TypeRef::named_local("xs:int"),
                namespaces: Rc::default(),
                default_ns: None,
            }],
            ..declaration("head")
        };
        check_element_declarations_consistent(
            &content(vec![
                Particle {
                    term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(reference("head")),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(alternative_local),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ]),
            &ctx,
        );
        assert_eq!(ctx.errors.borrow().len(), no_error_before + 2);
    }

    #[test]
    fn particle_choice_and_sequence_edges_keep_all_guards_observable() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let member = ElementDecl {
            substitution_group: vec![(None, "head".into())],
            ..declaration("missing")
        };
        let member_particle = Particle {
            term: Term::Element(member),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let element_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&member_particle),
            Occ::of(&element_choice),
            &ctx,
            0,
        ));
        let mixed_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    Particle {
                        term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&member_particle),
            Occ::of(&mixed_choice),
            &ctx,
            0,
        ));

        let repeated_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("other", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(2),
        };
        let two_a = particle("a", 1, MaxOccurs::Bounded(2));
        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        assert!(particle_restriction_invalid(
            Occ::of(&two_a),
            Occ::of(&repeated_choice),
            &xsd10,
            0,
        ));
        assert!(!particle_restriction_invalid(
            Occ::of(&two_a),
            Occ::of(&repeated_choice),
            &ctx,
            0,
        ));

        let fixed_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    Particle {
                        term: Term::Element(ElementDecl {
                            fixed: Some("fixed".into()),
                            ..declaration("a")
                        }),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                    particle("other", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(1))),
            Occ::of(&fixed_choice),
            &ctx,
            0,
        ));

        let unmatched_sequence = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("other", 1, MaxOccurs::Bounded(1)),
                    particle("optional", 0, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(element_restricts_sequence_invalid(
            &declaration("missing"),
            1,
            Occ::of(&unmatched_sequence),
            &ctx,
            true,
        ));

        let base_wildcards = group(
            Compositor::All,
            vec![
                Particle {
                    term: Term::Any(wildcard(
                        WildcardNs::List(vec![Some("urn:left".into())]),
                        ProcessContents::Strict,
                    )),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Any(wildcard(
                        WildcardNs::List(vec![Some("urn:right".into())]),
                        ProcessContents::Strict,
                    )),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        );
        let derived_right = group(
            Compositor::Sequence,
            vec![Particle {
                term: Term::Any(wildcard(
                    WildcardNs::List(vec![Some("urn:right".into())]),
                    ProcessContents::Strict,
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        );
        assert!(!sequence_restricts_all_invalid(
            &derived_right,
            &base_wildcards,
            &ctx,
            0,
        ));

        let derived_extra = group(
            Compositor::Sequence,
            vec![particle("extra", 1, MaxOccurs::Bounded(1))],
        );
        let base_choice = group(
            Compositor::Choice,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        );
        assert!(sequence_restricts_choice_invalid(
            &derived_extra,
            &base_choice,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            39,
        ));

        let nested_with_inner_two = |outer_count| {
            let mut term = Term::Group(group(
                Compositor::Sequence,
                vec![Particle {
                    term: Term::Element(declaration("leaf")),
                    min_occurs: 2,
                    max_occurs: MaxOccurs::Bounded(2),
                }],
            ));
            for _ in 0..outer_count {
                term = Term::Group(group(
                    Compositor::Sequence,
                    vec![Particle {
                        term,
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    }],
                ));
            }
            term
        };
        let (minimum, _) =
            effective_group_occ(&nested_with_inner_two(64), 1, MaxOccurs::Bounded(1));
        assert_eq!(minimum, 2);
        let (minimum, _) =
            effective_group_occ(&nested_with_inner_two(63), 1, MaxOccurs::Bounded(1));
        assert_eq!(minimum, 2);
    }

    #[test]
    fn nfa_guard_and_wildcard_lists_keep_final_boundaries_distinct() {
        let count = 20_001usize;
        let symbols: Vec<String> = (0..count).map(|index| index.to_string()).collect();
        let mut follow = vec![Vec::new(); count];
        for (index, next) in follow.iter_mut().enumerate().take(count - 1) {
            next.push(index + 1);
        }
        let derived = NameNfaBuilder {
            sym: symbols.clone(),
            follow: follow.clone(),
            decls: Vec::new(),
            ok: true,
        };
        let base = NameNfaBuilder {
            sym: symbols,
            follow,
            decls: Vec::new(),
            ok: true,
        };
        let chain = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![count - 1],
        };
        assert!(!nfa_language_subset(&derived, &chain, &base, &chain));

        let non_accepting = NameNfaBuilder {
            sym: vec!["a".to_string(), "tail".to_string()],
            follow: vec![Vec::new(), Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let non_accepting_fragment = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![1],
        };
        let missing = NameNfaBuilder {
            sym: vec!["b".to_string()],
            follow: vec![Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let missing_fragment = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![0],
        };
        assert!(!nfa_language_subset(
            &non_accepting,
            &non_accepting_fragment,
            &missing,
            &missing_fragment,
        ));

        let list_wildcard = wildcard(
            WildcardNs::List(vec![Some("urn:left".into()), Some("urn:right".into())]),
            ProcessContents::Strict,
        );
        assert!(wildcard_permits(
            &list_wildcard,
            Some("urn:right"),
            Some("urn:target"),
        ));
    }

    #[test]
    fn mutation_edges_reach_later_candidates_and_recursion_states() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let mut substitute = declaration("substitute");
        substitute.substitution_group = vec![(None, "head".into())];
        check_restriction_subsumption(
            &Content::Elements(group(
                Compositor::Sequence,
                vec![
                    Particle {
                        term: Term::Element(substitute),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                    particle("introduced", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            &Content::Elements(group(
                Compositor::Sequence,
                vec![particle("base", 1, MaxOccurs::Bounded(1))],
            )),
            &ctx,
        );
        assert_eq!(
            last_error(&ctx),
            "restriction introduces element \"introduced\" not permitted by the base type",
        );

        let d = NameNfaBuilder {
            sym: vec!["a".into(), "b".into(), "c".into()],
            follow: vec![vec![2], vec![0, 1], Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let b = NameNfaBuilder {
            sym: vec!["a".into(), "b".into(), "c".into()],
            follow: vec![Vec::new(), vec![0, 1], Vec::new()],
            decls: Vec::new(),
            ok: true,
        };
        let fragment = NfaFrag {
            nullable: false,
            first: vec![0, 1],
            last: vec![2],
        };
        assert!(!nfa_language_subset(&d, &fragment, &b, &fragment));

        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="head"/>
              <xs:element name="member" substitutionGroup="head missing"/>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut substitution_ctx = test_ctx(vec![doc]);
        register_top_level(&mut substitution_ctx, 0);
        assert!(element_substitutes_for(
            &substitution_ctx,
            "member",
            &declaration("head"),
            0,
            &mut BTreeSet::new(),
        ));

        let incomplete_base_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    Particle {
                        term: Term::Any(wildcard(WildcardNs::Any, ProcessContents::Strict)),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&particle("missing", 1, MaxOccurs::Bounded(1))),
            Occ::of(&incomplete_base_choice),
            &ctx,
            0,
        ));

        let cmax_choice = Particle {
            term: Term::Group(group(
                Compositor::Choice,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(2)),
                    particle("a", 1, MaxOccurs::Bounded(3)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!particle_restriction_invalid(
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(3))),
            Occ::of(&cmax_choice),
            &ctx,
            0,
        ));

        let two_a_sequence = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("a", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&particle("a", 1, MaxOccurs::Bounded(1))),
            Occ::of(&two_a_sequence),
            &ctx,
            0,
        ));

        let optional_unmatched_sequence = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("other", 0, MaxOccurs::Bounded(1)),
                    particle("another", 0, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(element_restricts_sequence_invalid(
            &declaration("missing"),
            1,
            Occ::of(&optional_unmatched_sequence),
            &ctx,
            true,
        ));

        let wrapped_derived = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let wrapped_base = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("c", 1, MaxOccurs::Bounded(1)),
                    particle("d", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&wrapped_derived),
            Occ::of(&wrapped_base),
            &ctx,
            39,
        ));
    }

    #[test]
    fn compositor_dispatch_and_flattening_keep_their_depth_and_arity() {
        let mismatch_sequence = group(
            Compositor::Sequence,
            vec![particle("derived", 1, MaxOccurs::Bounded(1))],
        );
        let mismatch_base_sequence = group(
            Compositor::Sequence,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        );
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        assert!(group_group_invalid(
            &mismatch_sequence,
            &mismatch_base_sequence,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            39,
        ));

        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        let mismatch_all = group(
            Compositor::All,
            vec![particle("derived", 1, MaxOccurs::Bounded(1))],
        );
        let mismatch_base_all = group(
            Compositor::All,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        );
        assert!(group_group_invalid(
            &mismatch_all,
            &mismatch_base_all,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &xsd10,
            39,
        ));
        let mismatch_choice = group(
            Compositor::Choice,
            vec![particle("derived", 1, MaxOccurs::Bounded(1))],
        );
        let mismatch_base_choice = group(
            Compositor::Choice,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        );
        assert!(group_group_invalid(
            &mismatch_choice,
            &mismatch_base_choice,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &xsd10,
            39,
        ));

        let optional_base_all = group(
            Compositor::All,
            vec![particle("base", 0, MaxOccurs::Bounded(1))],
        );
        assert!(group_group_invalid(
            &mismatch_sequence,
            &optional_base_all,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            39,
        ));
        let optional_base_choice = group(
            Compositor::Choice,
            vec![particle("base", 1, MaxOccurs::Bounded(1))],
        );
        assert!(group_group_invalid(
            &mismatch_sequence,
            &optional_base_choice,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            39,
        ));

        let derived_choice = group(
            Compositor::Choice,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        let base_all = group(
            Compositor::All,
            vec![particle("a", 2, MaxOccurs::Bounded(2))],
        );
        assert!(choice_restricts_all_invalid(&derived_choice, &base_all));

        let unbounded_then_optional = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    Particle {
                        term: Term::Element(declaration("a")),
                        min_occurs: 0,
                        max_occurs: MaxOccurs::Unbounded,
                    },
                    particle("a", 0, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let zero_max_all = group(
            Compositor::All,
            vec![particle("a", 0, MaxOccurs::Bounded(0))],
        );
        let choice = group(Compositor::Choice, vec![unbounded_then_optional]);
        assert!(!choice_restricts_all_invalid(&choice, &zero_max_all));

        let non_unit_sequence_wrapper = [Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![particle("a", 1, MaxOccurs::Bounded(1))],
            )),
            min_occurs: 2,
            max_occurs: MaxOccurs::Bounded(1),
        }];
        let mut flattened = Vec::new();
        flatten_sequence_particles(&non_unit_sequence_wrapper, &mut flattened, 0);
        assert!(matches!(flattened[0].term, Term::Group(_)));

        let sequence_then_tail = [
            Particle {
                term: Term::Group(group(
                    Compositor::Sequence,
                    vec![particle("a", 1, MaxOccurs::Bounded(1))],
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            },
            particle("tail", 1, MaxOccurs::Bounded(1)),
        ];
        flattened.clear();
        flatten_sequence_particles(&sequence_then_tail, &mut flattened, 0);
        assert_eq!(flattened.len(), 2);
        assert!(matches!(&flattened[1].term, Term::Element(e) if e.name == "tail"));

        let choice_then_tail = [
            Particle {
                term: Term::Group(group(
                    Compositor::Choice,
                    vec![particle("a", 1, MaxOccurs::Bounded(1))],
                )),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            },
            particle("tail", 1, MaxOccurs::Bounded(1)),
        ];
        flattened.clear();
        flatten_sequence_particles(&choice_then_tail, &mut flattened, 0);
        assert_eq!(flattened.len(), 2);
        assert!(matches!(&flattened[1].term, Term::Element(e) if e.name == "tail"));
    }

    #[test]
    fn type_proof_and_cross_document_chain_edges_remain_distinct() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="int"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="Text"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="Plain"><xs:union memberTypes="Text"/></xs:simpleType>
              <xs:simpleType name="Fresh"><xs:list itemType="xs:string"/></xs:simpleType>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        assert!(type_provably_not_derived("long", "int", &ctx));
        assert!(type_provably_not_derived("Fresh", "Plain", &ctx));

        let derived_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Derived"><xs:complexContent><xs:extension base="Base"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let base_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Base"><xs:complexContent><xs:restriction base="Root"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
              <xs:complexType name="Root"><xs:sequence/></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let mut chain_ctx = test_ctx(vec![derived_doc, base_doc]);
        register_top_level(&mut chain_ctx, 0);
        register_top_level(&mut chain_ctx, 1);
        let &(index, node) = chain_ctx.complex_types.get("Derived").unwrap();
        assert_eq!(
            complex_chain_methods_to(
                NodeRef::new(chain_ctx.doc(index) as &dyn Navigator, node),
                "Root",
                &chain_ctx
            ),
            Some((true, true)),
        );

        assert!(wildcard_ns_subset(
            &WildcardNs::List(vec![Some("urn:left".into())]),
            &WildcardNs::List(vec![Some("urn:left".into()), Some("urn:right".into())]),
            Some("urn:target"),
        ));
    }

    #[test]
    fn mapping_recursion_uses_the_exact_depth_and_branch_occurrences() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let wrapped_derived = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let wrapped_base = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("c", 1, MaxOccurs::Bounded(1)),
                    particle("d", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(particle_restriction_invalid(
            Occ::of(&wrapped_derived),
            Occ::of(&wrapped_base),
            &ctx,
            40,
        ));

        let derived_all = group(
            Compositor::All,
            vec![
                particle("derived", 1, MaxOccurs::Bounded(1)),
                particle("kept", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let base_all = group(
            Compositor::All,
            vec![
                particle("base", 1, MaxOccurs::Bounded(1)),
                particle("kept", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        assert!(group_group_invalid(
            &derived_all,
            &base_all,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &xsd10,
            39,
        ));

        let derived_choice = group(
            Compositor::Choice,
            vec![
                particle("derived", 1, MaxOccurs::Bounded(1)),
                particle("kept", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let base_choice = group(
            Compositor::Choice,
            vec![
                particle("base", 1, MaxOccurs::Bounded(1)),
                particle("kept", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(group_group_invalid(
            &derived_choice,
            &base_choice,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &xsd10,
            39,
        ));

        let base_sequence_branch = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let base_branches = [base_sequence_branch];
        let derived_two_a = [particle("a", 2, MaxOccurs::Bounded(2))];
        assert!(choice_unordered_invalid(
            &[&derived_two_a[0]],
            &base_branches,
            &ctx,
            0,
        ));
        let base_only_a = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("a", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let two_a_branch = [base_only_a];
        let derived_exact_two_a = [particle("a", 2, MaxOccurs::Bounded(2))];
        assert!(!choice_unordered_invalid(
            &[&derived_exact_two_a[0]],
            &two_a_branch,
            &ctx,
            0,
        ));

        let ordered_derived = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let ordered_base = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        assert!(choice_lax_from(
            &[&ordered_derived[0], &ordered_derived[1]],
            &ordered_base,
            0,
            0,
            &xsd10,
            0,
        ));
    }

    #[test]
    fn multi_particle_dispatch_keeps_each_recursive_depth() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let derived_all = group(
            Compositor::All,
            vec![
                particle("derived", 1, MaxOccurs::Bounded(1)),
                particle("kept", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let base_all = group(
            Compositor::All,
            vec![
                particle("base", 0, MaxOccurs::Bounded(1)),
                particle("kept", 0, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(group_group_invalid(
            &derived_all,
            &base_all,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            39,
        ));

        let derived_sequence = group(
            Compositor::Sequence,
            vec![
                particle("derived", 1, MaxOccurs::Bounded(1)),
                particle("kept", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(group_group_invalid(
            &derived_sequence,
            &base_all,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            39,
        ));
        let base_choice = group(
            Compositor::Choice,
            vec![
                particle("base", 1, MaxOccurs::Bounded(1)),
                particle("kept", 1, MaxOccurs::Bounded(1)),
            ],
        );
        assert!(group_group_invalid(
            &derived_sequence,
            &base_choice,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            39,
        ));

        let derived_choice = [
            particle("derived", 1, MaxOccurs::Bounded(1)),
            particle("kept", 1, MaxOccurs::Bounded(1)),
        ];
        let base_choice_branches = [
            particle("base", 1, MaxOccurs::Bounded(1)),
            particle("kept", 1, MaxOccurs::Bounded(1)),
        ];
        assert!(!choice_lax_match(
            &derived_choice,
            &base_choice_branches,
            &ctx,
            39,
        ));

        assert!(!wildcard_permits(
            &wildcard(
                WildcardNs::NotList(vec![Some("urn:left".into()), Some("urn:right".into())]),
                ProcessContents::Strict,
            ),
            Some("urn:left"),
            Some("urn:target"),
        ));
    }

    #[test]
    fn substitution_heads_and_abstract_members_keep_their_own_paths() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="head"/>
              <xs:element name="memberA" abstract="true" type="xs:string" substitutionGroup="head"/>
              <xs:element name="memberB" type="xs:string" substitutionGroup="head"/>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut xsd10 = test_ctx(vec![doc]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        register_top_level(&mut xsd10, 0);
        let content = Content::Elements(group(
            Compositor::Sequence,
            vec![
                Particle {
                    term: Term::Element(ElementDecl {
                        reference: true,
                        ..declaration("head")
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(ElementDecl {
                        type_ref: TypeRef::named_local("xs:int"),
                        ..declaration("memberB")
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        ));
        check_element_declarations_consistent(&content, &xsd10);
        assert_eq!(
            last_error(&xsd10),
            "element \"memberB\" (a substitution-group member) has a type inconsistent with a same-named local element (Element Declarations Consistent)",
        );

        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let base = group(
            Compositor::All,
            vec![
                particle("same", 1, MaxOccurs::Bounded(1)),
                particle("other", 0, MaxOccurs::Bounded(1)),
            ],
        );
        let derived = group(
            Compositor::All,
            vec![particle("same", 1, MaxOccurs::Bounded(1))],
        );
        assert!(!all_all_substitution_invalid(&derived, &base, &ctx));

        let sequence_branch = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("a", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let derived = [particle("a", 2, MaxOccurs::Bounded(2))];
        assert!(choice_lax_from(
            &[&derived[0]],
            &[sequence_branch],
            0,
            0,
            &ctx,
            0,
        ));
    }

    #[test]
    fn strict_sequence_branch_mappings_cannot_drop_required_members() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let base_sequence_branch = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let base_choice = group(Compositor::Choice, vec![base_sequence_branch.clone()]);
        let derived_sequence = group(
            Compositor::Sequence,
            vec![particle("a", 1, MaxOccurs::Bounded(1))],
        );
        assert!(sequence_restricts_choice_invalid(
            &derived_sequence,
            &base_choice,
            (1, MaxOccurs::Bounded(1)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));

        let derived_one_a = [particle("a", 1, MaxOccurs::Bounded(1))];
        assert!(!choice_lax_from(
            &[&derived_one_a[0]],
            &[base_sequence_branch],
            0,
            0,
            &ctx,
            0,
        ));

        let two_a_sequence_branch = Particle {
            term: Term::Group(group(
                Compositor::Sequence,
                vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("a", 1, MaxOccurs::Bounded(1)),
                ],
            )),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!choice_lax_from(
            &[&derived_one_a[0]],
            &[two_a_sequence_branch],
            0,
            0,
            &ctx,
            0,
        ));
    }

    #[test]
    fn nfa_builder_budget_and_bailout_paths_stay_bounded() {
        let a_decl = declaration("a");
        let a_term = Term::Element(a_decl);
        let a_particle = particle("a", 1, MaxOccurs::Bounded(1));
        let single_seq = group(Compositor::Sequence, vec![a_particle.clone()]);

        // `charge_step` fails both when already `!ok` and at `MAX_STEPS`.
        let mut budget = NfaBudget {
            follow_edges: 0,
            steps: 0,
        };
        let mut ok = false;
        assert!(!budget.charge_step(&mut ok));
        assert!(!ok);
        budget.steps = NfaBudget::MAX_STEPS;
        ok = true;
        assert!(!budget.charge_step(&mut ok));
        assert!(!ok);

        // `link_with` bails immediately when `!self.ok` or when edge addition exceeds the cap.
        let mut builder = NameNfaBuilder::new();
        builder.ok = false;
        let mut budget = NfaBudget::for_builder(&builder);
        builder.link_with(&[0], &[0], &mut budget);
        assert_eq!(budget.follow_edges, 0);

        let mut builder = NameNfaBuilder::new();
        let wide = vec![0usize; 257];
        let mut budget = NfaBudget::for_builder(&builder);
        builder.link_with(&wide, &wide, &mut budget);
        assert!(!builder.ok);

        // `build_term_with`, `build_particle_with`, and `build_group_with` bail at `MAX_STEPS`.
        let empty: [usize; 0] = [];
        let mut builder = NameNfaBuilder::new();
        let mut exhausted = NfaBudget {
            follow_edges: 0,
            steps: NfaBudget::MAX_STEPS,
        };
        let frag = builder.build_term_with(&a_term, &mut exhausted);
        assert!(!builder.ok);
        assert_eq!(frag.first, empty);

        let mut builder = NameNfaBuilder::new();
        let mut exhausted = NfaBudget {
            follow_edges: 0,
            steps: NfaBudget::MAX_STEPS,
        };
        let frag = builder.build_particle_with(&a_particle, &mut exhausted);
        assert!(!builder.ok);
        assert_eq!(frag.first, empty);

        let mut builder = NameNfaBuilder::new();
        let mut one_left = NfaBudget {
            follow_edges: 0,
            steps: NfaBudget::MAX_STEPS - 1,
        };
        let frag = builder.build_particle_with(&a_particle, &mut one_left);
        assert!(!builder.ok);
        assert_eq!(frag.first, empty);

        let mut builder = NameNfaBuilder::new();
        let mut exhausted = NfaBudget {
            follow_edges: 0,
            steps: NfaBudget::MAX_STEPS,
        };
        let frag = builder.build_group_with(&single_seq, &mut exhausted);
        assert!(!builder.ok);
        assert_eq!(frag.first, empty);

        // `concat_with` bails when `!self.ok` on entry or after `link_with` overflows edges.
        let unit = || NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![0],
        };
        let mut builder = NameNfaBuilder::new();
        builder.ok = false;
        let mut budget = NfaBudget::for_builder(&builder);
        assert!(builder.concat_with(unit(), unit(), &mut budget).nullable);

        let mut builder = NameNfaBuilder::new();
        let mut full_edges = NfaBudget {
            follow_edges: NfaBudget::MAX_FOLLOW_EDGES,
            steps: 0,
        };
        let frag = builder.concat_with(unit(), unit(), &mut full_edges);
        assert!(!builder.ok);
        assert!(frag.nullable);

        // `build_particle_with` bails after `concat_with` on copy 2 when follow edges are full.
        let two_copies = particle("a", 2, MaxOccurs::Bounded(2));
        let mut builder = NameNfaBuilder::new();
        let mut full_edges = NfaBudget {
            follow_edges: NfaBudget::MAX_FOLLOW_EDGES,
            steps: 0,
        };
        let frag = builder.build_particle_with(&two_copies, &mut full_edges);
        assert!(!builder.ok);
        assert!(frag.nullable);

        // `build_particle_with` bails on the unbounded star self-loop when follow edges are full.
        let star_only = particle("a", 0, MaxOccurs::Unbounded);
        let mut builder = NameNfaBuilder::new();
        let mut full_edges = NfaBudget {
            follow_edges: NfaBudget::MAX_FOLLOW_EDGES,
            steps: 0,
        };
        let frag = builder.build_particle_with(&star_only, &mut full_edges);
        assert!(!builder.ok);
        assert!(frag.nullable);

        // `build_group_with` Sequence bails at the top of iteration 3 after iteration 2's concat fails.
        let three_seq = group(
            Compositor::Sequence,
            vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
                particle("c", 1, MaxOccurs::Bounded(1)),
            ],
        );
        let mut builder = NameNfaBuilder::new();
        let mut full_edges = NfaBudget {
            follow_edges: NfaBudget::MAX_FOLLOW_EDGES,
            steps: 0,
        };
        let frag = builder.build_group_with(&three_seq, &mut full_edges);
        assert!(!builder.ok);
        assert!(frag.nullable);
    }

    #[test]
    fn expanded_type_derivation_defers_for_unloaded_namespace() {
        let mut ctx = mutation_ctx("");
        ctx.imports_present = true;
        assert!(!type_provably_not_derived(
            &expanded_key(Some("urn:unloaded"), "Derived"),
            &expanded_key(None, "Base"),
            &ctx,
        ));
        assert!(!type_provably_not_derived(
            &expanded_key(None, "Derived"),
            &expanded_key(Some("urn:unloaded"), "Base"),
            &ctx,
        ));
        assert!(!type_provably_not_derived("xs:int", "ext:Custom", &ctx));
        ctx.imports_present = false;
        assert!(type_provably_not_derived(
            &expanded_key(Some("urn:other"), "Derived"),
            &expanded_key(None, "Base"),
            &ctx,
        ));
    }
}
