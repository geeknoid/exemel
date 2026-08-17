//! Simple-type facet parsing and validation: value/lexical-space checks, co-occurrence rules, and facet-restriction consistency across a derivation chain.

use super::super::regex::PatternMatch;
use super::identity_constraints::*;
use super::*;

/// The implicit `(minInclusive, maxInclusive)` value-space bounds of a built-in integer type, as
/// lexical strings — these constrain a restriction's own range facets even though exemel enforces
/// them via value predicates rather than stored facets. Only the integer family is listed (the
/// bounds are exact XSD constants); everything else contributes no implicit bound.
pub(super) fn builtin_integer_bounds(bi: BuiltIn) -> (Option<&'static str>, Option<&'static str>) {
    use BuiltIn::{
        Byte, Int, Long, NegativeInteger, NonNegativeInteger, NonPositiveInteger, PositiveInteger,
        Short, UnsignedByte, UnsignedInt, UnsignedLong, UnsignedShort,
    };
    match bi {
        PositiveInteger => (Some("1"), None),
        NonNegativeInteger => (Some("0"), None),
        NegativeInteger => (None, Some("-1")),
        NonPositiveInteger => (None, Some("0")),
        UnsignedByte => (Some("0"), Some("255")),
        UnsignedShort => (Some("0"), Some("65535")),
        UnsignedInt => (Some("0"), Some("4294967295")),
        UnsignedLong => (Some("0"), Some("18446744073709551615")),
        Byte => (Some("-128"), Some("127")),
        Short => (Some("-32768"), Some("32767")),
        Int => (Some("-2147483648"), Some("2147483647")),
        Long => (Some("-9223372036854775808"), Some("9223372036854775807")),
        _ => (None, None),
    }
}

/// Facet bound co-constraints (XSD Datatypes §4.3 schema component constraints): over the *effective*
/// range facets of a decimal-derived restriction — its own facets plus any implicit built-in integer
/// bound — the type's value space must be non-empty: `minInclusive ≤ maxInclusive`,
/// `minInclusive < maxExclusive`, `minExclusive < maxInclusive`, `minExclusive < maxExclusive`
/// (XSTS `DataTypes_w3c/positiveInteger_maxExclusive001`). Restricted to the decimal family and only
/// flagged when the two bounds are definitely comparable, so no valid restriction is rejected.
pub(super) fn check_facet_bound_consistency(node: SchemaRef<'_>, bi: BuiltIn, ctx: &Ctx) {
    if !super::super::check::is_decimal_family(bi) {
        return;
    }
    let own = |name: &str| {
        xsd_children(node)
            .find(|&c| c.local_name() == Some(name))
            .and_then(|c| attr(c, "value"))
    };
    let (imp_min, imp_max) = builtin_integer_bounds(bi);
    let min_incl = own("minInclusive").or_else(|| imp_min.map(CompactString::from));
    let max_incl = own("maxInclusive").or_else(|| imp_max.map(CompactString::from));
    let min_excl = own("minExclusive");
    let max_excl = own("maxExclusive");
    // `lo REL hi` where a violation is reported when the relation definitely fails.
    let violates = |lo: &Option<CompactString>, hi: &Option<CompactString>, allow_equal: bool| {
        let (Some(lo), Some(hi)) = (lo, hi) else {
            return false;
        };
        match super::super::check::compare_ordered(bi, lo, hi) {
            Some(Ordering::Greater) => true,
            Some(Ordering::Equal) => !allow_equal,
            _ => false,
        }
    };
    if violates(&min_incl, &max_incl, true)
        || violates(&min_incl, &max_excl, false)
        || violates(&min_excl, &max_incl, false)
        || violates(&min_excl, &max_excl, false)
    {
        ctx.error(
            "the range facets define an empty value space (min bound exceeds max bound)"
                .to_string(),
        );
    }
}

/// A value-space facet (`min`/`maxInclusive`/`Exclusive`, `enumeration`) whose value is not a valid
/// lexical form of the restriction's built-in base type makes the schema invalid — e.g. a `gMonth`
/// bound written in the obsolete `--MM--` form (XSTS `DataTypes_w3c/gMonth_*`). Only checked when the
/// base resolves to a recognised built-in, so user-derived bases stay lenient (FN-safe).
pub(super) fn check_facet_value_lexical(node: SchemaRef<'_>, bi: BuiltIn, ctx: &Ctx) {
    // The counting facets constrain their own `value` regardless of the base type: `length`,
    // `minLength`, `maxLength` and `fractionDigits` take a `nonNegativeInteger`, `totalDigits` a
    // `positiveInteger` (XSD Datatypes §4.3; XSTS DataTypes_w3c/NMTOKENS_minLength004 `value="a"`,
    // NMTOKENS_maxLength001 `value=""`).
    for c in xsd_children(node) {
        let fname = c.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated element nodes, whose local name is always present")]
            "",
        );
        let expect = match fname {
            "length" | "minLength" | "maxLength" | "fractionDigits" => {
                Some((BuiltIn::NonNegativeInteger, "nonNegativeInteger"))
            }
            "totalDigits" => Some((BuiltIn::PositiveInteger, "positiveInteger")),
            _ => None,
        };
        if let Some((ty, tyname)) = expect
            && let Some(value) = attr(c, "value")
            && ty.validate_lexical(&value).is_err()
        {
            ctx.error(format!(
                "facet xs:{fname} value {value:?} is not a valid {tyname}"
            ));
        }
    }
    if matches!(bi, BuiltIn::Unsupported | BuiltIn::Error) {
        return;
    }
    // The built-in list types NMTOKENS/IDREFS/ENTITIES (all resolving to `NmTokens`) carry an
    // effective minLength of 1 (a non-empty list). A restriction cannot weaken that: a `minLength`
    // below 1 is less restrictive than the base, and a `maxLength`/`length` of 0 yields an empty
    // value space (XSTS DataTypes_w3c/NMTOKENS_minLength001/004, NMTOKENS_maxLength001).
    if matches!(bi, BuiltIn::NmTokens) {
        for c in xsd_children(node) {
            let fname = c.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated element nodes, whose local name is always present")]
                "",
            );
            if matches!(fname, "length" | "minLength" | "maxLength")
                && let Some(value) = attr(c, "value")
                && value.trim().parse::<i64>().is_ok_and(|n| n < 1)
            {
                ctx.error(format!(
                    "facet xs:{fname} value {value:?} is below the implicit minLength 1 of a list type"
                ));
            }
        }
    }
    for c in xsd_children(node) {
        let fname = c.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated element nodes, whose local name is always present")]
            "",
        );
        if !matches!(
            fname,
            "minInclusive" | "maxInclusive" | "minExclusive" | "maxExclusive" | "enumeration"
        ) {
            continue;
        }
        if let Some(value) = attr(c, "value") {
            let normalized = super::super::check::apply_white_space(
                super::super::check::builtin_white_space(bi),
                &value,
            );
            if bi.validate_lexical(&normalized).is_err()
                || (bi == BuiltIn::AnyUri
                    && ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10
                    && !crate::xsd::validate::built_in::is_any_uri(value.trim()))
            {
                ctx.error(format!(
                    "facet xs:{fname} value {value:?} is not a valid {}",
                    bi.xsd_name()
                ));
            }
        }
    }
}

/// Whether `value` violates a type's pattern facets. Patterns are grouped by restriction level
/// (levels are AND-combined, alternatives within a level OR-combined); a violation is a level none
/// of whose alternatives match. Both the raw and whitespace-collapsed forms are tried, so the check
/// only fires when the value is invalid under either whiteSpace interpretation (no false rejects).
#[cfg(test)]
fn value_violates_patterns(
    patterns: &[Vec<super::super::regex::Regex>],
    raw: &str,
    collapsed: &str,
) -> bool {
    let mut unlimited = u64::MAX;
    value_violates_patterns_with(
        patterns,
        raw,
        collapsed,
        &mut super::super::regex::MatchScratch::default(),
        &mut unlimited,
    ) != Some(false)
}

/// Like [`value_violates_patterns`], but charges the matching steps to `work` and returns `None`
/// when the allowance or the per-value step cap runs out before the value is decided.
pub(super) fn value_violates_patterns_with(
    patterns: &[Vec<super::super::regex::Regex>],
    raw: &str,
    collapsed: &str,
    scratch: &mut super::super::regex::MatchScratch,
    work: &mut u64,
) -> Option<bool> {
    for level in patterns.iter().filter(|level| !level.is_empty()) {
        let mut matched = false;
        'level: for re in level {
            for candidate in [raw, collapsed] {
                match re.match_charged(candidate, scratch, work) {
                    PatternMatch::Matched => {
                        matched = true;
                        break 'level;
                    }
                    PatternMatch::Unmatched => {}
                    PatternMatch::Exhausted => return None,
                }
            }
        }
        if !matched {
            return Some(true);
        }
    }
    Some(false)
}

/// Facet co-occurrence constraints within a single simpleType restriction step (XSD Datatypes
/// §4.3; XSTS `DataTypes_w3c/*_length*`, `*_minLength*`).
pub(super) fn check_facet_co_occurrence(node: SchemaRef<'_>, ctx: &Ctx) {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for c in node.child_elements() {
        if c.as_node().namespace_uri() != Some(XSD_NS) {
            continue;
        }
        if let Some(fl) = c.as_node().local_name()
            && is_facet(fl)
        {
            *counts.entry(fl).or_default() += 1;
        }
    }
    let has_f = |n: &str| counts.contains_key(n);
    if has_f("length") && (has_f("minLength") || has_f("maxLength")) {
        // §4.3.1.4 "length and minLength or maxLength": co-occurrence is an error UNLESS the
        // min/maxLength is inherited (fixed in an ancestor where length is not) and the ordering
        // holds. The built-in list types IDREFS/NMTOKENS/ENTITIES carry an inherited minLength of 1,
        // so a `length` restriction may co-occur with a restated `minLength <= length` (XSTS
        // DataTypes_w3c/IDREFS_length006, NMTOKENS_length006). maxLength is not inherited by those
        // types, so it stays mutually exclusive.
        let base_bi = attr(node, "base")
            .as_deref()
            .map(|b| referenced_builtin(ctx, node, b));
        let inherited_min_length = matches!(base_bi, Some(BuiltIn::NmTokens));
        let length_val = int_facet_value(node, "length");
        let min_val = int_facet_value(node, "minLength");
        let allowed = (
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The enclosing co-occurrence requires minLength or maxLength, and the following conjunct excludes maxLength; minLength is therefore present whenever this exception succeeds.")]
            inherited_min_length && has_f("minLength")
        ) && !has_f("maxLength")
            && matches!((min_val, length_val), (Some(mn), Some(ln)) if mn <= ln);
        if !allowed {
            ctx.error("xs:length may not co-occur with xs:minLength/xs:maxLength".to_string());
        }
    }
    if has_f("minInclusive") && has_f("minExclusive") {
        ctx.error("xs:minInclusive and xs:minExclusive are mutually exclusive".to_string());
    }
    if has_f("maxInclusive") && has_f("maxExclusive") {
        ctx.error("xs:maxInclusive and xs:maxExclusive are mutually exclusive".to_string());
    }
    for (name, n) in &counts {
        if *n > 1 && !matches!(*name, "enumeration" | "pattern" | "assertion") {
            ctx.error(format!("facet xs:{name} may appear at most once"));
        }
    }
}

/// The integer `value` of a facet child of `node` (e.g. `length`/`minLength`), if present and
/// parseable — used to check the length/min/maxLength ordering exception (§4.3.1.4).
fn int_facet_value(node: SchemaRef<'_>, facet: &str) -> Option<i64> {
    xsd_children(node)
        .find(|&c| c.local_name() == Some(facet))
        .and_then(|c| attr(c, "value"))
        .and_then(|v| v.trim().parse::<i64>().ok())
}

/// Whether `local` is the name of an XSD constraining facet.
pub(super) fn is_facet(local: &str) -> bool {
    matches!(
        local,
        "length"
            | "minLength"
            | "maxLength"
            | "minInclusive"
            | "maxInclusive"
            | "minExclusive"
            | "maxExclusive"
            | "totalDigits"
            | "fractionDigits"
            | "whiteSpace"
            | "pattern"
            | "enumeration"
            | "explicitTimezone"
            | "assertion"
    )
}

pub(super) fn merge_facets(mut base: Facets, derived: Facets) -> Facets {
    if !derived.enumeration.is_empty() {
        base.enumeration = derived.enumeration;
    }
    base.patterns.extend(derived.patterns);
    if derived.length.is_some() {
        base.length = derived.length;
    }
    if derived.min_length.is_some() {
        base.min_length = derived.min_length;
    }
    if derived.max_length.is_some() {
        base.max_length = derived.max_length;
    }
    if derived.min_inclusive.is_some() {
        base.min_inclusive = derived.min_inclusive;
    }
    if derived.max_inclusive.is_some() {
        base.max_inclusive = derived.max_inclusive;
    }
    if derived.min_exclusive.is_some() {
        base.min_exclusive = derived.min_exclusive;
    }
    if derived.max_exclusive.is_some() {
        base.max_exclusive = derived.max_exclusive;
    }
    if derived.total_digits.is_some() {
        base.total_digits = derived.total_digits;
    }
    if derived.fraction_digits.is_some() {
        base.fraction_digits = derived.fraction_digits;
    }
    if derived.white_space.is_some() {
        base.white_space = derived.white_space;
    }
    if derived.explicit_timezone.is_some() {
        base.explicit_timezone = derived.explicit_timezone;
    }
    base.assertions.extend(derived.assertions);
    base.prepare_bounds();
    base
}

/// Only length-family/pattern/enumeration/whiteSpace facets apply to a list, and only
/// pattern/enumeration to a union (XSD Datatypes §4.1.5/§4.2; XSTS `SimpleType_w3c/stF018,stF019`).
pub(super) fn check_variety_facets(restriction: SchemaRef<'_>, ctx: &Ctx, is_list: bool) {
    for facet in xsd_children(restriction) {
        let name = facet.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated element nodes, whose local name is always present")]
            "",
        );
        let applicable = match name {
            "pattern" | "enumeration" | "annotation" | "assertion" => true,
            "length" | "minLength" | "maxLength" | "whiteSpace" => is_list,
            _ => !is_facet(name),
        };
        if !applicable {
            ctx.error(format!(
                "facet xs:{name} does not apply to a {} type",
                if is_list { "list" } else { "union" }
            ));
        }
    }
}

/// Reject facets that are inapplicable to the (atomic) base primitive — conservatively, only for
/// combinations that are *definitely* illegal, so no valid restriction is rejected (XSD Datatypes
/// §4.3; XSTS `DataTypes_w3c`, `SimpleType_w3c`): `totalDigits`/`fractionDigits` only on decimal-derived
/// types; `length`/`min`/`maxLength` never on numeric/boolean/date-time types; and range facets
/// never on boolean, binary, `QName`, `NOTATION` or the string family.
pub(super) fn check_facet_applicability(bi: BuiltIn, restriction: SchemaRef<'_>, ctx: &Ctx) {
    use BuiltIn::{
        AnyUri, Base64Binary, Boolean, Date, DateTime, DateTimeStamp, DayTimeDuration, Double,
        Duration, Float, GDay, GMonth, GMonthDay, GYear, GYearMonth, HexBinary, Language, Name,
        NcName, NmToken, NmTokens, NormalizedString, Notation, QName, String as StringT, Time,
        Token, YearMonthDuration,
    };
    let decimal = super::super::check::is_decimal_family(bi);
    let numeric = decimal || matches!(bi, Float | Double);
    let datetime = matches!(
        bi,
        Date | Time
            | DateTime
            | DateTimeStamp
            | Duration
            | YearMonthDuration
            | DayTimeDuration
            | GYear
            | GMonth
            | GDay
            | GYearMonth
            | GMonthDay
    );
    let string_like = matches!(
        bi,
        StringT | NormalizedString | Token | Language | Name | NcName | NmToken | NmTokens | AnyUri
    );
    for facet in xsd_children(restriction) {
        let name = facet.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated element nodes, whose local name is always present")]
            "",
        );
        let inapplicable = match name {
            "totalDigits" | "fractionDigits" => !decimal,
            "length" | "minLength" | "maxLength" => numeric || datetime || matches!(bi, Boolean),
            "minInclusive" | "maxInclusive" | "minExclusive" | "maxExclusive" => {
                string_like || matches!(bi, Boolean | HexBinary | Base64Binary | QName | Notation)
            }
            // explicitTimezone applies only to the date/time datatypes that may carry a timezone
            // (not durations or any non-temporal type) (XSD 1.1; XSTS Zone/zone007).
            "explicitTimezone" => !matches!(
                bi,
                Date | Time
                    | DateTime
                    | DateTimeStamp
                    | GYear
                    | GMonth
                    | GDay
                    | GYearMonth
                    | GMonthDay
            ),
            _ => false,
        };
        if inapplicable {
            ctx.error(format!("facet xs:{name} does not apply to the base type"));
        }
        // An integer-derived type has fractionDigits fixed at 0, so a non-zero fractionDigits is
        // illegal (XSD Datatypes; XSTS DataTypes_w3c/int_fractionDigits004).
        if name == "fractionDigits"
            && is_integer_type(bi)
            && attr(facet, "value").is_some_and(|v| v.trim() != "0")
        {
            ctx.error("xs:fractionDigits must be 0 for an integer type".to_string());
        }
        // whiteSpace may only become more restrictive (preserve < replace < collapse); a base type
        // whose whiteSpace is fixed above the requested value makes the facet illegal (XSTS
        // DataTypes_w3c/token_whitespace001, normalizedString_whitespace001).
        if name == "whiteSpace"
            && let Some(v) = attr(facet, "value")
            && whitespace_level(v.trim()) < builtin_whitespace_level(bi)
        {
            ctx.error("xs:whiteSpace may not be less restrictive than the base's".to_string());
        }
    }
}

fn whitespace_level(v: &str) -> u8 {
    match v {
        "replace" => 1,
        "collapse" =>
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The sole caller only compares this rank with builtin_whitespace_level, whose maximum is two; neither two nor three is less than any possible builtin rank")]
        {
            2
        }
        _ => 0,
    }
}

/// The fixed whiteSpace restrictiveness of a built-in: `string` is preserve (0), `normalizedString`
/// replace (1), and everything else collapse (2).
fn builtin_whitespace_level(bi: BuiltIn) -> u8 {
    match bi {
        BuiltIn::String => 0,
        BuiltIn::NormalizedString => 1,
        _ => 2,
    }
}

/// Whether a built-in is one of the `integer`-derived types (whose `fractionDigits` is fixed at 0).
fn is_integer_type(bi: BuiltIn) -> bool {
    use BuiltIn::{
        Byte, Int, Integer, Long, NegativeInteger, NonNegativeInteger, NonPositiveInteger,
        PositiveInteger, Short, UnsignedByte, UnsignedInt, UnsignedLong, UnsignedShort,
    };
    matches!(
        bi,
        Integer
            | Int
            | Long
            | Short
            | Byte
            | NonNegativeInteger
            | NonPositiveInteger
            | PositiveInteger
            | NegativeInteger
            | UnsignedLong
            | UnsignedInt
            | UnsignedShort
            | UnsignedByte
    )
}

/// Validate that each `enumeration` / range-facet value in a restriction is a lexically valid
/// instance of the (atomic) base type (XSD Datatypes; XSTS `DataTypes_w3c/*`). Skipped for
/// unrecognised bases (`Unsupported`/`Error`), whose value space we cannot check.
pub(super) fn validate_facet_values_against_base(
    bi: BuiltIn,
    restriction: SchemaRef<'_>,
    ctx: &Ctx,
) {
    if matches!(bi, BuiltIn::Unsupported | BuiltIn::Error) {
        return;
    }
    // The gregorian types accept the original XSD 1.0 `--MM--`-style lexical forms in the XSTS
    // corpus, which exemel's modern `--MM` validators reject; for them only the universally-invalid
    // empty value is flagged (a documented version-sensitivity, not chased).
    let gregorian = matches!(
        bi,
        BuiltIn::GYear | BuiltIn::GMonth | BuiltIn::GDay | BuiltIn::GYearMonth | BuiltIn::GMonthDay
    );
    for facet in xsd_children(restriction) {
        let local = facet.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated element nodes, whose local name is always present")]
            "",
        );
        if !matches!(
            local,
            "enumeration" | "minInclusive" | "maxInclusive" | "minExclusive" | "maxExclusive"
        ) {
            continue;
        }
        let Some(value) = attr(facet, "value") else {
            continue;
        };
        let invalid = if gregorian {
            value.trim().is_empty()
        } else {
            let normalized = super::super::check::apply_white_space(
                super::super::check::builtin_white_space(bi),
                &value,
            );
            bi.validate_lexical(&normalized).is_err()
        };
        if invalid {
            ctx.error(format!(
                "'{local}' facet value {value:?} is not a valid value of the base type"
            ));
        }
        if matches!(bi, BuiltIn::QName | BuiltIn::Notation)
            && let Some((prefix, _)) = value.trim().split_once(':')
            && prefix != "xml"
            && facet.namespace_for_prefix(Some(prefix)).is_none()
        {
            ctx.error(format!(
                "'{local}' facet value {value:?} has an unbound QName prefix"
            ));
        }
        // An `enumeration` value of a `NOTATION`-derived type is a QName that must reference a
        // declared notation (XSTS Notation/name00101m2). Only checkable when the QName's namespace
        // is loaded by this compile, so every candidate notation is registered in `ctx.notations`.
        if local == "enumeration"
            && bi == BuiltIn::Notation
            && ctx.ref_is_knowable(facet, value.trim())
            && !ctx.notations.contains(local_ref(value.trim()))
        {
            ctx.error(format!(
                "enumeration value {value:?} does not reference a declared notation"
            ));
        }
    }
}

/// A derived restriction's facets must *narrow* the base's, not widen them (a slice of Datatype
/// Valid (Restriction); XSTS `DataTypes_w3c/*_maxInclusive007`, `duration_*`). Uses typed comparison
/// for the range facets and skips anything it cannot compare, so no valid restriction is rejected.
/// A base facet marked `fixed` may not be given a different value by a derived restriction (XSD
/// Datatypes §4.1.2; XSTS `yearMonthDuration/d3_4_26si11`). Import-free: walks the base type's
/// restriction chain in the loaded simpleType table. Only the value-bearing (non-additive) facets
/// can be fixed; `pattern`/`enumeration`/`assertion` do not admit `fixed` and are excluded.
pub(super) fn check_fixed_facet_override(
    restriction: SchemaRef<'_>,
    base: Option<&str>,
    ctx: &Ctx,
) {
    const FIXABLE: &[&str] = &[
        "length",
        "minLength",
        "maxLength",
        "minInclusive",
        "maxInclusive",
        "minExclusive",
        "maxExclusive",
        "totalDigits",
        "fractionDigits",
        "whiteSpace",
        "explicitTimezone",
    ];
    let derived: Vec<(String, CompactString)> = xsd_children(restriction)
        .filter_map(|c| {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "xsd_children yields validated ElementRef views with present local names.")]
            let name = c.local_name()?;
            (FIXABLE.contains(&name))
                .then(|| attr(c, "value").map(|v| (name.to_string(), v)))
                .flatten()
        })
        .collect();
    if derived.is_empty() {
        return;
    }
    let mut current = base.map(|b| (restriction, b.to_string()));
    let mut fixed = Vec::new();
    let mut primitive = BuiltIn::Unsupported;
    for depth in 1..=MAX_COMPILE_DEPTH +
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "admit_derivation_depth always returns from this function at MAX_COMPILE_DEPTH plus one, so no additional loop endpoint is reachable.")]
        1
    {
        if !ctx.admit_derivation_depth(depth) {
            return;
        }
        let Some((at, name)) = current.take() else {
            break;
        };
        let Some((idx, node)) = redefine_original_simple_type(ctx, at, &name)
            .or_else(|| simple_type_loc(ctx, at, &name))
        else {
            let key = type_reference_key(ctx, at, &name);
            if key_ns(&key) == Some(XSD_NS) {
                primitive = BuiltIn::resolve(key_local(&key));
            }
            break;
        };
        let bdoc = ctx.doc(idx);
        let Some(r) = xsd_children(NodeRef::new(bdoc as &dyn Navigator, node))
            .find(|&c| c.local_name() == Some("restriction"))
        else {
            break;
        };
        for c in xsd_children(r) {
            let fname = c.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated ElementRef views with present local names.")]
                "",
            );
            if
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Derived facets were filtered to FIXABLE above; any additionally collected non-fixable name cannot match a derived name and cannot emit a fixed-facet diagnostic.")]
            !FIXABLE.contains(&fname) || !xsd_bool_true(attr(c, "fixed").as_deref()) {
                continue;
            }
            let Some(bval) = attr(c, "value") else {
                continue;
            };
            fixed.push((fname.to_string(), bval));
        }
        current = attr(r, "base").map(|b| (r, b.to_string()));
    }
    for (name, value) in fixed {
        if derived.iter().any(|(dn, dv)| {
            if *dn != name || dv.trim() == value.trim() {
                return false;
            }
            let bi = match name.as_str() {
                "length" | "minLength" | "maxLength" | "totalDigits" | "fractionDigits" => {
                    BuiltIn::NonNegativeInteger
                }
                "whiteSpace" | "explicitTimezone" => return true,
                _ => primitive,
            };
            super::super::check::compare_ordered(bi, dv.trim(), value.trim())
                != Some(Ordering::Equal)
        }) {
            ctx.error(format!(
                "facet {name:?} is fixed in the base type and may not be changed"
            ));
        }
    }
}

pub(super) fn check_facet_restriction(own: &Facets, base: &Facets, bi: Option<BuiltIn>, ctx: &Ctx) {
    use Ordering::{Equal, Greater, Less};
    if let (Some(o), Some(b)) = (own.max_length, base.max_length)
        && o > b
    {
        ctx.error("maxLength may not be larger than the base's".to_string());
    }
    if let (Some(o), Some(b)) = (own.min_length, base.min_length)
        && o < b
    {
        ctx.error("minLength may not be smaller than the base's".to_string());
    }
    if let (Some(o), Some(b)) = (own.length, base.length)
        && o != b
    {
        ctx.error("length must equal the base's length".to_string());
    }
    if let (Some(o), Some(b)) = (own.total_digits, base.total_digits)
        && o > b
    {
        ctx.error("totalDigits may not exceed the base's".to_string());
    }
    if let (Some(o), Some(b)) = (own.fraction_digits, base.fraction_digits)
        && o > b
    {
        ctx.error("fractionDigits may not exceed the base's".to_string());
    }
    // whiteSpace may only grow more restrictive across a restriction chain, including when the base
    // is a user type (preserve < replace < collapse) (XSTS SimpleType_w3c/stZ018).
    let ws_level = |w: WhiteSpace| match w {
        WhiteSpace::Preserve => 0u8,
        WhiteSpace::Replace => 1,
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "These ranks are used only for ordering preserve below replace below collapse; raising the highest rank from two to three preserves every comparison.")]
        WhiteSpace::Collapse => 2,
    };
    if let (Some(o), Some(b)) = (own.white_space, base.white_space)
        && ws_level(o) < ws_level(b)
    {
        ctx.error("xs:whiteSpace may not be less restrictive than the base's".to_string());
    }
    // explicitTimezone may only narrow: from `optional` to any, but a base fixed to `required` or
    // `prohibited` cannot be re-opened (XSTS Zone/zone004, zone005, zone408, zone409).
    if let (Some(o), Some(b)) = (own.explicit_timezone, base.explicit_timezone)
        && b != ExplicitTimezone::Optional
        && o != b
    {
        ctx.error("explicitTimezone may not be less restrictive than the base's".to_string());
    }
    // The built-in `dateTimeStamp` fixes `explicitTimezone` to `required`, so a restriction of it may
    // not set the facet to `optional`/`prohibited` (XSD Datatypes §3.4.28; XSTS
    // DataTypes_w3c/d3_4_28si11). Its implicit facet is not modelled on the base `Facets`, so gate on
    // the built-in identity directly.
    if bi == Some(BuiltIn::DateTimeStamp)
        && own
            .explicit_timezone
            .is_some_and(|o| o != ExplicitTimezone::Required)
    {
        ctx.error("explicitTimezone of a dateTimeStamp restriction must be 'required'".to_string());
    }
    let Some(bi) = bi else { return };
    let cmp = |x: &Option<CompactString>, y: &Option<CompactString>| match (x, y) {
        (Some(a), Some(b)) => super::super::check::compare_ordered(bi, a.trim(), b.trim()),
        _ => None,
    };
    if cmp(&own.max_inclusive, &base.max_inclusive) == Some(Ordering::Greater) {
        ctx.error("maxInclusive may not be larger than the base's".to_string());
    }
    if cmp(&own.min_inclusive, &base.min_inclusive) == Some(Ordering::Less) {
        ctx.error("minInclusive may not be smaller than the base's".to_string());
    }
    if cmp(&own.max_exclusive, &base.max_exclusive) == Some(Ordering::Greater) {
        ctx.error("maxExclusive may not be larger than the base's".to_string());
    }
    if cmp(&own.min_exclusive, &base.min_exclusive) == Some(Ordering::Less) {
        ctx.error("minExclusive may not be smaller than the base's".to_string());
    }
    // Cross-facet range containment: a derived bound must fall within the base's opposite-kind
    // bounds, and the derived minimum may not exceed the base maximum (XSTS
    // DataTypes_w3c/int_maxInclusive004c,int_minInclusive006d).
    let ge = |o| matches!(o, Some(Greater | Equal));
    let le = |o| matches!(o, Some(Less | Equal));
    if ge(cmp(&own.max_inclusive, &base.max_exclusive)) {
        ctx.error("maxInclusive must be below the base's maxExclusive".to_string());
    }
    if le(cmp(&own.min_inclusive, &base.min_exclusive)) {
        ctx.error("minInclusive must be above the base's minExclusive".to_string());
    }
    if cmp(&own.max_exclusive, &base.max_inclusive) == Some(Greater) {
        ctx.error("maxExclusive may not exceed the base's maxInclusive".to_string());
    }
    if cmp(&own.min_exclusive, &base.min_inclusive) == Some(Less) {
        ctx.error("minExclusive may not be below the base's minInclusive".to_string());
    }
    if cmp(&own.min_inclusive, &base.max_inclusive) == Some(Greater) {
        ctx.error("minInclusive may not exceed the base's maxInclusive".to_string());
    }
    if cmp(&own.max_inclusive, &base.min_inclusive) == Some(Less) {
        ctx.error("maxInclusive may not be below the base's minInclusive".to_string());
    }
    // A derived maxExclusive at or below the base's minimum leaves an empty value space (XSTS
    // DataTypes_w3c/int_maxExclusive004f).
    if le(cmp(&own.max_exclusive, &base.min_inclusive)) {
        ctx.error("maxExclusive must be above the base's minInclusive".to_string());
    }
    if le(cmp(&own.max_exclusive, &base.min_exclusive)) {
        ctx.error("maxExclusive must be above the base's minExclusive".to_string());
    }
    if ge(cmp(&own.min_inclusive, &base.max_exclusive)) {
        ctx.error("minInclusive must be below the base's maxExclusive".to_string());
    }
    if ge(cmp(&own.min_exclusive, &base.max_exclusive)) {
        ctx.error("minExclusive must be below the base's maxExclusive".to_string());
    }
}

/// Facet ordering/consistency within one restriction: minLength <= maxLength, fractionDigits <=
/// totalDigits, and (for numeric values) min <= max for the Inclusive/Exclusive pairs (XSD
/// Datatypes; XSTS `DataTypes_w3c/*_minLength*`, `decimal_minInclusive*`, `*_fractionDigits*`).
pub(super) fn check_facet_consistency(f: &Facets, base: Option<BuiltIn>, ctx: &Ctx) {
    if let (Some(mn), Some(mx)) = (f.min_length, f.max_length)
        && mn > mx
    {
        ctx.error(format!("minLength ({mn}) must not exceed maxLength ({mx})"));
    }
    if let (Some(fd), Some(td)) = (f.fraction_digits, f.total_digits)
        && fd > td
    {
        ctx.error(format!(
            "fractionDigits ({fd}) must not exceed totalDigits ({td})"
        ));
    }
    let Some(bi) = base else { return };
    let gt = |lo: &Option<CompactString>, hi: &Option<CompactString>| {
        matches!((lo, hi), (Some(a), Some(b))
            if super::super::check::compare_ordered(bi, a.trim(), b.trim())
                == Some(Ordering::Greater))
    };
    if gt(&f.min_inclusive, &f.max_inclusive) {
        ctx.error("minInclusive must not exceed maxInclusive".to_string());
    }
    if gt(&f.min_exclusive, &f.max_exclusive) {
        ctx.error("minExclusive must not exceed maxExclusive".to_string());
    }
    // A min bound at or above the opposite-kind max bound leaves an empty value space (XSTS
    // Additional_w3c/addB021a,addB022).
    let ge = |lo: &Option<CompactString>, hi: &Option<CompactString>| {
        matches!((lo, hi), (Some(a), Some(b))
        if matches!(
            super::super::check::compare_ordered(bi, a.trim(), b.trim()),
            Some(Ordering::Greater | Ordering::Equal)
        ))
    };
    if ge(&f.min_inclusive, &f.max_exclusive) {
        ctx.error("minInclusive must be below maxExclusive".to_string());
    }
    if ge(&f.min_exclusive, &f.max_inclusive) {
        ctx.error("minExclusive must be below maxInclusive".to_string());
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one admitted pass compiles facet variants and records schema diagnostics"
)]
pub(super) fn parse_facets(restriction: SchemaRef<'_>, ctx: &Ctx) -> Facets {
    let mut facets = Facets::default();
    let mut patterns = Vec::new();
    let mut pattern_texts = BTreeSet::new();
    for facet in xsd_children(restriction) {
        if !ctx.charge_expansions(1) {
            // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "Expansion exhaustion is sticky; every remaining facet fails the same entry charge before any facet state or diagnostics can change")]
            break;
        }
        let local = facet.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated element nodes, whose local name is always present")]
            "",
        );
        let value = attr(facet, "value");
        // A non-negative-integer facet value that fails to parse is a schema-validity error. Huge
        // upper-bound values are always satisfied in memory (`None`), whereas huge lower/exact
        // bounds (`length`, `minLength`) saturate to `usize::MAX` so they remain unsatisfiable.
        let nonneg = |positive: bool, saturate_overflow: bool| -> Option<usize> {
            let raw = value.clone().unwrap_or_default();
            if !is_nonneg_integer_lexical(&raw) {
                ctx.error(format!("invalid '{local}' facet value {raw:?}"));
                return None;
            }
            match parse_nonneg_int(&raw) {
                Some(0) if positive => {
                    ctx.error(format!("'{local}' facet must be positive, got {raw:?}"));
                    None
                }
                Some(n) => Some(n),
                None if saturate_overflow => Some(usize::MAX),
                None => None,
            }
        };
        match local {
            "assertion" => {
                if let Some(test) = attr(facet, "test") {
                    facets.assertions.push(Assertion {
                        test: test.as_str().into(),
                        namespaces: namespaces_in_scope_of(facet),
                        default_ns: resolve_xpath_default_ns(facet, ctx),
                    });
                }
            }
            _ if value.is_none() => {}
            "enumeration" => facets
                .enumeration
                .push(super::super::model::EnumerationValue {
                    lexical: value.unwrap_or_default(),
                    namespaces: ctx.enumeration_namespaces(facet),
                }),
            "pattern" => {
                let pattern = value.unwrap_or_default();
                let cfg = crate::xsd::validate::regex::RegexConfig {
                    lenient: ctx.regex_profile()
                        == crate::xsd::schema_options::RegexProfile::Lenient,
                    xsd10: ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10,
                    unknown_block: ctx.options.unknown_block_policy(),
                };
                let cached = ctx.regex_cache.borrow().get(&pattern).cloned();
                let re = if let Some(re) = cached {
                    re
                } else {
                    let used = ctx.regex_instructions.get();
                    let limit = ctx.options.max_regex_instructions();
                    let table_limit = u64::try_from(limit)
                        .unwrap_or(
                            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Every supported Rust usize width is at most 64 bits, so converting this usize instruction limit to u64 never takes the fallback")]
                            u64::MAX,
                        )
                        .saturating_mul(crate::xsd::validate::regex::TABLE_WORK_PER_INSTRUCTION);
                    let mut table_allowance =
                        table_limit.saturating_sub(ctx.regex_table_work.get());
                    let Ok((re, count)) = crate::xsd::validate::regex::Regex::compile_with_budget(
                        &pattern,
                        cfg,
                        limit.saturating_sub(used),
                        &mut table_allowance,
                    ) else {
                        ctx.resource_failure.set(Some((
                            crate::xsd::CompilationResource::RegexInstructions,
                            limit,
                        )));
                        // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "The recorded regex resource failure makes every subsequent entry charge fail, so continuing cannot compile or mutate another facet")]
                        break;
                    };
                    ctx.regex_instructions.set(used + count);
                    ctx.regex_table_work
                        .set(table_limit.saturating_sub(table_allowance));
                    ctx.regex_cache
                        .borrow_mut()
                        .insert(pattern.clone(), re.clone());
                    re
                };
                if !re.is_valid() {
                    if let Some(block) = re.unknown_block().filter(|_| {
                        ctx.options.unknown_block_policy()
                            == crate::xsd::schema_options::UnknownBlockPolicy::Error
                    }) {
                        ctx.error(format!(
                            "invalid 'pattern' facet value {pattern:?}: unrecognized Unicode block \
                             name {block:?}"
                        ));
                    } else {
                        ctx.error(format!("invalid 'pattern' facet value {pattern:?}"));
                    }
                }
                // Identical alternatives accept the same values, so matching one is enough.
                if pattern_texts.insert(pattern) {
                    patterns.push(re);
                }
            }
            "length" => facets.length = nonneg(false, true),
            "minLength" => facets.min_length = nonneg(false, true),
            "maxLength" => facets.max_length = nonneg(false, false),
            "minInclusive" => facets.min_inclusive = value,
            "maxInclusive" => facets.max_inclusive = value,
            "minExclusive" => facets.min_exclusive = value,
            "maxExclusive" => facets.max_exclusive = value,
            // totalDigits must be a positiveInteger (>= 1); fractionDigits a nonNegativeInteger.
            "totalDigits" => facets.total_digits = nonneg(true, false),
            "fractionDigits" => facets.fraction_digits = nonneg(false, false),
            "whiteSpace" => {
                facets.white_space = match value.clone().unwrap_or_default().as_str() {
                    "preserve" => Some(WhiteSpace::Preserve),
                    "replace" => Some(WhiteSpace::Replace),
                    "collapse" => Some(WhiteSpace::Collapse),
                    other => {
                        ctx.error(format!("invalid 'whiteSpace' facet value {other:?}"));
                        None
                    }
                };
            }
            "explicitTimezone" => {
                facets.explicit_timezone = match value.clone().unwrap_or_default().as_str() {
                    "optional" => Some(ExplicitTimezone::Optional),
                    "required" => Some(ExplicitTimezone::Required),
                    "prohibited" => Some(ExplicitTimezone::Prohibited),
                    other => {
                        ctx.error(format!("invalid 'explicitTimezone' facet value {other:?}"));
                        None
                    }
                };
            }
            _ => {}
        }
    }
    if !patterns.is_empty() {
        facets.patterns.push(patterns);
    }
    facets.prepare_bounds();
    facets
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::needless_raw_string_hashes,
        clippy::type_complexity,
        clippy::unwrap_used,
        clippy::useless_format,
        reason = "test code"
    )]

    use super::super::test_support::empty_ctx;
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec;

    #[test]
    fn campaign_whitespace_restrictions_preserve_replace_and_collapse_boundaries() {
        for (base, level, errors) in [
            (BuiltIn::String, "preserve", 0),
            (BuiltIn::NormalizedString, "preserve", 1),
            (BuiltIn::NormalizedString, "replace", 0),
            (BuiltIn::Token, "replace", 1),
            (BuiltIn::Token, "collapse", 0),
        ] {
            let (ctx, handle) = latest_facet_ctx(&format!(r#"<xs:whiteSpace value="{level}"/>"#));
            check_facet_applicability(base, NodeRef::new(ctx.doc(0), handle), &ctx);
            assert_eq!(ctx.errors.borrow().len(), errors, "{base:?}/{level}");
        }
        let (ctx, handle) =
            latest_facet_ctx(r#"<xs:length value="2"/><xs:enumeration value="not-an-integer"/>"#);
        validate_facet_values_against_base(BuiltIn::Int, NodeRef::new(ctx.doc(0), handle), &ctx);
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("not-an-integer"));
    }

    fn latest_facet_ctx(body: &str) -> (Ctx, NodeHandle) {
        let source = schema(&format!("<xs:restriction>{body}</xs:restriction>"));
        let document = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let handle = document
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
        (empty_ctx(vec![document]), handle)
    }

    #[test]
    fn latest_facet_merge_retains_absent_overrides_and_rebuilds_changed_numeric_keys() {
        let mut base = Facets {
            length: Some(4),
            min_length: Some(2),
            min_inclusive: Some("1".into()),
            max_exclusive: Some("10".into()),
            explicit_timezone: Some(ExplicitTimezone::Required),
            ..Facets::default()
        };
        base.prepare_bounds();
        let inherited = merge_facets(base, Facets::default());
        assert_eq!(inherited.length, Some(4));
        assert_eq!(inherited.min_length, Some(2));
        assert_eq!(inherited.min_inclusive.as_deref(), Some("1"));
        assert_eq!(inherited.max_exclusive.as_deref(), Some("10"));
        assert_eq!(
            inherited.explicit_timezone,
            Some(ExplicitTimezone::Required)
        );
        let changed = merge_facets(
            inherited,
            Facets {
                min_inclusive: Some("2".into()),
                ..Facets::default()
            },
        );
        assert!(
            changed.prepared_bounds[0]
                .as_ref()
                .unwrap()
                .latest_equals_literal("2")
        );
    }

    #[test]
    fn latest_facet_applicability_and_uri_exclusions_are_family_specific() {
        for (base, facet, invalid) in [
            (BuiltIn::Float, "length", true),
            (BuiltIn::Double, "minLength", true),
            (BuiltIn::Date, "length", true),
            (BuiltIn::Boolean, "length", true),
            (BuiltIn::String, "length", false),
        ] {
            let (ctx, handle) = latest_facet_ctx(&format!(r#"<xs:{facet} value="1"/>"#));
            check_facet_applicability(base, NodeRef::new(ctx.doc(0), handle), &ctx);
            assert_eq!(
                ctx.errors.borrow().len(),
                usize::from(invalid),
                "{base:?}/{facet}"
            );
        }
        let (mut ctx, handle) = latest_facet_ctx(r#"<xs:enumeration value="bad\uri"/>"#);
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd10);
        check_facet_value_lexical(NodeRef::new(ctx.doc(0), handle), BuiltIn::String, &ctx);
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn latest_schema_qname_facet_diagnostics_keep_empty_xml_and_unbound_prefixes_distinct() {
        for (value, errors) in [("p:a", 1), (":a", 2), ("xyzzy:a", 1), ("xml:a", 0)] {
            let (ctx, handle) = latest_facet_ctx(&format!(
                r#"<xs:annotation/><xs:enumeration value="{value}"/>"#
            ));
            validate_facet_values_against_base(
                BuiltIn::QName,
                NodeRef::new(ctx.doc(0), handle),
                &ctx,
            );
            assert_eq!(
                ctx.errors.borrow().len(),
                errors,
                "{value}: {:?}",
                ctx.errors.borrow()
            );
        }
        for body in [
            r#"<xs:minInclusive value="Absent"/>"#,
            r#"<xs:enumeration xmlns:p="urn:external" value="p:Absent"/>"#,
        ] {
            let (mut ctx, handle) = latest_facet_ctx(body);
            ctx.imports_present = body.contains("urn:external");
            validate_facet_values_against_base(
                BuiltIn::Notation,
                NodeRef::new(ctx.doc(0), handle),
                &ctx,
            );
            assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
        }
    }

    #[test]
    fn latest_parse_facets_admits_zero_length_and_keeps_exact_prepared_bounds() {
        let (ctx, handle) = latest_facet_ctx(
            r#"<xs:length value="0"/><xs:minInclusive value="2"/><xs:maxExclusive value="10"/>"#,
        );
        let parsed = parse_facets(NodeRef::new(ctx.doc(0), handle), &ctx);
        assert_eq!(parsed.length, Some(0));
        assert!(ctx.errors.borrow().is_empty());
        assert!(
            parsed.prepared_bounds[0]
                .as_ref()
                .unwrap()
                .latest_equals_literal("2")
        );
        assert!(
            parsed.prepared_bounds[3]
                .as_ref()
                .unwrap()
                .latest_equals_literal("10")
        );
    }

    #[test]
    fn campaign_pattern_candidates_preserve_order_and_stop_at_the_first_match() {
        use crate::xsd::validate::regex::{MatchScratch, Regex};
        let pattern = Regex::compile(r"[\p{L}]");
        let mut allowance = 1000;
        assert!(matches!(
            pattern.match_charged("a", &mut MatchScratch::default(), &mut allowance),
            PatternMatch::Matched,
        ));
        let exact = 1000 - allowance;
        let patterns = vec![vec![pattern]];
        let mut allowance = exact;
        assert_eq!(
            value_violates_patterns_with(
                &patterns,
                "a",
                "a",
                &mut MatchScratch::default(),
                &mut allowance,
            ),
            Some(false),
        );
        let mut allowance = exact;
        assert_eq!(
            value_violates_patterns_with(
                &patterns,
                "\ta",
                "a",
                &mut MatchScratch::default(),
                &mut allowance,
            ),
            None,
        );
    }

    #[test]
    fn campaign_default_regex_limit_checks_remaining_program_space() {
        use crate::xsd::validate::regex::{Regex, RegexConfig};
        let mut allowance = u64::MAX;
        let (_, count) =
            Regex::compile_with_budget("a", RegexConfig::default(), 64, &mut allowance).unwrap();
        for extra in [0, 1] {
            let (ctx, handle) = latest_facet_ctx(r#"<xs:pattern value="a"/>"#);
            ctx.regex_instructions.set(1_000_000 - count + extra);
            let parsed = parse_facets(NodeRef::new(ctx.doc(0), handle), &ctx);
            assert_eq!(ctx.resource_exhausted(), extra == 1);
            if extra == 0 {
                assert_eq!(parsed.patterns.len(), 1);
            }
        }
    }

    #[test]
    fn latest_pattern_compilation_transfers_exact_table_work_into_context() {
        use crate::xsd::validate::regex::{Regex, RegexConfig, TABLE_WORK_PER_INSTRUCTION};
        let (mut ctx, handle) = latest_facet_ctx(r#"<xs:pattern value="(a|b)*c"/>"#);
        ctx.options = ctx.options.with_max_regex_instructions(64);
        let table_limit = 64 * TABLE_WORK_PER_INSTRUCTION;
        let mut allowance = table_limit;
        let (_, instructions) =
            Regex::compile_with_budget("(a|b)*c", RegexConfig::default(), 64, &mut allowance)
                .unwrap();
        assert!(allowance < table_limit);
        parse_facets(NodeRef::new(ctx.doc(0), handle), &ctx);
        assert_eq!(ctx.regex_instructions.get(), instructions);
        assert_eq!(ctx.regex_table_work.get(), table_limit - allowance);
    }

    // coverage:off -- test resolver refuses all locations; these fixtures have no external links.
    fn no_resolve(_: &str) -> Option<String> {
        None
    }
    // coverage:on

    fn schema(body: &str) -> String {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    }

    fn errors(body: &str) -> String {
        compile(&schema(body), &no_resolve)
            .err()
            .unwrap_or_default()
    }

    /// A named simple type restricting `base` with `facets`.
    fn restricting(name: &str, base: &str, facets: &str) -> String {
        format!(
            r#"<xs:simpleType name="{name}"><xs:restriction base="{base}">{facets}</xs:restriction></xs:simpleType>"#
        )
    }

    /// The diagnostics of a two-step derivation: `A` restricts `base` with `a_facets`, and `S`
    /// restricts `A` with `s_facets`.
    fn derived_errors(base: &str, a_facets: &str, s_facets: &str) -> String {
        errors(&format!(
            "{}{}",
            restricting("A", base, a_facets),
            restricting("S", "A", s_facets)
        ))
    }

    fn re(pattern: &str) -> crate::xsd::validate::regex::Regex {
        crate::xsd::validate::regex::Regex::compile(pattern)
    }

    #[test]
    fn mutation_facet_admission_stops_before_collecting_over_budget_values() {
        let doc = Document::parse(StringEventReader::from_str(
            &schema("<xs:restriction base='xs:string'><xs:length value='1'/><xs:minLength value='2'/></xs:restriction>"),
        )).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        ctx.options = ctx.options.with_max_component_expansions(1);
        let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        let restriction = xsd_children(root).next().unwrap();
        let facets = parse_facets(restriction, &ctx);
        assert_eq!(facets.length, Some(1));
        assert_eq!(facets.min_length, None);
        assert_eq!(ctx.component_expansions.get(), 1);
        assert!(ctx.resource_failure.get().is_some());
    }

    #[test]
    fn mutation_inherited_min_length_exception_requires_the_actual_ordering() {
        let doc = Document::parse(StringEventReader::from_str(
            &schema("<xs:restriction base='xs:NMTOKENS'><xs:length value='2'/><xs:minLength value='3'/></xs:restriction>"),
        )).unwrap();
        let ctx = empty_ctx(vec![doc]);
        let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        check_facet_co_occurrence(xsd_children(root).next().unwrap(), &ctx);
        assert_eq!(
            *ctx.errors.borrow(),
            ["xs:length may not co-occur with xs:minLength/xs:maxLength"],
        );
    }

    #[test]
    fn mutation_fixed_facet_walk_preserves_late_values_and_namespace_boundaries() {
        for (body, facet, budget) in [
            (
                "<xs:simpleType name='A'><xs:restriction base='xs:string'><xs:length fixed='true'/><xs:maxLength value='3' fixed='true'/></xs:restriction></xs:simpleType><xs:simpleType name='S'><xs:restriction base='A'><xs:maxLength value='2'/></xs:restriction></xs:simpleType>",
                "maxLength",
                usize::MAX,
            ),
            (
                "<xs:simpleType name='A'><xs:restriction xmlns:u='urn:unknown' base='u:decimal'><xs:minInclusive value='1.0' fixed='true'/></xs:restriction></xs:simpleType><xs:simpleType name='S'><xs:restriction base='A'><xs:minInclusive value='1'/></xs:restriction></xs:simpleType>",
                "minInclusive",
                usize::MAX,
            ),
            (
                "<xs:simpleType name='B'><xs:list itemType='xs:string'/></xs:simpleType><xs:simpleType name='A'><xs:restriction base='B'><xs:maxLength value='3' fixed='true'/></xs:restriction></xs:simpleType><xs:simpleType name='S'><xs:restriction base='A'><xs:maxLength value='2'/></xs:restriction></xs:simpleType>",
                "maxLength",
                2,
            ),
        ] {
            let doc = Document::parse(StringEventReader::from_str(&schema(body))).unwrap();
            let mut ctx = empty_ctx(vec![doc]);
            ctx.options = ctx.options.with_max_component_expansions(budget);
            let registered: Vec<_> = {
                let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
                xsd_children(root)
                    .filter_map(|node| attr(node, "name").map(|name| (name, (0, node.handle()))))
                    .collect()
            };
            ctx.simple_types.extend(registered);
            let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
            let derived = xsd_children(root)
                .find(|node| attr(*node, "name").as_deref() == Some("S"))
                .unwrap();
            let restriction = xsd_children(derived).next().unwrap();
            check_fixed_facet_override(restriction, Some("A"), &ctx);
            assert_eq!(
                *ctx.errors.borrow(),
                [format!(
                    "facet {facet:?} is fixed in the base type and may not be changed"
                )],
            );
            assert!(!ctx.resource_exhausted());
        }
    }

    /// The implicit value-space bounds of each built-in integer type are its exact XSD constants.
    #[test]
    fn the_builtin_integer_bounds_are_the_exact_xsd_constants() {
        use BuiltIn::{
            Byte, Int, Long, NegativeInteger, NonNegativeInteger, NonPositiveInteger,
            PositiveInteger, Short, String as StringT, UnsignedByte, UnsignedInt, UnsignedLong,
            UnsignedShort,
        };
        let cases: [(BuiltIn, (Option<&str>, Option<&str>)); 13] = [
            (PositiveInteger, (Some("1"), None)),
            (NonNegativeInteger, (Some("0"), None)),
            (NegativeInteger, (None, Some("-1"))),
            (NonPositiveInteger, (None, Some("0"))),
            (UnsignedByte, (Some("0"), Some("255"))),
            (UnsignedShort, (Some("0"), Some("65535"))),
            (UnsignedInt, (Some("0"), Some("4294967295"))),
            (UnsignedLong, (Some("0"), Some("18446744073709551615"))),
            (Byte, (Some("-128"), Some("127"))),
            (Short, (Some("-32768"), Some("32767"))),
            (Int, (Some("-2147483648"), Some("2147483647"))),
            (
                Long,
                (Some("-9223372036854775808"), Some("9223372036854775807")),
            ),
            (StringT, (None, None)),
        ];
        for (bi, expected) in cases {
            assert_eq!(builtin_integer_bounds(bi), expected, "{bi:?}");
        }
    }

    /// The effective range facets — the restriction's own plus the base's implicit integer bounds —
    /// must leave a non-empty value space, and only the decimal family has such bounds to compare.
    #[test]
    fn the_effective_range_facets_must_leave_a_non_empty_value_space() {
        let empty = "the range facets define an empty value space (min bound exceeds max bound)";

        let err = errors(&restricting(
            "S",
            "xs:int",
            r#"<xs:minInclusive value="5"/><xs:maxInclusive value="1"/>"#,
        ));
        assert!(err.contains(empty), "{err}");

        let err = errors(&restricting(
            "S",
            "xs:int",
            r#"<xs:minExclusive value="5"/><xs:maxExclusive value="5"/>"#,
        ));
        assert!(
            err.contains(empty),
            "an exclusive pair must not meet: {err}"
        );

        let err = errors(&restricting(
            "S",
            "xs:positiveInteger",
            r#"<xs:maxExclusive value="1"/>"#,
        ));
        assert!(
            err.contains(empty),
            "the base's implicit minimum participates: {err}"
        );

        assert!(
            compile(
                &schema(&restricting(
                    "S",
                    "xs:int",
                    r#"<xs:minInclusive value="1"/><xs:maxInclusive value="1"/>"#
                )),
                &no_resolve
            )
            .is_ok(),
            "an inclusive pair may meet"
        );

        let err = errors(&restricting(
            "S",
            "xs:string",
            r#"<xs:minInclusive value="b"/><xs:maxInclusive value="a"/>"#,
        ));
        assert!(
            !err.contains(empty),
            "only the decimal family has comparable implicit bounds: {err}"
        );

        // A comparable but non-decimal base is left to the ordinary ordering check, which reports a
        // different rule; this one is about the decimal family's *implicit* bounds.
        let err = errors(&restricting(
            "S",
            "xs:date",
            r#"<xs:minInclusive value="2020-01-02"/><xs:maxInclusive value="2020-01-01"/>"#,
        ));
        assert!(
            err.contains("minInclusive must not exceed maxInclusive"),
            "{err}"
        );
        assert!(
            !err.contains(empty),
            "a date is comparable but is not in the decimal family: {err}"
        );
    }

    /// The counting facets constrain their own value whatever the base is, and the value-space
    /// facets must be lexically valid instances of it.
    #[test]
    fn facet_values_are_checked_against_their_own_type() {
        for (needle, facets) in [
            (
                r#"facet xs:minLength value "a" is not a valid nonNegativeInteger"#,
                r#"<xs:minLength value="a"/>"#,
            ),
            (
                r#"facet xs:fractionDigits value "a" is not a valid nonNegativeInteger"#,
                r#"<xs:fractionDigits value="a"/>"#,
            ),
            (
                r#"facet xs:totalDigits value "0" is not a valid positiveInteger"#,
                r#"<xs:totalDigits value="0"/>"#,
            ),
        ] {
            let err = errors(&restricting("S", "xs:decimal", facets));
            assert!(err.contains(needle), "{needle}: {err}");
        }

        // A value-space facet is checked against the base's lexical space, and every facet after an
        // annotation is still reached.
        let err = errors(&restricting(
            "S",
            "xs:int",
            r#"<xs:annotation/><xs:enumeration value="abc"/>"#,
        ));
        assert!(
            err.contains(r#"facet xs:enumeration value "abc" is not a valid"#),
            "{err}"
        );
    }

    /// A pattern facet is satisfied when some alternative of every level matches either the raw or
    /// the whitespace-collapsed value; a level with no alternatives constrains nothing.
    #[test]
    fn pattern_levels_are_and_combined_and_alternatives_or_combined() {
        let digits = vec![vec![re("[0-9]+")]];
        assert!(value_violates_patterns(&digits, "abc", "abc"));
        assert!(!value_violates_patterns(&digits, "123", "123"));
        assert!(
            !value_violates_patterns(&digits, " 1 ", "1"),
            "matching either the raw or the collapsed form is enough"
        );

        let alternatives = vec![vec![re("a"), re("b")]];
        assert!(
            !value_violates_patterns(&alternatives, "a", "a"),
            "one matching alternative in a level satisfies it"
        );
        assert!(value_violates_patterns(&alternatives, "c", "c"));

        assert!(
            !value_violates_patterns(&[Vec::new()], "anything", "anything"),
            "a level with no alternatives cannot be violated"
        );

        let two_levels = vec![vec![re("[0-9]+")], vec![re("..")]];
        assert!(!value_violates_patterns(&two_levels, "12", "12"));
        assert!(
            value_violates_patterns(&two_levels, "123", "123"),
            "every level must be satisfied"
        );
    }

    /// The facet co-occurrence rules, counted over the restriction's *XSD* children only.
    #[test]
    fn facet_co_occurrence_rules_are_enforced_over_xsd_children() {
        for (needle, facets) in [
            (
                "xs:length may not co-occur with xs:minLength/xs:maxLength",
                r#"<xs:length value="3"/><xs:maxLength value="3"/>"#,
            ),
            (
                "xs:minInclusive and xs:minExclusive are mutually exclusive",
                r#"<xs:minInclusive value="1"/><xs:minExclusive value="0"/>"#,
            ),
            (
                "xs:maxInclusive and xs:maxExclusive are mutually exclusive",
                r#"<xs:maxInclusive value="1"/><xs:maxExclusive value="2"/>"#,
            ),
            (
                "facet xs:maxLength may appear at most once",
                r#"<xs:maxLength value="3"/><xs:maxLength value="4"/>"#,
            ),
        ] {
            let err = errors(&restricting("S", "xs:string", facets));
            assert!(err.contains(needle), "{needle}: {err}");
        }

        let foreign = format!(
            r#"<xs:simpleType name="S" xmlns:foo="urn:foo"><xs:restriction base="xs:string">
                 <xs:maxLength value="3"/><foo:maxLength value="4"/>
               </xs:restriction></xs:simpleType>"#
        );
        let err = errors(&foreign);
        assert!(
            !err.contains("facet xs:maxLength may appear at most once"),
            "a foreign-namespace element is not a facet: {err}"
        );

        // The built-in list types carry an inherited minLength of 1, so a `length` restriction may
        // restate a `minLength` no larger than it — but `maxLength` is not inherited and stays
        // mutually exclusive with `length`.
        let err = errors(&restricting(
            "S",
            "xs:NMTOKENS",
            r#"<xs:length value="3"/><xs:minLength value="1"/>"#,
        ));
        assert!(
            !err.contains("xs:length may not co-occur"),
            "a restated inherited minLength is allowed beside length: {err}"
        );
        let err = errors(&restricting(
            "S",
            "xs:NMTOKENS",
            r#"<xs:length value="3"/><xs:minLength value="1"/><xs:maxLength value="3"/>"#,
        ));
        assert!(
            err.contains("xs:length may not co-occur with xs:minLength/xs:maxLength"),
            "maxLength is not inherited, so it is still exclusive: {err}"
        );
    }

    /// A restriction's facets are merged onto the base's, so a facet the base set and the derivation
    /// does not is still in force for the *next* derivation step.
    #[test]
    fn a_facet_the_derivation_does_not_restate_survives_the_merge() {
        for (needle, base, a_facets, s_facets) in [
            (
                "maxInclusive may not be larger than the base's",
                "xs:int",
                r#"<xs:maxInclusive value="10"/>"#,
                r#"<xs:maxInclusive value="20"/>"#,
            ),
            (
                "minExclusive may not be smaller than the base's",
                "xs:int",
                r#"<xs:minExclusive value="1"/>"#,
                r#"<xs:minExclusive value="0"/>"#,
            ),
            (
                "totalDigits may not exceed the base's",
                "xs:decimal",
                r#"<xs:totalDigits value="5"/>"#,
                r#"<xs:totalDigits value="7"/>"#,
            ),
            (
                "fractionDigits may not exceed the base's",
                "xs:decimal",
                r#"<xs:fractionDigits value="2"/>"#,
                r#"<xs:fractionDigits value="4"/>"#,
            ),
            (
                "xs:whiteSpace may not be less restrictive than the base's",
                "xs:string",
                r#"<xs:whiteSpace value="collapse"/>"#,
                r#"<xs:whiteSpace value="preserve"/>"#,
            ),
        ] {
            // The middle step restates nothing, so only the merge carries the base's facet forward.
            let src = format!(
                "{}{}{}",
                restricting("A", base, a_facets),
                restricting("B", "A", r#"<xs:pattern value=".*"/>"#),
                restricting("S", "B", s_facets)
            );
            let err = errors(&src);
            assert!(err.contains(needle), "{needle}: {err}");
        }
    }

    /// A restriction may narrow a facet or restate it, but never widen it.
    #[test]
    fn a_restriction_may_restate_a_facet_but_not_widen_it() {
        for (needle, base, a_facets, s_facets, equal_facets) in [
            (
                "maxLength may not be larger than the base's",
                "xs:string",
                r#"<xs:maxLength value="5"/>"#,
                r#"<xs:maxLength value="7"/>"#,
                r#"<xs:maxLength value="5"/>"#,
            ),
            (
                "totalDigits may not exceed the base's",
                "xs:decimal",
                r#"<xs:totalDigits value="5"/>"#,
                r#"<xs:totalDigits value="7"/>"#,
                r#"<xs:totalDigits value="5"/>"#,
            ),
            (
                "fractionDigits may not exceed the base's",
                "xs:decimal",
                r#"<xs:fractionDigits value="3"/>"#,
                r#"<xs:fractionDigits value="4"/>"#,
                r#"<xs:fractionDigits value="3"/>"#,
            ),
        ] {
            let err = derived_errors(base, a_facets, s_facets);
            assert!(err.contains(needle), "{needle}: {err}");

            let err = derived_errors(base, a_facets, equal_facets);
            assert!(
                !err.contains(needle),
                "restating the base's value is legal: {err}"
            );
        }

        // A narrower fractionDigits is legal too.
        let err = derived_errors(
            "xs:decimal",
            r#"<xs:fractionDigits value="3"/>"#,
            r#"<xs:fractionDigits value="1"/>"#,
        );
        assert!(!err.contains("fractionDigits may not exceed"), "{err}");
    }

    #[test]
    fn fixed_whitespace_on_decimal_and_overflowing_length_or_digit_facets_follow_xsd_rules() {
        let fixed_ws = derived_errors(
            "xs:decimal",
            r#"<xs:whiteSpace value="collapse" fixed="true"/>"#,
            r#"<xs:whiteSpace value="preserve"/>"#,
        );
        assert!(
            fixed_ws
                .contains(r#"facet "whiteSpace" is fixed in the base type and may not be changed"#),
            "{fixed_ws}"
        );
        // Numerically equal decimal spellings ("1" vs "01") must still fail fixed whiteSpace
        // lexical comparison rather than falling through to ordered decimal comparison.
        let fixed_ws_numeric = derived_errors(
            "xs:decimal",
            r#"<xs:whiteSpace value="1" fixed="true"/>"#,
            r#"<xs:whiteSpace value="01"/>"#,
        );
        assert!(
            fixed_ws_numeric
                .contains(r#"facet "whiteSpace" is fixed in the base type and may not be changed"#),
            "{fixed_ws_numeric}"
        );

        let huge = "9".repeat(50);
        let parse_facets_for = |body: &str| {
            let doc = Document::parse(StringEventReader::from_str(&schema(body))).unwrap();
            let ctx = empty_ctx(vec![doc]);
            let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
            let restriction = xsd_children(root).next().unwrap();
            let parsed = parse_facets(restriction, &ctx);
            (parsed, ctx.errors.borrow().clone())
        };

        let (len_facets, len_errs) = parse_facets_for(&format!(
            r#"<xs:restriction base="xs:string"><xs:length value="{huge}"/></xs:restriction>"#
        ));
        assert!(len_errs.is_empty(), "{len_errs:?}");
        assert_eq!(len_facets.length, Some(usize::MAX));

        let (min_facets, min_errs) = parse_facets_for(&format!(
            r#"<xs:restriction base="xs:string"><xs:minLength value="{huge}"/></xs:restriction>"#
        ));
        assert!(min_errs.is_empty(), "{min_errs:?}");
        assert_eq!(min_facets.min_length, Some(usize::MAX));

        let (max_facets, max_errs) = parse_facets_for(&format!(
            r#"<xs:restriction base="xs:string"><xs:maxLength value="{huge}"/></xs:restriction>"#
        ));
        assert!(max_errs.is_empty(), "{max_errs:?}");
        assert_eq!(max_facets.max_length, None);

        let (digit_facets, digit_errs) = parse_facets_for(&format!(
            r#"<xs:restriction base="xs:decimal"><xs:totalDigits value="{huge}"/><xs:fractionDigits value="{huge}"/></xs:restriction>"#
        ));
        assert!(digit_errs.is_empty(), "{digit_errs:?}");
        assert_eq!(digit_facets.total_digits, None);
        assert_eq!(digit_facets.fraction_digits, None);
    }

    /// Every cross-facet containment rule between a derivation and its base reports its own case.
    #[test]
    fn every_cross_facet_containment_rule_reports_its_own_case() {
        for (needle, base, a_facets, s_facets) in [
            (
                "maxInclusive must be below the base's maxExclusive",
                "xs:int",
                r#"<xs:maxExclusive value="10"/>"#,
                r#"<xs:maxInclusive value="10"/>"#,
            ),
            (
                "minInclusive must be above the base's minExclusive",
                "xs:int",
                r#"<xs:minExclusive value="10"/>"#,
                r#"<xs:minInclusive value="10"/>"#,
            ),
            (
                "maxExclusive may not exceed the base's maxInclusive",
                "xs:int",
                r#"<xs:maxInclusive value="10"/>"#,
                r#"<xs:maxExclusive value="20"/>"#,
            ),
            (
                "minExclusive may not be below the base's minInclusive",
                "xs:int",
                r#"<xs:minInclusive value="10"/>"#,
                r#"<xs:minExclusive value="5"/>"#,
            ),
            (
                "minInclusive may not exceed the base's maxInclusive",
                "xs:int",
                r#"<xs:maxInclusive value="10"/>"#,
                r#"<xs:minInclusive value="20"/>"#,
            ),
            (
                "maxInclusive may not be below the base's minInclusive",
                "xs:int",
                r#"<xs:minInclusive value="10"/>"#,
                r#"<xs:maxInclusive value="5"/>"#,
            ),
            (
                "maxExclusive must be above the base's minInclusive",
                "xs:int",
                r#"<xs:minInclusive value="10"/>"#,
                r#"<xs:maxExclusive value="10"/>"#,
            ),
            (
                "maxExclusive must be above the base's minExclusive",
                "xs:int",
                r#"<xs:minExclusive value="10"/>"#,
                r#"<xs:maxExclusive value="10"/>"#,
            ),
            (
                "minInclusive must be below the base's maxExclusive",
                "xs:int",
                r#"<xs:maxExclusive value="10"/>"#,
                r#"<xs:minInclusive value="20"/>"#,
            ),
            (
                "minExclusive must be below the base's maxExclusive",
                "xs:int",
                r#"<xs:maxExclusive value="10"/>"#,
                r#"<xs:minExclusive value="20"/>"#,
            ),
        ] {
            let err = derived_errors(base, a_facets, s_facets);
            assert!(err.contains(needle), "{needle}: {err}");
        }
    }

    /// The within-one-step ordering rules for the range facets.
    #[test]
    fn the_range_facets_of_one_restriction_must_order_correctly() {
        for (needle, facets) in [
            (
                "minInclusive must not exceed maxInclusive",
                r#"<xs:minInclusive value="10"/><xs:maxInclusive value="5"/>"#,
            ),
            (
                "minExclusive must not exceed maxExclusive",
                r#"<xs:minExclusive value="10"/><xs:maxExclusive value="5"/>"#,
            ),
            (
                "minInclusive must be below maxExclusive",
                r#"<xs:minInclusive value="10"/><xs:maxExclusive value="10"/>"#,
            ),
            (
                "minExclusive must be below maxInclusive",
                r#"<xs:minExclusive value="10"/><xs:maxInclusive value="10"/>"#,
            ),
            (
                "minLength (5) must not exceed maxLength (3)",
                r#"<xs:minLength value="5"/><xs:maxLength value="3"/>"#,
            ),
        ] {
            let base = if facets.contains("Length") {
                "xs:string"
            } else {
                "xs:int"
            };
            let err = errors(&restricting("S", base, facets));
            assert!(err.contains(needle), "{needle}: {err}");
        }

        let err = errors(&restricting(
            "S",
            "xs:decimal",
            r#"<xs:fractionDigits value="4"/><xs:totalDigits value="2"/>"#,
        ));
        assert!(
            err.contains("fractionDigits (4) must not exceed totalDigits (2)"),
            "{err}"
        );
    }

    /// `explicitTimezone` may only narrow, and a `dateTimeStamp` restriction must keep it required.
    #[test]
    fn explicit_timezone_may_only_narrow() {
        let err = derived_errors(
            "xs:dateTime",
            r#"<xs:explicitTimezone value="required"/>"#,
            r#"<xs:explicitTimezone value="optional"/>"#,
        );
        assert!(
            err.contains("explicitTimezone may not be less restrictive than the base's"),
            "{err}"
        );

        let err = errors(&restricting(
            "S",
            "xs:dateTimeStamp",
            r#"<xs:explicitTimezone value="optional"/>"#,
        ));
        assert!(
            err.contains("explicitTimezone of a dateTimeStamp restriction must be 'required'"),
            "{err}"
        );
    }

    /// A facet inapplicable to the base primitive is reported — but only when the base *directly*
    /// names a built-in, and `whiteSpace` may not loosen a built-in's fixed value.
    #[test]
    fn facet_applicability_against_a_builtin_base_is_enforced() {
        let err = errors(&restricting(
            "S",
            "xs:integer",
            r#"<xs:fractionDigits value="2"/>"#,
        ));
        assert!(
            err.contains("xs:fractionDigits must be 0 for an integer type"),
            "{err}"
        );

        let err = errors(&restricting(
            "S",
            "xs:token",
            r#"<xs:whiteSpace value="replace"/>"#,
        ));
        assert!(
            err.contains("xs:whiteSpace may not be less restrictive than the base's"),
            "{err}"
        );

        assert!(
            compile(
                &schema(&restricting(
                    "S",
                    "xs:token",
                    r#"<xs:whiteSpace value="collapse"/>"#
                )),
                &no_resolve
            )
            .is_ok(),
            "restating the built-in's own whiteSpace is legal"
        );

        let err = errors(&restricting(
            "S",
            "xs:string",
            r#"<xs:totalDigits value="3"/>"#,
        ));
        assert!(
            err.contains("facet xs:totalDigits does not apply to the base type"),
            "{err}"
        );
    }

    /// A facet value must be a valid instance of the base's value space — except for the gregorian
    /// types, whose historical lexical forms are accepted, and for bases with no known value space.
    #[test]
    fn facet_values_are_validated_against_a_recognized_base_only() {
        let err = errors(&restricting(
            "S",
            "xs:int",
            r#"<xs:annotation/><xs:minInclusive value="abc"/>"#,
        ));
        assert!(
            err.contains(
                r#"'minInclusive' facet value "abc" is not a valid value of the base type"#
            ),
            "{err}"
        );

        let err = errors(&restricting(
            "S",
            "xs:gMonth",
            r#"<xs:enumeration value="--05--"/>"#,
        ));
        assert!(
            !err.contains("is not a valid value of the base type"),
            "the historical gregorian forms are accepted: {err}"
        );

        let err = errors(&restricting(
            "S",
            "NoSuchBase",
            r#"<xs:enumeration value="whatever"/>"#,
        ));
        assert!(
            !err.contains("is not a valid value of the base type"),
            "an unresolvable base has no value space to check: {err}"
        );
    }

    /// A facet the base fixed may not be given another value, wherever in the chain it was fixed —
    /// and every facet of each base step is looked at, not just the first.
    #[test]
    fn a_fixed_base_facet_may_not_be_changed() {
        let fixed = "facet \"maxLength\" is fixed in the base type and may not be changed";

        let err = errors(&format!(
            "{}{}",
            restricting(
                "A",
                "xs:string",
                r#"<xs:minLength value="1"/><xs:maxLength value="3" fixed="true"/>"#
            ),
            restricting("S", "A", r#"<xs:maxLength value="2"/>"#)
        ));
        assert!(
            err.contains(fixed),
            "a later facet of the base step counts: {err}"
        );

        // Fixed two steps up the chain.
        let err = errors(&format!(
            "{}{}{}",
            restricting(
                "A",
                "xs:string",
                r#"<xs:maxLength value="3" fixed="true"/>"#
            ),
            restricting("B", "A", r#"<xs:pattern value=".*"/>"#),
            restricting("S", "B", r#"<xs:maxLength value="2"/>"#)
        ));
        assert!(err.contains(fixed), "the whole base chain is walked: {err}");

        // A base step whose own base is an inline type ends the walk, keeping what it fixed.
        let err = errors(&format!(
            r#"<xs:simpleType name="A"><xs:restriction>
                 <xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
                 <xs:maxLength value="3" fixed="true"/>
               </xs:restriction></xs:simpleType>{}"#,
            restricting("S", "A", r#"<xs:maxLength value="2"/>"#)
        ));
        assert!(err.contains(fixed), "{err}");

        // Restating the fixed value is fine.
        let err = errors(&format!(
            "{}{}",
            restricting(
                "A",
                "xs:string",
                r#"<xs:maxLength value="3" fixed="true"/>"#
            ),
            restricting("S", "A", r#"<xs:maxLength value="3"/>"#)
        ));
        assert!(!err.contains(fixed), "{err}");
    }

    /// The fixed-facet walk follows a bounded number of base steps.
    #[test]
    fn the_fixed_facet_walk_follows_a_bounded_chain() {
        fn derived_restriction(ctx: &Ctx) -> SchemaRef<'_> {
            let doc = ctx.doc(0);
            let s = doc
                .node(doc.document_element_handle().unwrap())
                .expect("retained source position")
                .child_elements()
                .find(|&c| attr(c.as_node(), "name").as_deref() == Some("S"))
                .unwrap();
            xsd_children(s.as_node())
                .find(|&c| is_xsd(c, "restriction"))
                .unwrap()
        }

        let chain = |links: usize| {
            let mut body = String::new();
            for i in 0..links {
                let facets = if i + 1 == links {
                    r#"<xs:maxLength value="3" fixed="true"/>"#.to_string()
                } else {
                    String::new()
                };
                let base = if i + 1 == links {
                    "xs:string".to_string()
                } else {
                    format!("T{:03}", i + 1)
                };
                body.push_str(&restricting(&format!("T{i:03}"), &base, &facets));
            }
            let doc = Document::parse(StringEventReader::from_str(&schema(&format!(
                r#"{body}<xs:simpleType name="S"><xs:restriction base="T000"><xs:maxLength value="2"/></xs:restriction></xs:simpleType>"#
            ))))
            .unwrap();
            let mut ctx = empty_ctx(vec![doc]);
            let registered: Vec<(CompactString, Loc)> = {
                let doc = ctx.doc(0);
                let root = doc.document_element_handle().unwrap();
                doc.node(root)
                    .expect("retained source position")
                    .child_elements()
                    .filter(|&c| is_xsd(c.as_node(), "simpleType"))
                    .filter_map(|c| {
                        attr(c.as_node(), "name").map(|n| (n, (0, c.as_node().handle())))
                    })
                    .collect()
            };
            ctx.simple_types.extend(registered);
            ctx
        };
        let ctx = chain(MAX_COMPILE_DEPTH - 1);
        check_fixed_facet_override(derived_restriction(&ctx), Some("T000"), &ctx);
        assert_eq!(
            ctx.errors.borrow().len(),
            1,
            "a fixed facet on the last admitted step is still found"
        );

        let ctx = chain(MAX_COMPILE_DEPTH + 1);
        check_fixed_facet_override(derived_restriction(&ctx), Some("T000"), &ctx);
        assert!(
            ctx.errors.borrow().is_empty(),
            "an over-budget walk reports a resource failure instead of a partial result"
        );
        assert!(ctx.depth_exhausted.get());

        let ctx = chain(MAX_COMPILE_DEPTH);
        check_fixed_facet_override(derived_restriction(&ctx), Some("T000"), &ctx);
        assert!(ctx.depth_exhausted.get());
        assert!(ctx.errors.borrow().is_empty());
    }

    /// A malformed counting-facet value is reported and contributes no facet at all — a bad value is
    /// not silently read as zero.
    #[test]
    fn a_malformed_counting_facet_contributes_no_value() {
        let err = errors(&restricting("S", "xs:string", r#"<xs:length value="a"/>"#));
        assert!(err.contains(r#"invalid 'length' facet value "a""#), "{err}");

        let err = errors(&format!(
            "{}{}",
            restricting("A", "xs:string", r#"<xs:length value="3"/>"#),
            restricting("S", "A", r#"<xs:length value="bad"/>"#)
        ));
        assert!(
            !err.contains("length must equal the base's length"),
            "a rejected value is not read as zero: {err}"
        );

        let err = errors(&restricting(
            "S",
            "xs:decimal",
            r#"<xs:totalDigits value="0"/><xs:fractionDigits value="1"/>"#,
        ));
        assert!(
            err.contains(r#"'totalDigits' facet must be positive, got "0""#),
            "{err}"
        );
        assert!(
            !err.contains("must not exceed totalDigits"),
            "a rejected totalDigits is not read as zero: {err}"
        );

        // A facet with no `value` at all contributes nothing and is not reported as malformed.
        let err = errors(&restricting("S", "xs:string", r#"<xs:length/>"#));
        assert!(
            !err.contains("invalid 'length' facet value"),
            "a missing value is reported as missing, not as malformed: {err}"
        );
        assert!(err.contains("xs:length facet requires a 'value'"), "{err}");

        let err = errors(&restricting("S", "xs:int", r#"<xs:enumeration/>"#));
        assert!(
            err.contains("xs:enumeration facet requires a 'value'"),
            "{err}"
        );
        assert!(
            !err.contains("is not a valid value of the base type"),
            "{err}"
        );
    }

    /// The enumerated facet values have their own value spaces.
    #[test]
    fn the_enumerated_facet_values_are_checked() {
        let err = errors(&restricting(
            "S",
            "xs:string",
            r#"<xs:whiteSpace value="bogus"/>"#,
        ));
        assert!(
            err.contains(r#"invalid 'whiteSpace' facet value "bogus""#),
            "{err}"
        );

        let err = errors(&restricting(
            "S",
            "xs:dateTime",
            r#"<xs:explicitTimezone value="bogus"/>"#,
        ));
        assert!(
            err.contains(r#"invalid 'explicitTimezone' facet value "bogus""#),
            "{err}"
        );

        let err = errors(&restricting(
            "S",
            "xs:string",
            r#"<xs:pattern value="[a-"/>"#,
        ));
        assert!(
            err.contains(r#"invalid 'pattern' facet value "[a-""#),
            "{err}"
        );
    }
}
