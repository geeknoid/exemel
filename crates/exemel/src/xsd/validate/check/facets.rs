//! Simple-type value validation: facet checks, atomic-value canonicalization/comparison, and enumeration matching.

use super::super::built_in::BuiltIn;
use super::super::expanded_key::ExpandedKey;
use super::super::model::{
    ExplicitTimezone, Facets, SimpleRef, SimpleType, SimpleVariety, WhiteSpace,
};
use super::super::regex::PatternMatch;
use super::super::schema::reference_parts;
use super::MatchScratch;
use super::namespace_context_guard::NamespaceContextGuard;
use super::ordered_value::OrderedValue;
use super::union_memo::UnionMemo;
use super::{
    Checker, EnumerationKeys, ListEnumerationKeys, ResolvedType, VALIDATION_WORK_LIMIT, local_of,
};
use crate::XML_NS_URI;
use crate::dom::Navigator;
use crate::dom::NodeRef;
#[cfg(test)]
use crate::xpath::{Context, XPath};
use crate::xpath::{SharedNamespaces, Value};
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;
#[cfg(test)]
use core::cell::Cell;
use core::cmp::Ordering;
use core::ptr;
use ibig::IBig;

#[cfg(test)]
std::thread_local! {
    static UNION_MEMBER_CHECKS: Cell<usize> = const { Cell::new(0) };
    pub(super) static SIMPLE_VALIDATIONS: Cell<usize> = const { Cell::new(0) };
    static DECIMAL_PARSES: Cell<usize> = const { Cell::new(0) };
    static DIGIT_SCAN_BYTES: Cell<usize> = const { Cell::new(0) };
    static VALUE_LENGTH_INPUT_BYTES: Cell<usize> = const { Cell::new(0) };
    static SHARED_ASSERTION_BINDINGS: Cell<usize> = const { Cell::new(0) };
    static ATOMIC_ASSERTION_COPY_BYTES: Cell<usize> = const { Cell::new(0) };
    static LIST_DIAGNOSTIC_CAPACITY: Cell<usize> = const { Cell::new(0) };
}

/// Whether the leading year field of a date/time lexical form is zero (`0000`, `-0000`), which XSD
/// 1.0 forbids but XSD 1.1 permits. The year is the run of characters before the first field
/// separator (`-`, `T`, `Z`, `+`, `:`), after an optional leading `-` sign.
fn has_year_zero(value: &str) -> bool {
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let year = unsigned
        .split(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The split pattern is an unordered character membership set.")]
            [
                '-',
                // #[gamma::skip(literal.char_to_distinct, literal.char_to_nul, tag = "equivalent", reason = "Lexical validation precedes this year check; every admitted T follows the first date dash, so T never terminates the year.")]
                'T', 'Z', '+',
                // #[gamma::skip(literal.char_to_distinct, literal.char_to_nul, tag = "equivalent", reason = "Lexical validation precedes this year check; a colon follows a date dash or timezone sign, so it never terminates the year.")]
                ':',
            ],
        )
        .next()
        .unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "str::split always yields a first component, including on an empty input; this fallback is unreachable.")]
            "",
        );
    // A well-formed year is at least four digits; treat it as year zero only when all digits are 0.
    year.len() >= 4 && year.bytes().all(|b| b == b'0')
}

#[cfg(test)]
pub(super) fn validate_atomic<N: Navigator + ?Sized>(
    base: BuiltIn,
    facets: &Facets,
    value: &str,
    context: Option<NodeRef<'_, N>>,
    doc: &N,
    xsd11: bool,
) -> Result<(), String> {
    validate_atomic_lexical(base, value, context, doc, xsd11, None)?;
    check_enumeration_atomic(base, facets, value, context, doc, None)?;
    validate_atomic_after_enumeration(base, facets, value, check_patterns)?;
    check_simple_assertions(facets, context, doc, &Value::Str(value.to_string()))
}

fn validate_atomic_lexical<N: Navigator + ?Sized>(
    base: BuiltIn,
    value: &str,
    context: Option<NodeRef<'_, N>>,
    doc: &N,
    xsd11: bool,
    namespaces: Option<&SharedNamespaces>,
) -> Result<(), String> {
    base.validate_lexical(value)?;
    // A few built-in lexical spaces were widened in XSD 1.1; under 1.0 the extra forms are invalid.
    // `validate_lexical` accepts the 1.1 spaces uniformly, so reject the 1.1-only forms here when
    // compiling as 1.0 (XSTS DataTypes_w3c/float018,double018 — `+INF` valid only in 1.1).
    if !xsd11 && matches!(base, BuiltIn::Float | BuiltIn::Double) && value.trim() == "+INF" {
        return Err(format!(
            "{value:?} is not a valid {} in XSD 1.0",
            base.xsd_name()
        ));
    }
    // XSD 1.0's anyURI lexical space follows RFC 2396; XSD 1.1 relaxed it to accept essentially any
    // string. `validate_lexical` accepts uniformly, so reject the unambiguous RFC violations (an
    // unescaped backslash, a malformed %-escape) under 1.0 only (XSTS DataTypes_w3c/anyURI_b004,b006).
    if !xsd11 && base == BuiltIn::AnyUri && !super::super::built_in::is_any_uri(value.trim()) {
        return Err(format!("{value:?} is not a valid anyURI in XSD 1.0"));
    }
    // XSD 1.1 admits the year 0000 (1 BCE) into the date/time lexical space; XSD 1.0 forbids it
    // (the year before 0001 is written -0001). `validate_lexical` accepts year 0000 uniformly, so
    // reject it under 1.0 (XSTS DataTypes_w3c/dateTime011 — `0000-01-01T…` valid only in 1.1).
    if !xsd11
        && matches!(
            base,
            BuiltIn::Date | BuiltIn::DateTime | BuiltIn::GYear | BuiltIn::GYearMonth
        )
        && has_year_zero(value.trim())
    {
        return Err(format!(
            "year 0000 is not a valid {} in XSD 1.0",
            base.xsd_name()
        ));
    }
    if matches!(base, BuiltIn::QName | BuiltIn::Notation) {
        check_qname_prefix(value, context, doc, namespaces)?;
    }
    Ok(())
}

/// Whether no facet checked after enumeration is present.
// #[gamma::skip(fn_value.bool_false, tag = "equivalent", reason = "False only disables empty-facet shortcuts; the complete checks of absent bounds, lengths, digits, patterns and timezone return the identical success without charging work")]
fn lacks_post_enumeration_facets(facets: &Facets) -> bool {
    facets.length.is_none()
        && facets.min_length.is_none()
        && facets.max_length.is_none()
        && facets.patterns.is_empty()
        && facets.min_inclusive.is_none()
        && facets.max_inclusive.is_none()
        && facets.min_exclusive.is_none()
        && facets.max_exclusive.is_none()
        && facets.total_digits.is_none()
        && facets.fraction_digits.is_none()
        && facets.explicit_timezone.is_none()
}

#[cfg(test)]
fn validate_atomic_after_enumeration(
    base: BuiltIn,
    facets: &Facets,
    value: &str,
    check_patterns: impl FnOnce(&Facets, &str) -> Result<(), String>,
) -> Result<(), String> {
    validate_atomic_after_enumeration_with_range(base, facets, value, check_patterns, check_range)
}

fn validate_atomic_after_enumeration_with_range(
    base: BuiltIn,
    facets: &Facets,
    value: &str,
    check_patterns: impl FnOnce(&Facets, &str) -> Result<(), String>,
    check_range: impl FnOnce(BuiltIn, &str, &Facets) -> Result<(), String>,
) -> Result<(), String> {
    if lacks_post_enumeration_facets(facets) {
        return Ok(());
    }
    // Length facets (length/min/maxLength) do not constrain QName or NOTATION: their "length" has
    // no well-defined unit in XSD 1.0, and the conformance suites (NIST) plus major validators
    // (Xerces/.NET) treat such facets as always satisfied.
    if base != BuiltIn::QName && base != BuiltIn::Notation {
        check_length(facets, value_length(base, value))?;
    }
    check_patterns(facets, value)?;
    check_range(base, value, facets)?;
    check_digits(facets, value)?;
    check_explicit_timezone(base, value, facets)?;
    Ok(())
}

/// Whether a built-in is a date/time datatype that may carry a timezone (so `explicitTimezone`
/// applies to it).
fn is_temporal(base: BuiltIn) -> bool {
    matches!(
        base,
        BuiltIn::Date
            | BuiltIn::Time
            | BuiltIn::DateTime
            | BuiltIn::DateTimeStamp
            | BuiltIn::GYear
            | BuiltIn::GYearMonth
            | BuiltIn::GMonth
            | BuiltIn::GMonthDay
            | BuiltIn::GDay
    )
}

/// Whether a date/time lexical value carries an explicit timezone (a trailing `Z` or `±HH:MM`).
pub(super) fn value_has_timezone(v: &str) -> bool {
    let v = v.trim();
    if v.ends_with('Z') {
        return true;
    }
    if v.len() >= 6 {
        let b = v.as_bytes();
        let t = &b[v.len() - 6..];
        if (t[0] == b'+' || t[0] == b'-')
            && t[1].is_ascii_digit()
            && t[2].is_ascii_digit()
            && t[3] == b':'
            && t[4].is_ascii_digit()
            && t[5].is_ascii_digit()
        {
            return true;
        }
    }
    false
}

/// Enforce the XSD 1.1 `explicitTimezone` facet on a date/time value (XSTS Zone/zone001, zone002).
#[inline]
pub(super) fn check_explicit_timezone(
    base: BuiltIn,
    value: &str,
    f: &Facets,
) -> Result<(), String> {
    let Some(etz) = f.explicit_timezone else {
        return Ok(());
    };
    if !is_temporal(base) {
        return Ok(());
    }
    match (etz, value_has_timezone(value)) {
        (ExplicitTimezone::Required, false) => {
            Err("value requires an explicit timezone".to_string())
        }
        (ExplicitTimezone::Prohibited, true) => {
            Err("value must not carry an explicit timezone".to_string())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
pub(super) fn check_simple_assertions<N: Navigator + ?Sized>(
    facets: &Facets,
    context: Option<NodeRef<'_, N>>,
    _doc: &N,
    value_binding: &Value,
) -> Result<(), String> {
    let Some(node) = context else {
        return Ok(());
    };
    // XSD 1.1 binds `$value` to the typed value being validated inside a simpleType assertion
    // (§3.13.4.2). Atomic/union values bind as a single string; a *list* value binds as the sequence
    // of its items so `count($value)`/`distinct-values($value)` see every member (XSTS Assert*/*,
    // assertion/*, saxonData/Assert/assert-simple005, assert-simple006).
    for assertion in &facets.assertions {
        let mut ctx = Context::new()
            .with_shared_namespaces(&assertion.namespaces)
            .with_variable("value", value_binding.clone());
        if let Some(ns) = &assertion.default_ns {
            ctx = ctx.with_default_element_namespace(ns);
        }
        let xp = XPath::compile(&assertion.test)
            .map_err(|_e| "invalid xs:assertion XPath".to_string())?;
        // A simpleType assertion is evaluated with `$value` bound but no context item / position /
        // size; an expression that reads the focus raises a dynamic error, so the assertion is not
        // satisfied (XSD 1.1 §3.13; XSTS Assert/assert-simple008/009/010).
        if xp.references_focus() {
            return Err("xs:assertion references the (absent) context item".to_string());
        }
        let result = xp
            .evaluate_with(node, &ctx)
            .map_err(|e| format!("xs:assertion XPath failed: {e}"))?;
        if !result.to_boolean() {
            return Err("xs:assertion test evaluated to false".to_string());
        }
    }
    Ok(())
}

/// The whiteSpace facet value in effect for `st`: its own facet, else its built-in's default, else
/// collapse.
pub(in crate::xsd::validate) fn effective_white_space(st: &SimpleType) -> WhiteSpace {
    if let Some(ws) = st.facets.white_space {
        return ws;
    }
    match &st.variety {
        SimpleVariety::Atomic(base) => builtin_white_space(*base),
        _ => WhiteSpace::Collapse,
    }
}

/// The `whiteSpace` a built-in atomic type applies when no facet overrides it: string preserves,
/// normalizedString replaces, and every other built-in collapses.
pub(in crate::xsd::validate) fn builtin_white_space(base: BuiltIn) -> WhiteSpace {
    match base {
        BuiltIn::String => WhiteSpace::Preserve,
        BuiltIn::NormalizedString => WhiteSpace::Replace,
        _ => WhiteSpace::Collapse,
    }
}

pub(in crate::xsd::validate) fn apply_white_space(ws: WhiteSpace, raw: &str) -> Cow<'_, str> {
    match ws {
        WhiteSpace::Preserve => Cow::Borrowed(raw),
        WhiteSpace::Replace => {
            // Borrow unchanged when there is no non-space whitespace to replace.
            if raw.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r')) {
                Cow::Owned(raw.replace(
                    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The replace pattern is an unordered character membership set.")]
                    ['\t', '\n', '\r'],
                    " ",
                ))
            } else {
                Cow::Borrowed(raw)
            }
        }
        WhiteSpace::Collapse => {
            if is_already_collapsed(raw) {
                Cow::Borrowed(raw)
            } else {
                let mut collapsed = String::with_capacity(raw.len());
                for token in split_xml_whitespace(raw) {
                    if !collapsed.is_empty() {
                        collapsed.push(' ');
                    }
                    collapsed.push_str(token);
                }
                Cow::Owned(collapsed)
            }
        }
    }
}

/// Whether `s` is already in `collapse` canonical form (no leading/trailing whitespace, every
/// internal whitespace run a single `#x20`), so [`apply_white_space`] can borrow it unchanged.
#[rustfmt::skip]
fn is_already_collapsed(s: &str) -> bool {
    let bytes = s.as_bytes();
    // Branch-free pre-scan: a value with no byte at or below `#x20` holds no whitespace at all.
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Disabling the no-whitespace fast path runs the exact canonical-form scan below and changes no result")]
    bytes.iter().fold(
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A nonzero initial mask disables only the no-whitespace fast path; the complete scan below computes the same result")]
        0_u8,
        // #[gamma::skip(literal.byte_to_distinct, tag = "equivalent", reason = "The larger x threshold conservatively sends extra non-whitespace input through the identical complete scan")]
        |any, &b| any | u8::from(b <= b' ')
    ) == 0
    {
        return true;
    }
    if bytes.first() == Some(&b' ') {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    let mut prev_ws =
    // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "A leading space returns above; tab, CR and LF return below; every other first byte overwrites prev_ws before its first read.")]
    false;
    for &b in bytes {
        match b {
            b' ' => {
                if prev_ws {
                    return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                    false;
                }
                prev_ws = true;
            }
            b'\t' | b'\n' | b'\r' => {
                return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                false;
            }
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            _ => prev_ws = false,
        }
    }
    !prev_ws
}

const fn is_xml_ws_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// The non-empty runs of `s` between XML whitespace. XML whitespace is ASCII, so splitting on
/// bytes always lands on character boundaries.
pub(super) fn split_xml_whitespace(s: &str) -> XmlTokens<'_> {
    XmlTokens { rest: s }
}

#[derive(Clone)]
pub(super) struct XmlTokens<'a> {
    rest: &'a str,
}

impl<'a> Iterator for XmlTokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let bytes = self.rest.as_bytes();
        let Some(start) = bytes.iter().position(|&b| {
            // #[gamma::skip(unary.remove_not, tag = "timeout", reason = "Selecting whitespace as a token start prevents this iterator from advancing.")]
            !(
                // #[gamma::skip(call.replace_with_default, call_result.default, tag = "timeout", reason = "Losing the whitespace predicate prevents this token iterator from advancing.")]
                is_xml_ws_byte(b)
            )
        }) else {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "rest contains only XML whitespace; retaining it makes every later next return None through this same branch without exposing another token.")]
            self.rest = "";
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
            None;
        };
        let end = bytes[start..]
            .iter()
            .position(|&b| is_xml_ws_byte(b))
            .map_or(bytes.len(), |len| {
                // #[gamma::skip(arith.add_to_mul, tag="timeout", reason="Multiplication can produce a zero end offset and leave the token iterator unchanged.")]
                start + len
            });
        let token = &self.rest[start..end];
        // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="The token iterator must consume the returned token.")]
        self.rest = &self.rest[end..];
        Some(token)
    }
}

fn check_enumeration_atomic<N: Navigator + ?Sized>(
    base: BuiltIn,
    f: &Facets,
    value: &str,
    context: Option<NodeRef<'_, N>>,
    doc: &N,
    namespaces: Option<&SharedNamespaces>,
) -> Result<(), String> {
    if f.enumeration.is_empty() {
        return Ok(());
    }
    let ws = f.white_space.unwrap_or_else(|| builtin_white_space(base));
    let value = canonical_atomic_in_namespaces(base, value, context, doc, namespaces);
    if f.enumeration.iter().any(|e| {
        let normalized = apply_white_space(ws, e);
        canonical_atomic_in_namespaces(base, &normalized, None, doc, Some(&e.namespaces)) == value
    }) {
        Ok(())
    } else {
        Err(format!("{value:?} is not one of the enumerated values"))
    }
}

pub(in crate::xsd::validate) fn value_length(base: BuiltIn, value: &str) -> usize {
    #[cfg(test)]
    VALUE_LENGTH_INPUT_BYTES.with(|bytes| bytes.set(bytes.get() + value.len()));
    match base {
        BuiltIn::HexBinary => value.len() / 2,
        BuiltIn::Base64Binary => {
            super::super::built_in::base64_octet_len(value).unwrap_or(value.len())
        }
        // xs:NMTOKENS is a list; its length facets count list items (tokens), not characters.
        BuiltIn::NmTokens => value.split_whitespace().count(),
        _ => value.chars().count(),
    }
}

pub(in crate::xsd::validate) fn check_length(f: &Facets, len: usize) -> Result<(), String> {
    if let Some(n) = f.length
        && len != n
    {
        return Err(format!("length {len} != required {n}"));
    }
    if let Some(n) = f.min_length
        && len < n
    {
        return Err(format!("length {len} < minLength {n}"));
    }
    if let Some(n) = f.max_length
        && len > n
    {
        return Err(format!("length {len} > maxLength {n}"));
    }
    Ok(())
}

#[cfg(test)]
fn check_patterns(f: &Facets, value: &str) -> Result<(), String> {
    let mut unlimited = u64::MAX;
    check_patterns_with(f, value, &mut MatchScratch::default(), &mut unlimited).map_err(|failure| {
        match failure {
            PatternFailure::Mismatch(message) => message,
            PatternFailure::Exhausted => PATTERN_STEP_LIMIT.into(),
        }
    })
}

/// The resource-limit context for a pattern match that exhausts its own per-value step cap.
pub(in crate::xsd::validate) const PATTERN_STEP_LIMIT: &str =
    "XSD pattern matching step limit exceeded";

/// Why a value failed its `pattern` facets.
#[derive(Debug)]
pub(in crate::xsd::validate) enum PatternFailure {
    Mismatch(String),
    /// The step budget ran out before the value was decided. This is a resource failure, not a
    /// verdict about the value.
    Exhausted,
}

/// Check `value` against the `pattern` facets of `f`, deducting the matching steps from `work`.
pub(in crate::xsd::validate) fn check_patterns_with(
    f: &Facets,
    value: &str,
    scratch: &mut MatchScratch,
    work: &mut u64,
) -> Result<(), PatternFailure> {
    // Multiple `pattern` facets on one restriction step are OR'd; pattern sets inherited through
    // multiple restriction steps are AND'd.
    for group in &f.patterns {
        let mut matched = false;
        for pattern in group {
            match pattern.match_charged(value, scratch, work) {
                PatternMatch::Matched => {
                    matched = true;
                    break;
                }
                PatternMatch::Unmatched => {}
                PatternMatch::Exhausted => return Err(PatternFailure::Exhausted),
            }
        }
        if !matched {
            return Err(PatternFailure::Mismatch(format!(
                "{value:?} does not match the required pattern"
            )));
        }
    }
    Ok(())
}

pub(in crate::xsd::validate) enum RangeFailure {
    Violation(String),
    Exhausted,
}

#[inline]
fn charge_range_work(work: &mut u64, cost: u64) -> Result<(), RangeFailure> {
    if *work < cost {
        *work =
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "u64::default() is 0, identical to the original literal.")]
            0;
        return Err(RangeFailure::Exhausted);
    }
    *work -= cost;
    Ok(())
}

#[cfg(test)]
#[inline]
pub(in crate::xsd::validate) fn check_range(
    base: BuiltIn,
    value: &str,
    f: &Facets,
) -> Result<(), String> {
    let mut work = u64::MAX;
    check_range_with_work(base, value, f, &mut work).map_err(|failure| match failure {
        RangeFailure::Violation(message) => message,
        RangeFailure::Exhausted => VALIDATION_WORK_LIMIT.into(),
    })
}

#[inline]
pub(in crate::xsd::validate) fn check_range_with_work(
    base: BuiltIn,
    value: &str,
    f: &Facets,
    work: &mut u64,
) -> Result<(), RangeFailure> {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no bounds, check_bounds performs at most four absent-bound checks and returns Ok without invoking a comparator.")]
    f.min_inclusive.is_none()
        && f.max_inclusive.is_none()
        && f.min_exclusive.is_none()
        && f.max_exclusive.is_none()
    {
        return Ok(());
    }
    check_bounds_with_work(base, value, f, work)
}

#[cfg(test)]
fn check_bounds(base: BuiltIn, value: &str, f: &Facets) -> Result<(), String> {
    let mut work = u64::MAX;
    check_bounds_with_work(base, value, f, &mut work).map_err(|failure| match failure {
        RangeFailure::Violation(message) => message,
        RangeFailure::Exhausted => VALIDATION_WORK_LIMIT.into(),
    })
}

fn is_duration_family(base: BuiltIn) -> bool {
    matches!(
        base,
        BuiltIn::Duration | BuiltIn::YearMonthDuration | BuiltIn::DayTimeDuration
    )
}

/// [`check_range_with_work`] for a facet set with at least one bound.
fn check_bounds_with_work(
    base: BuiltIn,
    value: &str,
    f: &Facets,
    work: &mut u64,
) -> Result<(), RangeFailure> {
    let decimal_prepared = is_decimal_family(base) && f.prepared_bounds.iter().any(Option::is_some);
    let decimal = if decimal_prepared {
        charge_range_work(work, 1 + (value.len() as u64) / 64)?;
        BigDecimal::parse(value)
    } else {
        None
    };
    let ordered_range = f.prepared_ordered_range.as_deref().filter(|range|
            // #[gamma::skip(relational.eq_to_ne, tag="equivalent", reason="A prepared range is constructed for its owning atomic type's base. Disequality therefore only disables this pure parsed-bound cache; compare_ordered reparses the same values and bounds.")]
            range.base == base);
    let ordered_value = if ordered_range.is_some() {
        if is_duration_family(base) {
            charge_range_work(work, 1 + (value.len() as u64) / 32)?;
        }
        OrderedValue::parse(base, value)
    } else {
        None
    };
    let mut compare = |index: usize, bound: &str| -> Result<Ordering, RangeFailure> {
        let order =
            if let (Some(parsed_val), Some(parsed_bound)) = (&decimal, &f.prepared_bounds[index]) {
                let digits = parsed_val.digit_len().min(parsed_bound.digit_len());
                // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                charge_range_work(work, 1 + (digits as u64) / 64)?;
                Some(parsed_val.cmp(parsed_bound))
            } else if let (Some(parsed), Some(prepared_bound)) = (
                &ordered_value,
                ordered_range.and_then(|range| range.bound(index)),
            ) {
                if is_duration_family(base) {
                    let digits = value.len().saturating_add(bound.len());
                    // #[gamma::skip(arith.div_to_mul, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    charge_range_work(work, 1 + (digits as u64) / 32)?;
                }
                parsed.compare(prepared_bound, base, value, bound)
            } else {
                if is_duration_family(base) {
                    let digits = value.len().saturating_add(bound.len());
                    charge_range_work(work, 1 + (digits as u64) / 32)?;
                // #[gamma::skip(call_result.default, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                } else if is_decimal_family(base) {
                    let digits = value.len().saturating_add(bound.len());
                    charge_range_work(work, 1 + (digits as u64) / 64)?;
                }
                compare_ordered(base, value, bound)
            };
        order.ok_or_else(|| {
            RangeFailure::Violation(format!("{value} is not comparable with a range bound"))
        })
    };
    if let Some(b) = &f.min_inclusive
        && compare(0, b)? == Ordering::Less
    {
        return Err(RangeFailure::Violation(format!(
            "{value} < minInclusive {b}"
        )));
    }
    if let Some(b) = &f.max_inclusive
        && compare(1, b)? == Ordering::Greater
    {
        return Err(RangeFailure::Violation(format!(
            "{value} > maxInclusive {b}"
        )));
    }
    if let Some(b) = &f.min_exclusive
        && compare(2, b)? != Ordering::Greater
    {
        return Err(RangeFailure::Violation(format!(
            "{value} <= minExclusive {b}"
        )));
    }
    if let Some(b) = &f.max_exclusive
        && compare(3, b)? != Ordering::Less
    {
        return Err(RangeFailure::Violation(format!(
            "{value} >= maxExclusive {b}"
        )));
    }
    Ok(())
}

#[inline]
pub(in crate::xsd::validate) fn check_digits(f: &Facets, value: &str) -> Result<(), String> {
    if f.total_digits.is_none() && f.fraction_digits.is_none() {
        return Ok(());
    }
    check_digit_counts(f, value)
}

/// [`check_digits`] for a facet set with `totalDigits` or `fractionDigits`.
fn check_digit_counts(f: &Facets, value: &str) -> Result<(), String> {
    #[cfg(test)]
    DIGIT_SCAN_BYTES.with(|bytes| bytes.set(bytes.get() + value.len()));
    let digits = value.trim_start_matches(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "trim_start_matches uses this array as an unordered character membership pattern")]
        ['+', '-'],
    );
    let (int_part, frac_part) = digits.split_once('.').unwrap_or((digits, ""));
    if
    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Production callers already validated the decimal lexical space; every fractional character is therefore a digit and this defensive conjunct cannot reject an admitted value.")]
    !int_part.chars().all(|c| c.is_ascii_digit())
        || !frac_part.chars().all(|c| c.is_ascii_digit())
    {
        return Ok(()); // not a decimal lexical form; the base check already reported it
    }
    let total = int_part.trim_start_matches('0').len() + frac_part.trim_end_matches('0').len();
    let total = total.max(
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Only an all-zero value changes from one counted digit to zero; totalDigits is schema-validated as positive, so neither count can violate any admitted limit.")]
        1,
    );
    if let Some(n) = f.total_digits
        && total > n
    {
        return Err(format!(
            "has {total} significant digits, more than totalDigits {n}"
        ));
    }
    if let Some(n) = f.fraction_digits
        && frac_part.trim_end_matches('0').len() > n
    {
        return Err(format!(
            "has more than fractionDigits {n} fractional digits"
        ));
    }
    Ok(())
}

pub(super) fn value_equal<N: Navigator + ?Sized>(
    st: &SimpleType,
    expected: &str,
    actual: &str,
    context: Option<NodeRef<'_, N>>,
    doc: &N,
) -> bool {
    let ws = effective_white_space(st);
    let expected = apply_white_space(ws, expected);
    let actual = apply_white_space(ws, actual);
    match &st.variety {
        SimpleVariety::Atomic(base) => {
            canonical_atomic(*base, &expected, context, doc)
                == canonical_atomic(*base, &actual, context, doc)
        }
        _ => expected == actual,
    }
}

pub(super) fn canonical_atomic<'v, N: Navigator + ?Sized>(
    base: BuiltIn,
    value: &'v str,
    context: Option<NodeRef<'_, N>>,
    doc: &N,
) -> Cow<'v, str> {
    canonical_atomic_in_namespaces(base, value, context, doc, None)
}

pub(super) fn canonical_atomic_in_namespaces<'v, N: Navigator + ?Sized>(
    base: BuiltIn,
    value: &'v str,
    context: Option<NodeRef<'_, N>>,
    doc: &N,
    namespaces: Option<&SharedNamespaces>,
) -> Cow<'v, str> {
    canonical_atomic_with(base, value, |value| {
        canonical_qname(value, context, doc, namespaces).map_or(Cow::Borrowed(value), Cow::Owned)
    })
}

/// The value-space key of `value` for an atomic type whose values need no namespace bindings.
/// A `QName` or `NOTATION` value is returned unchanged.
pub(super) fn canonical_context_free(base: BuiltIn, value: &str) -> Cow<'_, str> {
    canonical_atomic_with(base, value, Cow::Borrowed)
}

/// The value-space key of `value`, with `qname` keying a `QName` or `NOTATION` value.
#[expect(
    clippy::inline_always,
    reason = "each instance has one caller, which then dispatches on `base` once"
)]
#[inline(always)]
fn canonical_atomic_with<'v>(
    base: BuiltIn,
    value: &'v str,
    qname: impl FnOnce(&'v str) -> Cow<'v, str>,
) -> Cow<'v, str> {
    match base {
        BuiltIn::Boolean => match value {
            "true" | "1" => Cow::Borrowed("true"),
            "false" | "0" => Cow::Borrowed("false"),
            _ => Cow::Borrowed(value),
        },
        // An `xs:hexBinary` value is a sequence of octets, and its lexical space admits either
        // case for the digits, so `0f` and `0F` are one value and must share an
        // enumeration/fixed key. The canonical form is upper case.
        BuiltIn::HexBinary => Cow::Owned(value.to_ascii_uppercase()),
        BuiltIn::Base64Binary => Cow::Owned(
            value
                .chars()
                .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                .collect(),
        ),
        b if is_decimal_family(b) => Cow::Owned(canonical_decimal(value)),
        // An `xs:float` literal is rounded to single precision first, so `16777217` and `16777216`
        // — the same `xs:float` value — share an enumeration/fixed key.
        BuiltIn::Float => Cow::Owned(canonical_double(
            &f32_of(value.trim()).map_or_else(|| value.to_string(), |f| format!("{f:e}")),
        )),
        BuiltIn::Double => Cow::Owned(canonical_double(value)),
        BuiltIn::QName | BuiltIn::Notation => qname(value),
        BuiltIn::Date | BuiltIn::DateTime | BuiltIn::DateTimeStamp => {
            canonical_datetime(base, value).map_or(Cow::Borrowed(value), Cow::Owned)
        }
        BuiltIn::Time => canonical_time(value).map_or(Cow::Borrowed(value), Cow::Owned),
        BuiltIn::GYear | BuiltIn::GYearMonth => {
            canonical_g_year_month(base, value).map_or(Cow::Borrowed(value), Cow::Owned)
        }
        BuiltIn::GMonth => {
            canonical_g_month_day(base, "GM", value).map_or(Cow::Borrowed(value), Cow::Owned)
        }
        BuiltIn::GDay => {
            canonical_g_month_day(base, "GD", value).map_or(Cow::Borrowed(value), Cow::Owned)
        }
        BuiltIn::GMonthDay => {
            canonical_g_month_day(base, "GMD", value).map_or(Cow::Borrowed(value), Cow::Owned)
        }
        BuiltIn::Duration | BuiltIn::YearMonthDuration | BuiltIn::DayTimeDuration => {
            canonical_duration(value).map_or(Cow::Borrowed(value), Cow::Owned)
        }
        _ => Cow::Borrowed(value),
    }
}

/// Canonicalize an `xs:duration` (or the `yearMonth`/`dayTime` subtypes) to its value-space key: the
/// `(months, seconds)` pair, so lexically different but equal durations compare equal (e.g.
/// `P1DT5H` == `PT29H` == `P01DT300M`) (XSD Datatypes value equality; XSTS saxonData Zone/zone301).
/// `None` (lexical fallback) if the value does not parse, so no valid value is mis-compared.
fn canonical_duration(value: &str) -> Option<String> {
    let (months, seconds, fraction, negative) = duration_value(value)?;
    let sign = if negative && (seconds != IBig::from(0) || !fraction.is_empty()) {
        "-"
    } else {
        ""
    };
    let fraction = if fraction.is_empty() {
        String::new()
    } else {
        format!(".{fraction}")
    };
    Some(format!("D{months}|{sign}{seconds}{fraction}"))
}

pub(super) fn duration_value(value: &str) -> Option<(IBig, IBig, &str, bool)> {
    let parsed = super::super::datetime::parse_duration(value)?;
    // #[gamma::skip(collection.reverse_array, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    let value = value.trim_matches([' ', '\t', '\n', '\r']);
    let negative = value.starts_with('-');
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Successful parse_duration above guarantees the optional minus is followed by P.")]
    let body = value.trim_start_matches('-').strip_prefix('P')?;
    let mut time = false;
    let mut start = 0;
    let mut seconds = IBig::from(0);
    // Only the seconds field permits a fraction; never round it into the whole-second sum.
    let mut fraction = "";
    for (index, unit) in body.char_indices() {
        if unit == 'T' {
            time = true;
            start = index + 1;
        } else if unit.is_ascii_alphabetic() {
            let token = &body[start..index];
            let multiplier = match (unit, time) {
                ('D', _) => 86400,
                ('H', true) => 3600,
                ('M', true) => 60,
                ('S', true) => 1,
                _ => 0,
            };
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Only validated integer year/month fields have multiplier zero; parsing them adds zero seconds and cannot change the seconds fraction.")]
            multiplier != 0 {
                let (whole, frac) = token.split_once('.').unwrap_or((token, ""));
                seconds +=
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "parse_duration validated every numeric field as nonempty ASCII digits before this arbitrary-precision integer parse.")]
                    whole.parse::<IBig>().ok()? * multiplier;
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Only the terminal seconds field can have a fraction; earlier fields merely assign the already-empty fraction.")]
                unit == 'S' {
                    fraction = frac.trim_end_matches('0');
                }
            }
            start = index + 1;
        }
    }
    Some((parsed.months, seconds, fraction, negative))
}

pub(super) fn signed_duration_seconds(
    seconds: IBig,
    fraction: &str,
    negative: bool,
) -> (IBig, Cow<'_, str>) {
    if !negative {
        return (seconds, Cow::Borrowed(fraction));
    }
    if fraction.is_empty() {
        return (-seconds, Cow::Borrowed(""));
    }
    // Store floor(seconds) and a positive fraction; the last nonzero digit needs no carry.
    let last = fraction.len() - 1;
    let complement = fraction
        .bytes()
        .enumerate()
        .map(|(index, digit)| {
            char::from(
                b'0' + if index == last {
                    b':' - digit
                } else {
                    b'9' - digit
                },
            )
        })
        .collect();
    (-seconds - 1, Cow::Owned(complement))
}

/// Canonicalize an `xs:gYear` or `xs:gYearMonth` to its value-space key. The year is parsed as a
/// signed integer so that year zero — writable as `0000` or `-0000` under XSD 1.1 — compares equal
/// (XSTS saxonData Zone/zone202,zone206). A timezoned value keeps a normalized offset key distinct
/// from an untimezoned one. Returns `None` (lexical fallback) if the value does not parse.
pub(super) fn canonical_g_year_month(base: BuiltIn, value: &str) -> Option<String> {
    let (body, tz_minutes, has_tz) = split_timezone(value.trim());
    let parsed = super::super::datetime::parse_g_year_month(body, base == BuiltIn::GYearMonth)?;
    // The strict leading-zero rule (`0YYY` only) is deliberately *not* enforced by validation, so a
    // lexically valid `00000` reaches here: fall back to the lexical key rather than folding it into
    // a numeric match. Likewise a year too large for `i64` stays valid but has no numeric key.
    if !parsed.canonical_year_ok {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
        None;
    }
    let year = parsed.year?;
    let month = parsed.month;
    let tz = if has_tz {
        format!("Z{tz_minutes}")
    } else {
        "L".to_string()
    };
    Some(format!("{year}|{month:?}|{tz}"))
}

/// Canonicalize `xs:gMonth`, `xs:gDay`, and `xs:gMonthDay` values via their XSD reference-year
/// instant, preserving the timezoned vs untimezoned distinction.
fn canonical_g_month_day(base: BuiltIn, prefix: &str, value: &str) -> Option<String> {
    let trimmed = value.trim();
    let (_, tz) = split_timezone_opt(trimmed);
    let instant = gregorian_value(base, trimmed)?;
    let tz_tag = if tz.is_some() { 'Z' } else { 'L' };
    Some(format!("{prefix}|{tz_tag}|{instant}"))
}

/// Canonicalize a `time` value to a timezone-normalized seconds-from-midnight key on the XSD
/// reference date, so `12:00:00Z` == `12:00:00+00:00` == `13:00:00+01:00`, while a timezone offset
/// that shifts the instant onto an adjacent day stays distinct (e.g. `02:00:00+14:00` is 24h before
/// `12:00:00Z`, so they are *not* equal — XSTS saxonData Zone/zone206). The offset-adjusted value is
/// therefore kept without wrapping across midnight.
pub(super) fn canonical_time(value: &str) -> Option<String> {
    canonical_datetime(BuiltIn::Time, value)
}

/// Canonicalize a `date`/`dateTime` value to a timezone-normalized instant key so that values
/// denoting the same instant compare equal (e.g. `…Z` == `…+00:00`, and `.000` fractional seconds
/// == none) (XSD Datatypes value equality; XSTS Zone/zone205, `DataTypes` `dateTime` enumerations).
/// A timezoned value normalizes to UTC (`Z…`); an untimed value keeps its literal instant (`L…`) so
/// the two are never treated as equal. Returns `None` (falling back to the lexical value) if the
/// value does not parse, so no valid value is mis-compared.
pub(super) fn canonical_datetime(base: BuiltIn, value: &str) -> Option<String> {
    let value = value.trim();
    let (body, _, has_tz) = split_timezone(value);
    if base == BuiltIn::Time {
        parse_time_seconds(body)?;
    } else {
        let (date, time) = body.split_once('T').unwrap_or((
            body,
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Date ignores the fallback time; dateTime parsing rejects both empty and xyzzy when the required T is absent.")]
            "",
        ));
        super::super::datetime::parse_date(date)?;
        if base != BuiltIn::Date {
            parse_time_seconds(time)?;
        }
    }
    let (whole, fraction) = calendar_instant(base, value)?;
    let zone = if has_tz { 'Z' } else { 'L' };
    Some(format!("{zone}{whole}|{fraction}"))
}

/// Split a trailing timezone (`Z` or `±HH:MM`) off a date/time lexical value, returning the body,
/// the signed offset in minutes, and whether a timezone was present. Applied to already-validated
/// values, so the shared parser's minute-range check never rejects here.
fn split_timezone(v: &str) -> (&str, i64, bool) {
    let (body, offset) = super::super::built_in::split_timezone(v);
    (
        body,
        offset.unwrap_or(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The numeric offset is read only when offset.is_some; both local-calendar callers ignore this absent-timezone placeholder.")]
            0,
        ),
        offset.is_some(),
    )
}

/// Parse a `CCYY-MM-DD` date body (optionally with a leading `-` for a BCE year) into signed
/// year/month/day; `None` if it is not a valid date or the year overflows `i64`.
#[cfg(test)]
fn parse_ymd(s: &str) -> Option<(i64, i64, i64)> {
    let d = super::super::datetime::parse_date(s)?;
    Some((d.year?, i64::from(d.month), i64::from(d.day)))
}

/// Parse an `HH:MM:SS(.fff)?` time body into seconds since midnight.
fn parse_time_seconds(s: &str) -> Option<f64> {
    super::super::datetime::parse_time(s).map(|t| t.seconds)
}

fn canonical_qname<N: Navigator + ?Sized>(
    value: &str,
    context: Option<NodeRef<'_, N>>,
    doc: &N,
    namespaces: Option<&SharedNamespaces>,
) -> Option<String> {
    let (ns, local) = qname_parts(value, context, doc, namespaces)?;
    let mut key = String::with_capacity(ns.len() + 1 + local.len());
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "default_after preserves all buffer writes and replaces only the unit return value with unit.")]
    push_qname_key(&mut key, ns, local);
    Some(key)
}

/// The namespace URI and local name of an `xs:QName` or `xs:NOTATION` value, or `None` when its
/// prefix is not bound at `context`.
pub(super) fn qname_parts<'n, 'v, N: Navigator + ?Sized>(
    value: &'v str,
    context: Option<NodeRef<'n, N>>,
    doc: &N,
    namespaces: Option<&'n SharedNamespaces>,
) -> Option<(&'n str, &'v str)> {
    let (prefix, local) = match value.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, value),
    };
    let ns = match prefix {
        Some("xml") => XML_NS_URI,
        prefix if namespaces.is_some() => (
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The unchanged match guard establishes namespaces.is_some before this exact Option is unwrapped.")]
            namespaces?
        )
            .get(prefix.unwrap_or(""))
            .map(CompactString::as_str)
            .or_else(|| prefix.is_none().then_some(""))?,
        None => context
            .and_then(|node| node.namespace_for_prefix(None))
            .unwrap_or(""),
        Some(p) => namespace_for_prefix(doc, context?, p)?,
    };
    Some((ns, local))
}

/// Append the canonical key of an `xs:QName` or `xs:NOTATION` value to `key`.
fn push_qname_key(key: &mut String, ns: &str, local: &str) {
    key.push_str(ns);
    key.push('|');
    key.push_str(local);
}

fn check_qname_prefix<N: Navigator + ?Sized>(
    value: &str,
    context: Option<NodeRef<'_, N>>,
    doc: &N,
    namespaces: Option<&SharedNamespaces>,
) -> Result<(), String> {
    if let Some((prefix, _)) = value.split_once(':')
        && prefix != "xml"
        && !namespaces.map_or_else(
            || {
                context
                    .and_then(|n| namespace_for_prefix(doc, n, prefix))
                    .is_some()
            },
            |bindings| bindings.contains_key(prefix),
        )
    {
        return Err(format!("QName prefix {prefix:?} is not bound"));
    }
    Ok(())
}

fn namespace_for_prefix<'a, N: Navigator + ?Sized>(
    _doc: &N,
    elem: NodeRef<'a, N>,
    prefix: &str,
) -> Option<&'a str> {
    elem.namespace_for_prefix(Some(prefix))
}

pub(crate) fn compare_ordered(base: BuiltIn, a: &str, b: &str) -> Option<Ordering> {
    if is_decimal_family(base) {
        return Some(compare_decimal(a, b));
    }
    match base {
        // `xs:float` is IEEE single precision, so both literals must be rounded to `f32` before
        // being compared: evaluating them as `f64` made values that are indistinguishable in the
        // `xs:float` value space compare as different (wrong-accept on `maxExclusive`, wrong-reject
        // on `enumeration`).
        BuiltIn::Float => f32_of(a)?.partial_cmp(&f32_of(b)?),
        BuiltIn::Double => {
            let av = parse_xsd_float(a)?;
            let bv = parse_xsd_float(b)?;
            av.partial_cmp(&bv)
        }
        BuiltIn::Date
        | BuiltIn::DateTime
        | BuiltIn::DateTimeStamp
        | BuiltIn::Time
        | BuiltIn::GYear
        | BuiltIn::GMonth
        | BuiltIn::GDay
        | BuiltIn::GYearMonth
        | BuiltIn::GMonthDay => compare_calendar_partial(base, a, b),
        BuiltIn::Duration | BuiltIn::YearMonthDuration | BuiltIn::DayTimeDuration => {
            duration_partial_cmp(a, b)
        }
        _ => None,
    }
}

/// The XSD partial order on `xs:duration`: two durations compare by adding both to each of the four
/// reference `dateTime`s (1696-09-01, 1697-02-01, 1903-03-01, 1903-07-01) and requiring the same
/// direction at all four; disagreement means they are incomparable (XSD Datatypes §3.2.6.2; XSTS
/// NIST atomic-duration-min/maxInclusive/Exclusive).
pub(super) fn duration_partial_cmp(a: &str, b: &str) -> Option<Ordering> {
    let (am, asec, afrac, aneg) = duration_value(a)?;
    let (bm, bsec, bfrac, bneg) = duration_value(b)?;
    let (asec, afrac) = signed_duration_seconds(asec, afrac, aneg);
    let (bsec, bfrac) = signed_duration_seconds(bsec, bfrac, bneg);
    duration_components_cmp(&am, &asec, &afrac, &bm, &bsec, &bfrac)
}

pub(super) fn duration_components_cmp(
    am: &IBig,
    asec: &IBig,
    afrac: &str,
    bm: &IBig,
    bsec: &IBig,
    bfrac: &str,
) -> Option<Ordering> {
    const REFS: [(i64, i64, i64); 4] = [(1696, 9, 1), (1697, 2, 1), (1903, 3, 1), (1903, 7, 1)];
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Equal month counts add the same calendar instant at every reference; the full comparison yields exactly the seconds/fraction order")]
    am == bm {
        return Some(asec.cmp(bsec).then_with(|| afrac.cmp(bfrac)));
    }
    let (mut strictly_less, mut greater_everywhere) = (true, true);
    for (y, m, d) in REFS {
        let ia = instant_after_adding(y, m, d, am) + asec;
        let ib = instant_after_adding(y, m, d, bm) + bsec;
        match ia.cmp(&ib).then_with(|| afrac.cmp(bfrac)) {
            Ordering::Less => {
                greater_everywhere =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                    false;
            }
            Ordering::Greater => {
                strictly_less =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                    false;
            }
            Ordering::Equal => {
                strictly_less =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                    false;
                greater_everywhere =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                    false;
            }
        }
        if !strictly_less && !greater_everywhere {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default() is None, identical to the original literal.")]
                None;
        }
    }
    Some(if strictly_less {
        Ordering::Less
    } else {
        Ordering::Greater
    })
}

/// The initial capacity of a list enumeration key, enough for a typical list without regrowth.
const LIST_KEY_CAPACITY: usize = 128;

/// Euclidean quotient and remainder of `n` divided by positive `d`.
fn div_rem_euclid_i64(n: &IBig, d: i64) -> (IBig, i64) {
    let divisor = IBig::from(d);
    let mut q = n / &divisor;
    let mut r = i64::try_from(n % &divisor).unwrap_or(
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The remainder magnitude is strictly less than d: i64, so i64::try_from always succeeds and this fallback is unreachable.")]
        0,
    );
    if r < 0 {
        q -= 1;
        r += d;
    }
    (q, r)
}

/// Exact proleptic-Gregorian days from civil date `y-m-d` to 1970-01-01 for arbitrary-width years.
fn days_from_civil_big(y: &IBig, m: i64, d: i64) -> IBig {
    let y = if m <= 2 { y - 1 } else { y.clone() };
    let (era, yoe) = div_rem_euclid_i64(&y, 400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097_i64 + (doe - 719_468)
}

/// Add arbitrary-precision months to `(y, m, d)` with day clamping, returning UTC seconds.
fn instant_after_adding(y: i64, m: i64, d: i64, months: &IBig) -> IBig {
    let total = IBig::from(y * 12 + (m - 1)) + months;
    let (ny, nm0) = div_rem_euclid_i64(&total, 12);
    let nm = nm0 + 1;
    let nd = d.min(days_in_month_big(&ny, nm));
    days_from_civil_big(&ny, nm, nd) * 86_400_i64
}

/// Days in month `m` (1-12) of proleptic-Gregorian year `y`.
// #[gamma::skip(parameter.default_shadow, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
fn days_in_month_big(y: &IBig, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            let (_, y400) = div_rem_euclid_i64(y, 400);
            if (y400 % 4 == 0 && y400 % 100 != 0) || y400 == 0 {
                29
            } else {
                28
            }
        }
    }
}

pub(crate) fn is_decimal_family(base: BuiltIn) -> bool {
    matches!(
        base,
        BuiltIn::Decimal
            | BuiltIn::Integer
            | BuiltIn::Int
            | BuiltIn::Long
            | BuiltIn::Short
            | BuiltIn::Byte
            | BuiltIn::NonNegativeInteger
            | BuiltIn::PositiveInteger
            | BuiltIn::NonPositiveInteger
            | BuiltIn::NegativeInteger
            | BuiltIn::UnsignedLong
            | BuiltIn::UnsignedInt
            | BuiltIn::UnsignedShort
            | BuiltIn::UnsignedByte
    )
}

/// Parse an `xs:float` literal directly into its IEEE 754 single-precision value.
pub(super) fn f32_of(v: &str) -> Option<f32> {
    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "The fallback f32 parser accepts INF, +INF, -INF and NaN with exactly the same infinite or NaN values.")]
    match v {
        "INF" | "+INF" => Some(f32::INFINITY),
        "-INF" => Some(f32::NEG_INFINITY),
        "NaN" => Some(f32::NAN),
        _ => v.parse::<f32>().ok(),
    }
}

pub(super) fn parse_xsd_float(v: &str) -> Option<f64> {
    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "The fallback f64 parser accepts INF, -INF and NaN with exactly the same infinite or NaN values.")]
    match v {
        "INF" => Some(f64::INFINITY),
        "-INF" => Some(f64::NEG_INFINITY),
        "NaN" => Some(f64::NAN),
        _ => v.parse().ok(),
    }
}

/// Canonicalize an `xs:float`/`xs:double` to a stable value-space key so lexically different but
/// numerically equal literals compare equal (`1.0` == `1.000` == `1.0E0`). `+0`/`-0` collapse; the
/// XSD special values and any unparseable literal fall back to their literal form.
pub(super) fn canonical_double(value: &str) -> String {
    let v = value.trim();
    match parse_xsd_float(v) {
        Some(f) if f.is_finite() => {
            // `+0`/`-0` collapse to one key; every other finite value maps to a stable exponential
            // key so `1.0` == `1.000` == `1.0E0`.
            if f == 0.0 {
                "0".to_string()
            } else {
                format!("{f:e}")
            }
        }
        // Non-finite values canonicalize to the XSD forms `INF`/`-INF`/`NaN` (dropping the optional
        // leading `+`), so `+INF` and `INF` compare equal for value-space equality (fixed-value and
        // enumeration checks; XSTS Simple/simple001,simple002).
        Some(f) if f.is_nan() => "NaN".to_string(),
        Some(f) if
        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Finite values and NaN were handled above; both comparisons distinguish positive infinity from negative infinity.")]
        f >
        // #[gamma::skip(literal.float_to_one, tag = "equivalent", reason = "Only infinities reach this guard; comparing with one or zero distinguishes the same sign.")]
        0.0 => "INF".to_string(),
        Some(_) => "-INF".to_string(),
        None => v.to_string(),
    }
}

pub(in crate::xsd::validate) fn canonical_decimal(v: &str) -> String {
    let neg = v.starts_with('-');
    let s = v.trim_start_matches(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "trim_start_matches uses this array as an unordered character membership pattern")]
        ['+', '-'],
    );
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let int = int.trim_start_matches('0');
    let frac = frac.trim_end_matches('0');
    if int.is_empty() && frac.is_empty() {
        return "0".to_string();
    }
    let mut out = String::with_capacity(
        // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "Only initial String capacity changes; subsequent pushes produce exactly the same canonical decimal")]
        // #[gamma::skip(arith.add_to_sub, tag = "equivalent", reason = "Zero is returned before allocation for empty input; otherwise len minus one is valid and only changes capacity")]
        v.len() +
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Only initial String capacity changes; subsequent pushes produce exactly the same canonical decimal")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only initial String capacity changes; subsequent pushes produce exactly the same canonical decimal")]
            1,
    );
    if neg {
        out.push('-');
    }
    out.push_str(if int.is_empty() { "0" } else { int });
    if !frac.is_empty() {
        out.push('.');
        out.push_str(frac);
    }
    out
}

pub(super) fn compare_decimal(a: &str, b: &str) -> Ordering {
    match (BigDecimal::parse(a), BigDecimal::parse(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => canonical_decimal(a).cmp(&canonical_decimal(b)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::xsd::validate) struct BigDecimal {
    /// `-1` for negative, `0` for zero, `1` for positive.
    sign: i8,
    /// Significant integer digits with no leading zeros (empty when magnitude < 1).
    int_digits: CompactString,
    /// Implicit leading zeros immediately after the decimal point when `frac_digits` is non-empty.
    frac_leading_zeros: usize,
    /// Significant fractional digits with neither leading nor trailing zeros (empty for integers).
    frac_digits: CompactString,
}

impl BigDecimal {
    #[cfg(test)]
    pub(in crate::xsd::validate) fn latest_equals_literal(&self, literal: &str) -> bool {
        Self::parse(literal).is_some_and(|other| self.cmp(&other) == Ordering::Equal)
    }

    #[cfg(test)]
    fn from_scaled(coeff: i128, scale: usize) -> Self {
        if coeff == 0 {
            return Self::zero();
        }
        let sign = if coeff < 0 { -1 } else { 1 };
        let abs = coeff.unsigned_abs().to_string();
        let (int_raw, frac_leading_zeros, frac_raw) = if scale == 0 {
            (abs.as_str(), 0, "")
        } else if abs.len() > scale {
            let split = abs.len() - scale;
            let frac_no_trailing = abs[split..].trim_end_matches('0');
            let frac_trimmed = frac_no_trailing.trim_start_matches('0');
            (
                &abs[..split],
                frac_no_trailing.len() - frac_trimmed.len(),
                frac_trimmed,
            )
        } else {
            let frac_no_trailing = abs.trim_end_matches('0');
            ("", scale - abs.len(), frac_no_trailing)
        };
        Self {
            sign,
            int_digits: CompactString::from(int_raw),
            frac_leading_zeros: if frac_raw.is_empty() {
                0
            } else {
                frac_leading_zeros
            },
            frac_digits: CompactString::from(frac_raw),
        }
    }

    const fn zero() -> Self {
        Self {
            sign: 0,
            int_digits: CompactString::const_new(""),
            frac_leading_zeros: 0,
            frac_digits: CompactString::const_new(""),
        }
    }

    fn digit_len(&self) -> usize {
        self.int_digits.len().saturating_add(self.frac_digits.len())
    }

    pub(in crate::xsd::validate) fn parse(value: &str) -> Option<Self> {
        #[cfg(test)]
        DECIMAL_PARSES.with(|count| count.set(count.get() + 1));
        let value = value.trim();
        let negative = value.starts_with('-');
        let digits = value.trim_start_matches(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The trim array is an unordered character membership pattern.")]
            ['+', '-'],
        );
        let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
        if int.is_empty() && frac.is_empty() {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
            None;
        }
        if !int.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
            None;
        }
        let int_trimmed = int.trim_start_matches('0');
        let frac_no_trailing = frac.trim_end_matches('0');
        let frac_trimmed = frac_no_trailing.trim_start_matches('0');
        if int_trimmed.is_empty() && frac_trimmed.is_empty() {
            return Some(Self::zero());
        }
        let frac_leading_zeros = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "frac_no_trailing has trailing zeros stripped, so frac_trimmed is empty iff frac_no_trailing is also empty, making the subtraction 0 - 0 == 0.")]
        frac_trimmed.is_empty() {
            0
        } else {
            frac_no_trailing.len() - frac_trimmed.len()
        };
        Some(Self {
            sign: if negative {
                // #[gamma::skip(literal.int_increment, literal.int_decrement, tag = "equivalent", reason = "BigDecimal is only ordered via BigDecimal::cmp in production, where negative values always have non-empty digits while zero has empty digits; sign -2 or 0 orders identically against negative, zero, and positive values.")]
                -1
            } else {
                1
            },
            int_digits: CompactString::from(int_trimmed),
            frac_leading_zeros,
            frac_digits: CompactString::from(frac_trimmed),
        })
    }

    pub(super) fn cmp(&self, other: &Self) -> Ordering {
        match self.sign.cmp(&other.sign) {
            Ordering::Equal => match self.sign {
                1 => cmp_abs_decimal(self, other),
                _ => cmp_abs_decimal(other, self),
            },
            ord => ord,
        }
    }
}

fn cmp_abs_decimal(a: &BigDecimal, b: &BigDecimal) -> Ordering {
    a.int_digits
        .len()
        .cmp(&b.int_digits.len())
        .then_with(|| a.int_digits.as_bytes().cmp(b.int_digits.as_bytes()))
        .then_with(
            || match (a.frac_digits.is_empty(), b.frac_digits.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => b
                    .frac_leading_zeros
                    .cmp(&a.frac_leading_zeros)
                    .then_with(|| a.frac_digits.as_bytes().cmp(b.frac_digits.as_bytes())),
            },
        )
}

pub(super) fn compare_calendar_partial(base: BuiltIn, a: &str, b: &str) -> Option<Ordering> {
    let (_, a_timezone) = split_timezone_opt(a);
    let (_, b_timezone) = split_timezone_opt(b);
    if a_timezone.is_some() == b_timezone.is_some() {
        return Some(compare_calendar(base, a, b));
    }
    let instant = |value| {
        calendar_instant(base, value).or_else(|| {
            gregorian_value(base, value).map(|seconds| {
                (
                    seconds,
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "For one admitted Gregorian base both operands use the same fractionless sentinel; its identical comparison on both sides cannot change interval ordering.")]
                    "",
                )
            })
        })
    };
    let (Some(a_instant), Some(b_instant)) = (instant(a), instant(b)) else {
        if matches!(base, BuiltIn::GYear | BuiltIn::GYearMonth) {
            let order = compare_gregorian_local(base, a, b);
            return (order != Ordering::Equal).then_some(order);
        }
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
        None;
    };
    compare_calendar_uncertainty(
        (&a_instant.0, a_instant.1),
        a_timezone,
        (&b_instant.0, b_instant.1),
        b_timezone,
    )
}

pub(super) fn compare_calendar_uncertainty(
    a_instant: (&IBig, &str),
    a_timezone: Option<i64>,
    b_instant: (&IBig, &str),
    b_timezone: Option<i64>,
) -> Option<Ordering> {
    let uncertainty = |timezone: Option<i64>| if timezone.is_none() { 14 * 3600 } else { 0 };
    let a_span = IBig::from(uncertainty(a_timezone));
    let b_span = IBig::from(uncertainty(b_timezone));
    let earliest_a = a_instant.0 - &a_span;
    let latest_a = a_instant.0 + &a_span;
    let earliest_b = b_instant.0 - &b_span;
    let latest_b = b_instant.0 + &b_span;
    if (&latest_a, a_instant.1) < (&earliest_b, b_instant.1) {
        Some(Ordering::Less)
    } else if (&earliest_a, a_instant.1) > (&latest_b, b_instant.1) {
        Some(Ordering::Greater)
    } else {
        None
    }
}

fn compare_gregorian_local(base: BuiltIn, a: &str, b: &str) -> Ordering {
    let (a, _) = split_timezone_opt(a);
    let (b, _) = split_timezone_opt(b);
    let (a_year, a_month) = if base == BuiltIn::GYearMonth {
        a.rsplit_once('-').unwrap_or((
            a,
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The fallback is restricted to lexically validated gYearMonth values, all of which contain the required month separator.")]
            "",
        ))
    } else {
        (a, "")
    };
    let (b_year, b_month) = if base == BuiltIn::GYearMonth {
        b.rsplit_once('-').unwrap_or((
            b,
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The fallback is restricted to lexically validated gYearMonth values, all of which contain the required month separator.")]
            "",
        ))
    } else {
        (b, "")
    };
    compare_decimal(a_year, b_year).then_with(|| a_month.cmp(b_month))
}

pub(super) fn compare_calendar(base: BuiltIn, a: &str, b: &str) -> Ordering {
    // For the fully-ordered date/time types, normalize any explicit timezone to a UTC instant so the
    // comparison is correct (the lexical key below ignores timezones). The gregorian recurring types
    // (gYear/gMonth/…) normalize the same way when *both* operands carry an explicit timezone; a
    // value without a timezone keeps the lexical key (its order relation is only partial).
    if matches!(
        base,
        BuiltIn::Date | BuiltIn::DateTime | BuiltIn::DateTimeStamp | BuiltIn::Time
    ) && let (Some(ia), Some(ib)) = (calendar_instant(base, a), calendar_instant(base, b))
    {
        // Compare whole seconds first (exact, unbounded range), then the fractional part.
        return ia.0.cmp(&ib.0).then_with(|| ia.1.cmp(ib.1));
    }
    // The gregorian recurring types compare on a common timeline only when *both* operands carry an
    // explicit timezone (otherwise the order is partial and stays the lexical-key fallback).
    match base {
        BuiltIn::GYear
        | BuiltIn::GYearMonth
        | BuiltIn::GMonth
        | BuiltIn::GDay
        | BuiltIn::GMonthDay => {
            if let (Some(ia), Some(ib)) = (gregorian_value(base, a), gregorian_value(base, b)) {
                return ia.cmp(&ib);
            }
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "For lexically validated gMonth, gDay and gMonthDay, gregorian_value always succeeds using reference year 1972, so the preceding return excludes them. Only gYear/gYearMonth whose year cannot be parsed numerically can reach this guard.")]
            matches!(base, BuiltIn::GYear | BuiltIn::GYearMonth) {
                return compare_gregorian_local(base, a, b)
                    .then_with(|| split_timezone_opt(b).1.cmp(&split_timezone_opt(a).1));
            }
        }
        _ => {}
    }
    a.cmp(b)
}

/// Split a trailing timezone (`Z` or `[+-]HH:MM`) off a calendar lexical, returning the body and the
/// offset in seconds (0 when absent or `Z`).
fn split_calendar_timezone(s: &str) -> (&str, i64) {
    let (body, tz) = split_timezone_opt(s);
    (body, tz.unwrap_or(0))
}

/// Like [`split_calendar_timezone`] but reports whether an *explicit* timezone was present
/// (`Some(offset)`) or absent (`None`).
/// Split a trailing timezone (`Z` or `±HH:MM`) off a date/time value, returning the body and the
/// signed offset in **seconds** (`None` when no timezone is present).
pub(super) fn split_timezone_opt(s: &str) -> (&str, Option<i64>) {
    let (body, offset) = super::super::built_in::split_timezone(s);
    (body, offset.map(|minutes| minutes * 60))
}

/// The UTC instant (seconds since the epoch) of a gregorian recurring value (`gYear`/`gYearMonth`/
/// `gMonth`/`gDay`/`gMonthDay`), filling omitted fields from a fixed reference (a leap year, and
/// December for `gDay`, so every valid day/29-Feb maps) so two same-type values compare on a common
/// timeline. Returns `None` unless an *explicit* timezone is present — a value without a timezone
/// spans a range whose order relation is only partial, which stays the lexical-key fallback (XSTS
/// `ibmData/D3_3_14/d3_3_14v01`: `---15-13:00` normalizes later than `---16+13:00`).
#[cfg(test)]
pub(super) fn gregorian_instant(base: BuiltIn, s: &str) -> Option<IBig> {
    split_timezone_opt(s).1?;
    gregorian_value(base, s)
}

pub(super) fn gregorian_value(base: BuiltIn, s: &str) -> Option<IBig> {
    let (body, tz) = split_timezone_opt(s);
    let tz = tz.unwrap_or(0);
    let (y, m, d): (IBig, i64, i64) = match base {
        BuiltIn::GYear => {
            super::super::datetime::parse_g_year_month(body, false)?;
            (
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "parse_g_year_month(body, false) already validated body as an optional '-' followed by >=4 ASCII digits, so IBig parsing always succeeds.")]
                body.parse::<IBig>().ok()?,
                1,
                1,
            )
        }
        BuiltIn::GYearMonth => {
            let p = super::super::datetime::parse_g_year_month(body, true)?;
            let year_str =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "parse_g_year_month(body, true) already validated a '-MM' suffix, so rsplit_once('-') always returns Some.")]
                body.rsplit_once('-')?.0;
            (
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "parse_g_year_month(body, true) already validated the year prefix as an optional '-' followed by >=4 ASCII digits, so IBig parsing always succeeds.")]
                year_str.parse::<IBig>().ok()?,
                i64::from(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "parse_g_year_month(body, true) always populates p.month with Some(1..=12).")]
                    p.month?,
                ),
                1,
            )
        }
        BuiltIn::GMonth => (
            IBig::from(1972),
            i64::from(super::super::datetime::parse_g_month(body)?),
            1,
        ),
        BuiltIn::GMonthDay => {
            let (mm, dd) = super::super::datetime::parse_g_month_day(body)?;
            (IBig::from(1972), i64::from(mm), i64::from(dd))
        }
        BuiltIn::GDay => (
            IBig::from(1972),
            12,
            i64::from(super::super::datetime::parse_g_day(body)?),
        ),
        _ => {
            return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
        None;
        }
    };
    Some(days_from_civil_big(&y, m, d) * IBig::from(86_400) - IBig::from(tz))
}

/// Days from the civil date `y-m-d` to 1970-01-01 (proleptic Gregorian; Howard Hinnant's algorithm).
///
/// Computed — and returned — in `i128`. `xs:date`/`xs:dateTime` place no bound on the year, so a
/// lexically valid instance value such as `99999999999999999-01-01` reaches here; in `i64` the
/// `yoe * 365` and `era * 146_097` products wrap, and because the release profile sets no
/// `overflow-checks` the wrap is *silent* — it inverts range-facet comparisons, so a maximum of
/// `2000-01-01` would accept a year-99-quadrillion date. `i128` covers the full `i64` year range
/// with ~7 decimal digits to spare.
fn days_from_civil(y: i128, m: i128, d: i128) -> i128 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if
    // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "At y=0 both 0/400 and -399/400 truncate to zero; all other years take the same branch.")]
    y >=
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Changing the threshold from zero to one only reroutes y=0, where -399/400 still truncates to zero.")]
            0
    {
        y
    } else {
        y - 399
    }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The UTC instant of a `date`/`dateTime`/`time` lexical as `(whole seconds relative to an epoch,
/// normalized fractional digits)`, or `None` if it cannot be parsed. Years of arbitrary width use
/// exact `IBig` arithmetic so large positive and negative years never overflow or fall back to
/// lexicographic ordering.
pub(super) fn calendar_instant(base: BuiltIn, s: &str) -> Option<(IBig, &str)> {
    // Split a seconds field like `00.123` into whole seconds and a fractional part in `[0,1)`.
    fn split_secs(tok: &str) -> Option<(i64, &str)> {
        let (whole, frac) = tok.split_once('.').unwrap_or((tok, ""));
        if !frac.bytes().all(|b| b.is_ascii_digit()) {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
            None;
        }
        Some((whole.parse::<i64>().ok()?, frac.trim_end_matches('0')))
    }
    let (body, tz) = split_calendar_timezone(s);
    let parse = |v: &str| v.parse::<i64>().ok();
    if base == BuiltIn::Time {
        let mut it = body.split(':');
        let h = parse(
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A fresh str::split iterator always yields its first substring.")]
            it.next()?,
        )?;
        let m = parse(it.next()?)?;
        let (sec, frac) = split_secs(it.next()?)?;
        let h = if h == 24 && m == 0 && sec == 0 && frac.is_empty() {
            0
        } else {
            h
        };
        return Some((
            IBig::from(
                i128::from(h) * 3600 + i128::from(m) * 60 + i128::from(sec) - i128::from(tz),
            ),
            frac,
        ));
    }
    let neg = body.starts_with('-');
    let rest = body.strip_prefix('-').unwrap_or(body);
    let (date_part, time_part) = rest.split_once('T').unwrap_or((rest, ""));
    let mut dit = date_part.split('-');
    // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    let year_tok = dit.next()?;
    let month = parse(dit.next()?)?;
    let day = parse(dit.next()?)?;
    let (mut h, mut m, mut sec, mut frac) = (0, 0, 0, "");
    if !time_part.is_empty() {
        let mut tit = time_part.split(':');
        h = parse(
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A fresh str::split iterator always yields its first substring, and time_part is nonempty here")]
            tit.next()?,
        )?;
        m = parse(tit.next()?)?;
        (sec, frac) = split_secs(tit.next()?)?;
    }
    let time_secs = i128::from(h) * 3600 + i128::from(m) * 60 + i128::from(sec) - i128::from(tz);
    if let Ok(year) = year_tok.parse::<i64>() {
        let year = if neg {
            -i128::from(year)
        } else {
            i128::from(year)
        };
        return Some((
            IBig::from(days_from_civil(year, month.into(), day.into()) * 86400 + time_secs),
            frac,
        ));
    }
    if
    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "When year_tok is empty, the subsequent IBig::from_str call immediately returns None with no side effects.")]
    year_tok.is_empty() || !year_tok.bytes().all(|b| b.is_ascii_digit()) {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default() is None, identical to the original literal.")]
            None;
    }
    let year =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding guard guarantees year_tok is non-empty ASCII digits, so IBig parsing always succeeds.")]
        year_tok.parse::<IBig>().ok()?;
    let year = if neg { -year } else { year };
    Some((
        days_from_civil_big(&year, month, day) * 86_400_i64 + IBig::from(time_secs),
        frac,
    ))
}

fn list_token_capacity(facets: &Facets, value_len: usize) -> usize {
    // #[gamma::skip(fallback.unwrap_or_to_default, iter.min_to_max, tag = "equivalent", reason = "Only initial token-vector capacity changes; tokens.extend produces the same complete sequence. Both min alternatives remain bounded by 256 or the already-materialized input length")]
    facets
        .length
        .unwrap_or(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "31, 32 and 33 are bounded allocation hints; token count and validation use the fully extended vector")]
            32,
        )
        .min(value_len.saturating_add(1) / 2)
        .min(256)
}

impl<N: Navigator + ?Sized> Checker<'_, N> {
    pub(super) fn check_enumeration_namespaces(&self, st: &SimpleType) -> Result<(), String> {
        if st.facets.enumeration.is_empty() || !self.simple_type_is_namespace_sensitive(st, 0) {
            return Ok(());
        }
        let value_type = SimpleType {
            variety: st.variety.clone(),
            facets: Facets::default(),
            id_kind: st.id_kind,
            base: st.base.clone(),
        };
        for entry in &st.facets.enumeration {
            let _scope = NamespaceContextGuard::new(&self.schema_namespaces, &entry.namespaces);
            self.validate_simple(&value_type, entry, None)
                .map_err(|error| {
                    format!("invalid enumeration value {:?}: {error}", entry.lexical)
                })?;
        }
        Ok(())
    }

    // ---- simple-type validation ------------------------------------------

    /// Validate a schema-level `default`/`fixed` value constraint (named by its `type` local name)
    /// against the referenced simple type, without an instance-node context. Complex types are
    /// skipped (their simple content, if any, is validated elsewhere). Used at compile time to
    /// enforce that a value constraint is a valid instance of its type
    /// (XSD a-props-correct / e-props-correct; XSTS `idIDREF/s3_3_4si*`).
    pub(crate) fn validate_named_value_constraint(
        &self,
        type_name: &str,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        // A value constraint on the ur-types xs:anyType/xs:anySimpleType is always valid.
        let (namespace, local) = reference_parts(type_name);
        if
        // #[gamma::skip(cond.always_false, tag="equivalent", reason="Resolving either XML Schema ur-type below returns the same unconstrained anyType complex fallback; this early success only skips that pure resolution.")]
        namespace == Some(crate::xsd::XSD_NS) && matches!(local, "anyType" | "anySimpleType") {
            return Ok(());
        }
        match self.resolve_named_type(namespace, local) {
            ResolvedType::Simple(st) => self.validate_simple_cached(&st, value, context),
            ResolvedType::Complex(_) => Ok(()),
        }
    }

    /// Validate a `default`/`fixed` value constraint against an already-resolved simple type (e.g. an
    /// inline `simpleType`), reusing the full simple-type validator so list/union varieties and every
    /// facet are enforced (XSD e-props-correct / a-props-correct; XSTS `SimpleType_w3c/stZ070`).
    pub(crate) fn validate_value_constraint(
        &self,
        st: &SimpleType,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        self.validate_simple(st, value, context)
    }

    pub(super) fn validate_simple(
        &self,
        st: &SimpleType,
        raw: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        self.validate_simple_inner(st, None, raw, context)
    }

    pub(super) fn validate_simple_cached(
        &self,
        st: &Arc<SimpleType>,
        raw: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        self.validate_simple_inner(st, Some(Arc::as_ptr(st) as usize), raw, context)
    }

    fn notation_declared(&self, value: &str, context: Option<NodeRef<'_, N>>) -> bool {
        let namespaces = self.schema_namespaces.borrow();
        if namespaces.is_none() && context.is_none() {
            self.schema.notations.contains(local_of(value))
        } else {
            qname_parts(value, context, self.doc, namespaces.as_ref()).is_some_and(|(ns, local)| {
                self.schema
                    .notations_ns
                    .contains(ExpandedKey::new(Some(ns), local).as_str())
            })
        }
    }

    fn validate_simple_inner(
        &self,
        st: &SimpleType,
        cache_key: Option<usize>,
        raw: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        #[cfg(test)]
        SIMPLE_VALIDATIONS.with(|count| count.set(count.get() + 1));
        if self.resource_failed() {
            return Err("XSD validation resource limit exceeded".to_string());
        }
        let ws = effective_white_space(st);
        let value = apply_white_space(ws, raw);
        match &st.variety {
            SimpleVariety::Atomic(BuiltIn::Notation) => {
                validate_atomic_lexical(
                    BuiltIn::Notation,
                    &value,
                    context,
                    self.doc,
                    // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "This call is exclusively for BuiltIn::Notation, whose lexical and prefix checks are independent of the XSD version flag")]
                    self.schema.xsd11,
                    self.schema_namespaces.borrow().as_ref(),
                )?;
                // A NOTATION value is a QName that must denote a *declared* notation by expanded name
                // (namespace + local), not just local name — so a value in a namespace with no such
                // notation (e.g. `xml:bar`) does not match (XSTS Override/over015). Without a node
                // context (a default value with no owner) fall back to the local-name set.
                if !self.notation_declared(&value, context) {
                    return Err(format!(
                        "NOTATION value {value:?} is not a declared notation"
                    ));
                }
                self.check_atomic_enumeration(
                    cache_key,
                    BuiltIn::Notation,
                    &st.facets,
                    &value,
                    context,
                )?;
                self.check_after_enumeration(BuiltIn::Notation, &st.facets, &value)?;
                self.check_atomic_assertions(&st.facets, context, value)
            }
            SimpleVariety::Atomic(base) => {
                validate_atomic_lexical(
                    *base,
                    &value,
                    context,
                    self.doc,
                    self.schema.xsd11,
                    self.schema_namespaces.borrow().as_ref(),
                )?;
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Disabling this empty-facet optimization invokes the complete atomic checks, whose absent facets all succeed without work charges")]
                st.facets.enumeration.is_empty()
                    && st.facets.assertions.is_empty()
                    && (
                        // #[gamma::skip(call_result.default, call.replace_with_default, tag = "equivalent", reason = "False only disables the empty-facet shortcut; complete atomic validation of the same absent facets succeeds identically")]
                        lacks_post_enumeration_facets(&st.facets)
                    )
                {
                    return Ok(());
                }
                self.check_atomic_enumeration(cache_key, *base, &st.facets, &value, context)?;
                self.check_after_enumeration(*base, &st.facets, &value)?;
                self.check_atomic_assertions(&st.facets, context, value)
            }
            SimpleVariety::List(item) => {
                self.validate_list_inner(&st.facets, item, cache_key, &value, context)
            }
            SimpleVariety::Union(members) => {
                let Some(first) = members
                    .iter()
                    .position(|member| self.union_member_matches(member, &value, context))
                else {
                    return Err(format!(
                        "{value:?} is not valid against any member of the union"
                    ));
                };
                self.check_union_enumeration(
                    cache_key, members, first, &st.facets, &value, context,
                )?;
                self.check_patterns(&st.facets, &value)?;
                // A union's assertions bind `$value` to the (single) member value (XSD 1.1
                // §3.13.4.2; XSTS saxonData/Assert/assert-simple006).
                self.check_atomic_assertions(&st.facets, context, value)
            }
        }
    }

    /// [`validate_atomic_after_enumeration`] with patterns and range checks charged to the
    /// validation work allowance. Every caller shares this one instance, so the facet helpers stay
    /// inlined.
    fn check_after_enumeration(
        &self,
        base: BuiltIn,
        facets: &Facets,
        value: &str,
    ) -> Result<(), String> {
        validate_atomic_after_enumeration_with_range(
            base,
            facets,
            value,
            |facets, value| self.check_patterns(facets, value),
            |base, value, facets| self.check_range_charged(base, value, facets),
        )
    }

    fn check_range_charged(
        &self,
        base: BuiltIn,
        value: &str,
        facets: &Facets,
    ) -> Result<(), String> {
        let mut work = self.validation_work.get();
        let result = check_range_with_work(base, value, facets, &mut work);
        self.validation_work.set(work);
        result.map_err(|failure| match failure {
            RangeFailure::Violation(message) => message,
            RangeFailure::Exhausted => {
                self.record_xpath_failure(
                    &crate::Error::resource_limit(crate::Position::START)
                        .with_context(VALIDATION_WORK_LIMIT),
                );
                VALIDATION_WORK_LIMIT.into()
            }
        })
    }

    /// Check `value` against the `pattern` facets of `facets`, charging the matching steps to the
    /// validation work allowance. Exhaustion is recorded as a resource failure.
    #[inline]
    fn check_patterns(&self, facets: &Facets, value: &str) -> Result<(), String> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no pattern groups the fallback performs no matches or allocation, restores the same scratch, and leaves diagnostics and work charges unchanged.")]
        facets.patterns.is_empty() {
            return Ok(());
        }
        let mut work = self.validation_work.get();
        let result = check_patterns_with(
            facets,
            value,
            &mut self.regex_scratch.borrow_mut(),
            &mut work,
        );
        self.validation_work.set(work);
        result.map_err(|failure| match failure {
            PatternFailure::Mismatch(message) => message,
            PatternFailure::Exhausted => self.pattern_exhausted(work),
        })
    }

    /// Record a pattern match that ran out of steps, with `work` the allowance left after it.
    #[cold]
    fn pattern_exhausted(&self, work: u64) -> String {
        let context = if work == 0 {
            VALIDATION_WORK_LIMIT
        } else {
            PATTERN_STEP_LIMIT
        };
        self.record_xpath_failure(
            &crate::Error::resource_limit(crate::Position::START).with_context(context),
        );
        context.into()
    }

    fn validate_list_inner(
        &self,
        facets: &Facets,
        item: &SimpleRef,
        cache_key: Option<usize>,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        let item_type = self.resolve_simple(item);
        let saved_tokens = if facets.enumeration.is_empty() {
            None
        } else {
            let capacity =
                // #[gamma::skip(call.replace_with_default, call_result.default, tag="equivalent", reason="This pure bounded estimate only reserves token-vector capacity; extend still collects and validates the complete XML-whitespace token sequence.")]
                list_token_capacity(facets,
                    // #[gamma::skip(expr.increment, tag="equivalent", reason="A str length is at most isize::MAX, so this bounded capacity estimate safely admits one extra byte and still collects the identical token sequence.")]
                    value.len());
            let mut tokens = Vec::with_capacity(capacity);
            tokens.extend(split_xml_whitespace(value));
            Some(tokens)
        };
        let count = if let Some(tokens) = &saved_tokens {
            for &token in tokens {
                self.validate_simple_cached(&item_type, token, context)?;
            }
            tokens.len()
        } else {
            let mut count = 0;
            for token in split_xml_whitespace(value) {
                self.validate_simple_cached(&item_type, token, context)?;
                count += 1;
            }
            count
        };
        check_length(facets, count)?;
        if let Some(tokens) = &saved_tokens {
            self.check_list_enumeration_cached(
                cache_key,
                facets,
                &item_type,
                &tokens.iter().copied(),
                context,
            )?;
        }
        self.check_patterns(facets, value)?;
        // A list assertion receives the sequence of item values, not the unsplit text.
        if
        // #[gamma::skip(cond.always_true, tag="equivalent", reason="With no assertions the sequence binding is temporary and check_simple_assertions iterates an empty slice without charging work or changing a verdict.")]
        !facets.assertions.is_empty() {
            let mut items = Vec::with_capacity(count);
            items.extend(split_xml_whitespace(value).map(|token| Value::Str(token.to_string())));
            self.check_simple_assertions(facets, context, &Value::Seq(items))?;
        }
        Ok(())
    }

    fn check_atomic_assertions(
        &self,
        facets: &Facets,
        context: Option<NodeRef<'_, N>>,
        value: Cow<'_, str>,
    ) -> Result<(), String> {
        if facets.assertions.is_empty() {
            Ok(())
        } else {
            #[cfg(test)]
            if matches!(value, Cow::Borrowed(_)) {
                ATOMIC_ASSERTION_COPY_BYTES.with(|count| count.set(count.get() + value.len()));
            }
            self.check_simple_assertions(facets, context, &Value::Str(value.into_owned()))
        }
    }

    fn check_simple_assertions(
        &self,
        facets: &Facets,
        context: Option<NodeRef<'_, N>>,
        value_binding: &Value,
    ) -> Result<(), String> {
        let Some(node) = context else {
            return Ok(());
        };
        let mut base_context = None;
        for assertion in &facets.assertions {
            self.xpath_budget
                .charge_work(1)
                .and_then(|()| self.xpath_budget.charge_clone(value_binding))
                .map_err(|error| {
                    self.record_xpath_failure(&error);
                    format!("xs:assertion XPath failed: {error}")
                })?;
            let mut ctx = if facets.assertions.len() == 1 {
                self.xpath_context()
                    .with_shared_namespaces(&assertion.namespaces)
                    .with_variable("value", value_binding.clone())
            } else {
                let base = base_context.get_or_insert_with(|| {
                    #[cfg(test)]
                    SHARED_ASSERTION_BINDINGS.with(|count| count.set(count.get() + 1));
                    self.xpath_context()
                        .with_shared_variable("value", Arc::new(value_binding.clone()))
                });
                base.clone().with_shared_namespaces(&assertion.namespaces)
            };
            if let Some(ns) = &assertion.default_ns {
                // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="Simple assertions bind only atomic $value items and reject expressions that reference the absent focus. The evaluator's default element namespace is read only by element name tests; the default registry has no focus-free node-producing function from these atomic inputs, so no admitted assertion can observe it.")]
                ctx = ctx.with_default_element_namespace(ns);
            }
            let xp = self
                .compiled_xpath(&assertion.test)
                .ok_or_else(|| "invalid xs:assertion XPath".to_string())?;
            if xp.references_focus() {
                return Err("xs:assertion references the (absent) context item".to_string());
            }
            let result = xp.evaluate_with(node, &ctx).map_err(|e| {
                self.record_xpath_failure(&e);
                format!("xs:assertion XPath failed: {e}")
            })?;
            if !result.to_boolean() {
                return Err("xs:assertion test evaluated to false".to_string());
            }
        }
        Ok(())
    }

    fn check_atomic_enumeration(
        &self,
        cache_key: Option<usize>,
        base: BuiltIn,
        facets: &Facets,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        if facets.enumeration.is_empty() {
            return Ok(());
        }
        let Some(cache_key) =
            cache_key.filter(|_| !matches!(base, BuiltIn::QName | BuiltIn::Notation))
        else {
            return check_enumeration_atomic(
                base,
                facets,
                value,
                context,
                self.doc,
                self.schema_namespaces.borrow().as_ref(),
            );
        };
        let prepared = self.schema.preparation.atomic_enumerations.get(&cache_key);
        if let Some(keys) = prepared {
            let value = canonical_atomic(base, value, context, self.doc);
            return if keys.contains(value.as_ref()) {
                Ok(())
            } else {
                Err(format!("{value:?} is not one of the enumerated values"))
            };
        }
        let keys = self
            .atomic_enumeration_cache
            .borrow()
            .get(&cache_key)
            .cloned();
        let keys = keys.unwrap_or_else(|| {
            let ws = facets
                .white_space
                .unwrap_or_else(|| builtin_white_space(base));
            let keys = facets
                .enumeration
                .iter()
                .map(|entry| {
                    let normalized = apply_white_space(ws, entry);
                    canonical_atomic(base, &normalized, context, self.doc).into_owned()
                })
                .collect();
            let cached = Rc::new(keys);
            self.atomic_enumeration_cache
                .borrow_mut()
                .insert(cache_key, Rc::clone(&cached));
            cached
        });
        let value = canonical_atomic(base, value, context, self.doc);
        if keys.contains(value.as_ref()) {
            Ok(())
        } else {
            Err(format!("{value:?} is not one of the enumerated values"))
        }
    }

    /// A list `enumeration` value matches when the two lists have the same number of items and
    /// every item is equal *in the item type's value space*.
    ///
    /// A lexical comparison of the whole list would wrongly separate `1 2 3` from `01 +2 3` (the
    /// same `xs:integer` list value) and from `1&#x9;2  3`.
    #[cfg(test)]
    pub(super) fn check_list_enumeration(
        &self,
        facets: &Facets,
        item_type: &SimpleType,
        tokens: &[&str],
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        self.check_list_enumeration_cached(
            None,
            facets,
            item_type,
            &tokens.iter().copied(),
            context,
        )
    }

    fn check_list_enumeration_cached<'t>(
        &self,
        cache_key: Option<usize>,
        facets: &Facets,
        item_type: &SimpleType,
        tokens: &(impl Iterator<Item = &'t str> + Clone),
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        let error = || {
            let (items, bytes) = tokens.clone().fold(
                (
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Item count only reserves diagnostic-string capacity; the following independent enumerate emits the same complete lexical spelling")]
                    0usize,
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Byte count only reserves diagnostic-string capacity; the following independent enumerate emits the same complete lexical spelling")]
                    0usize,
                ),
                |(items, bytes), token| {
                    (
                        // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "The item count only estimates diagnostic capacity; actual spaces are written by the independent token enumeration")]
                        items + 1,
                        bytes + token.len(),
                    )
                },
            );
            let mut lexical = String::with_capacity(bytes + items.saturating_sub(1));
            #[cfg(test)]
            LIST_DIAGNOSTIC_CAPACITY.with(|capacity| capacity.set(lexical.capacity()));
            for (index, token) in tokens.clone().enumerate() {
                if index != 0 {
                    lexical.push(' ');
                }
                lexical.push_str(token);
            }
            format!("{lexical:?} is not one of the enumerated values")
        };
        let key = |key: &mut String, toks: &mut dyn Iterator<Item = &str>| {
            key.clear();
            for tok in toks {
                self.push_canonical_item(key, item_type, tok, context);
            }
        };
        let mut want = String::with_capacity(LIST_KEY_CAPACITY);
        key(&mut want, &mut tokens.clone());
        if let Some(keys) =
            cache_key.and_then(|key| self.schema.preparation.list_enumerations.get(&key))
        {
            return if keys.contains(&want) {
                Ok(())
            } else {
                Err(error())
            };
        }
        if let Some(keys) =
            cache_key.and_then(|key| self.list_enumeration_cache.borrow().get(&key).cloned())
        {
            return if keys.contains(&want) {
                Ok(())
            } else {
                Err(error())
            };
        }
        if let Some(cache_key) =
            cache_key.filter(|_| !self.simple_type_is_namespace_sensitive(item_type, 0))
        {
            let keys = self.list_enumeration_keys(facets, item_type, context);
            if !self.resource_failed() {
                let cached = Rc::new(keys);
                self.list_enumeration_cache
                    .borrow_mut()
                    .insert(cache_key, Rc::clone(&cached));
                if cached.contains(&want) {
                    return Ok(());
                }
            } else if keys.contains(&want) {
                return Ok(());
            }
        } else {
            let mut candidate = String::with_capacity(
                // #[gamma::skip(iter.max_to_min, tag="equivalent", reason="The comparison key is a temporary growable String; using the smaller initial reservation still writes and compares the complete identical canonical sequence.")]
                want.len().max(
                    // #[gamma::skip(expr.increment, expr.decrement, tag="equivalent", reason="Only the bounded initial reservation for a temporary comparison key changes; String growth preserves every canonical token.")]
                    LIST_KEY_CAPACITY,
                ),
            );
            for e in &facets.enumeration {
                let _scope = NamespaceContextGuard::new(&self.schema_namespaces, &e.namespaces);
                if split_xml_whitespace(e)
                    .any(|tok| self.validate_simple(item_type, tok, context).is_err())
                {
                    continue;
                }
                key(&mut candidate, &mut split_xml_whitespace(e));
                if candidate == want {
                    return Ok(());
                }
            }
        }
        Err(error())
    }

    pub(super) fn list_enumeration_keys(
        &self,
        facets: &Facets,
        item_type: &SimpleType,
        context: Option<NodeRef<'_, N>>,
    ) -> ListEnumerationKeys {
        let mut keys = ListEnumerationKeys::default();
        let mut key = String::with_capacity(LIST_KEY_CAPACITY);
        for entry in &facets.enumeration {
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            if self.resource_failed() {
                // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "resource_failed() is sticky for the checker lifetime; continuing immediately skips every remaining entry with no side effects and seals the identical key set.")]
                break;
            }
            let _scope = NamespaceContextGuard::new(&self.schema_namespaces, &entry.namespaces);
            key.clear();
            let mut saw_token = false;
            for token in split_xml_whitespace(entry) {
                saw_token = true;
                if let Err(error) = self.xpath_budget.charge_work(1) {
                    self.record_xpath_failure(&error);
                    return keys.seal();
                }
                self.push_canonical_item(&mut key, item_type, token, context);
                if self.resource_failed() {
                    return keys.seal();
                }
            }
            if !saw_token && let Err(error) = self.xpath_budget.charge_work(1) {
                self.record_xpath_failure(&error);
                return keys.seal();
            }
            keys.push_key(&key);
        }
        keys.seal()
    }

    /// Append the value-space key of a single list item to `key`, used to compare list
    /// `enumeration` values.
    fn push_canonical_item(
        &self,
        key: &mut String,
        item_type: &SimpleType,
        tok: &str,
        context: Option<NodeRef<'_, N>>,
    ) {
        let mut selected: Option<Arc<SimpleType>> = None;
        loop {
            let item_type = selected.as_deref().unwrap_or(item_type);
            match &item_type.variety {
                // A QName item writes its key in place rather than through a separate String.
                SimpleVariety::Atomic(BuiltIn::QName | BuiltIn::Notation) => {
                    let namespaces = self.schema_namespaces.borrow();
                    let (ns, local) = qname_parts(tok, context, self.doc, namespaces.as_ref())
                        .expect(
                            "every item is first validated as a QName in this namespace context",
                        );
                    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "default_after preserves all buffer writes and replaces only the unit return value with unit.")]
                    push_qname_key(key, ns, local);
                    ListEnumerationKeys::end_item(key);
                    return;
                }
                SimpleVariety::Atomic(base) => {
                    ListEnumerationKeys::push_item(
                        key,
                        &canonical_atomic(*base, tok, context, self.doc),
                    );
                    return;
                }
                // A union item takes the canonical form of the first member it is valid against;
                // any other item keeps its lexical form.
                variety => {
                    if let SimpleVariety::Union(members) = variety
                        && let Some(m) = members
                            .iter()
                            .find(|m| self.union_member_matches(m, tok, context))
                    {
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Union selection must advance to the selected member.")]
                        selected =
                        // #[gamma::skip(assign_value.default, tag = "timeout", reason = "Discarding the selected member repeats the same union indefinitely.")]
                        {
                            // #[gamma::skip(option.some_to_none, tag = "timeout", reason = "Discarding the selected member repeats the same union indefinitely.")]
                            Some(self.resolve_simple(m))
                        };
                    } else {
                        ListEnumerationKeys::push_item(key, tok);
                        return;
                    }
                }
            }
        }
    }

    /// Whether `value` is valid against union member `member`, memoized by
    /// `(member identity, context, value)` after a short warm-up.
    ///
    /// A union whose members are themselves unions forms a DAG, and re-validating the same
    /// `(member, value)` pair once per path through it is exponential in the nesting depth — 22
    /// levels of a two-member union took 23 s from a 10-byte instance. The memo (together with the
    /// short-circuiting `any` at the call site) makes the work linear in the number of distinct
    /// member types instead.
    pub(super) fn union_member_matches(
        &self,
        member: &SimpleRef,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> bool {
        self.union_member_match(member, value, context).is_some()
    }

    pub(super) fn union_member_match(
        &self,
        member: &SimpleRef,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Option<Arc<SimpleType>> {
        if self.resource_failed() {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
            None;
        }
        let _memo_scope = UnionMemo::scope(&self.union_cache);
        let mt = self.resolve_simple(member);
        let (handle, namespaces) = if self.union_member_needs_context(&mt, 0) {
            (
                context.map(NodeRef::handle),
                self.schema_namespaces.borrow().clone(),
            )
        } else {
            (None, None)
        };
        let recorded = self.union_cache.borrow_mut().records();
        if recorded
            && let Some(hit) =
                self.union_cache
                    .borrow()
                    .get(member, handle, value, namespaces.as_ref())
        {
            return hit.then_some(mt);
        }
        #[cfg(test)]
        UNION_MEMBER_CHECKS.with(|checks| checks.set(checks.get().saturating_add(1)));
        let ok = match &mt.variety {
            // A union without enumeration, pattern, or assertion facets accepts exactly what one of
            // its members accepts, so skip formatting a rejection message nobody reads.
            SimpleVariety::Union(members)
                if mt.facets.enumeration.is_empty()
                    && mt.facets.patterns.is_empty()
                    && mt.facets.assertions.is_empty() =>
            {
                let value = apply_white_space(effective_white_space(&mt), value);
                members
                    .iter()
                    .any(|member| self.union_member_matches(member, &value, context))
            }
            _ => self.validate_simple_cached(&mt, value, context).is_ok(),
        };
        if
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "Disabling successful union memoization caused exponential repeated member checks in the campaign.")]
        recorded && !self.resource_failed() {
            self.union_cache
                .borrow_mut()
                .insert(member, handle, value, ok, namespaces.as_ref());
        }
        ok.then_some(mt)
    }

    fn union_member_needs_context(&self, st: &Arc<SimpleType>, depth: u32) -> bool {
        let key = Arc::as_ptr(st).addr();
        if let Some((_, needs_context)) = self.union_context_cache.borrow().get(&key) {
            return *needs_context;
        }
        if depth >= 32 {
            return true;
        }
        let needs_context = !st.facets.assertions.is_empty()
            || match &st.variety {
                SimpleVariety::Atomic(base) => matches!(base, BuiltIn::QName | BuiltIn::Notation),
                SimpleVariety::List(member) => {
                    self.union_member_needs_context(&self.resolve_simple(member), depth + 1)
                }
                SimpleVariety::Union(members) => members.iter().any(|member| {
                    self.union_member_needs_context(&self.resolve_simple(member), depth + 1)
                }),
            };
        // Retain the type so another allocation cannot reuse its memoized address.
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Removing context memoization caused repeated union-DAG expansion in the campaign.")]
        self.union_context_cache
            .borrow_mut()
            .insert(key, (Arc::clone(st), needs_context));
        needs_context
    }

    /// Check `value` against the union's enumeration. `first` is the first member that accepts
    /// `value`, so the members before it reject it and only the later ones need a check.
    fn check_union_enumeration(
        &self,
        cache_key: Option<usize>,
        members: &[SimpleRef],
        first: usize,
        facets: &Facets,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        if facets.enumeration.is_empty() {
            return Ok(());
        }
        if let Some(keys) =
            cache_key.and_then(|key| self.schema.preparation.union_enumerations.get(&key))
        {
            return self.check_union_enumeration_keys(members, keys, first, value, context);
        }
        if let Some(keys) =
            cache_key.and_then(|key| self.union_enumeration_cache.borrow().get(&key).cloned())
        {
            return self.check_union_enumeration_keys(members, &keys, first, value, context);
        }
        let mut ns_memo = BTreeMap::new();
        let namespace_sensitive = members.iter().any(|member| {
            self.simple_type_is_namespace_sensitive_memo(
                &self.resolve_simple(member),
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Starting this conservative namespace classification one level earlier can only disable a context-free cache; the uncached comparison preserves every namespace-bound result")]
                0,
                &mut ns_memo,
            )
        });
        if let Some(cache_key) = cache_key.filter(|_| !namespace_sensitive) {
            let member_keys = self.union_enumeration_keys(members, facets, context);
            let cached = Rc::new(member_keys);
            if !self.resource_failed() {
                self.union_enumeration_cache
                    .borrow_mut()
                    .insert(cache_key, Rc::clone(&cached));
            }
            return self.check_union_enumeration_keys(members, &cached, first, value, context);
        }
        for (index, member) in members.iter().enumerate().skip(first) {
            let mt = self.resolve_simple(member);
            if index != first && self.validate_simple_cached(&mt, value, context).is_err() {
                continue;
            }
            if let Some(want) = self.enumeration_value_key(&mt, value, context)
                && facets.enumeration.iter().any(|e| {
                    let _scope = NamespaceContextGuard::new(&self.schema_namespaces, &e.namespaces);
                    self.validate_simple_cached(&mt, e, context).is_ok()
                        && self.enumeration_value_key(&mt, e, context).as_ref() == Some(&want)
                })
            {
                return Ok(());
            }
        }
        Err(format!("{value:?} is not one of the enumerated values"))
    }

    pub(super) fn union_enumeration_keys(
        &self,
        members: &[SimpleRef],
        facets: &Facets,
        context: Option<NodeRef<'_, N>>,
    ) -> Vec<EnumerationKeys> {
        let mut result = Vec::with_capacity(members.len());
        for member in members {
            if self.resource_failed() {
                // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "resource_failed() is sticky for the checker lifetime; continuing immediately skips every remaining member with no side effects and returns the identical result vector.")]
                break;
            }
            let member_type = self.resolve_simple(member);
            let mut member_keys = Vec::new();
            for entry in &facets.enumeration {
                if let Err(error) = self.xpath_budget.charge_work(1) {
                    self.record_xpath_failure(&error);
                    // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "XSD configures only operation_work_remaining (now 0) and record_xpath_failure sets sticky resource_failed(); continuing repeats the 0-budget Err idempotently, and falling through immediately returns false from union_member_matches and breaks at the resource_failed check below.")]
                    break;
                }
                let _scope = NamespaceContextGuard::new(&self.schema_namespaces, &entry.namespaces);
                if self.union_member_matches(member, entry, context)
                    && let Some(key) = self.enumeration_value_key(&member_type, entry, context)
                {
                    member_keys.push(key);
                }
                if self.resource_failed() {
                    // #[gamma::skip(loop.delete_break, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    break;
                }
            }
            result.push(member_keys.into_iter().collect());
        }
        result
    }

    /// Like [`Self::check_union_enumeration`], with the enumeration keys of each member.
    fn check_union_enumeration_keys(
        &self,
        members: &[SimpleRef],
        keys: &[EnumerationKeys],
        first: usize,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Result<(), String> {
        for (index, (member, entries)) in members.iter().zip(keys).enumerate().skip(first) {
            if index != first && !self.union_member_matches(member, value, context) {
                continue;
            }
            let member_type = self.resolve_simple(member);
            let value_key = self.enumeration_value_key(&member_type, value, context);
            if value_key.is_some_and(|key| entries.contains(&key)) {
                return Ok(());
            }
        }
        Err(format!("{value:?} is not one of the enumerated values"))
    }

    pub(super) fn enumeration_is_context_free(
        &self,
        st: &SimpleType,
        depth: u32,
        memo: &mut BTreeMap<(usize, u32), bool>,
    ) -> bool {
        if depth >= 32 {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        let key = (ptr::from_ref(st) as usize, depth);
        if let Some(&eligible) = memo.get(&key) {
            return eligible;
        }
        let eligible = st.id_kind == super::IdKind::None
            && st.facets.assertions.is_empty()
            && match &st.variety {
                SimpleVariety::Atomic(base) => !matches!(base, BuiltIn::QName | BuiltIn::Notation),
                SimpleVariety::List(item) => {
                    self.enumeration_is_context_free(&self.resolve_simple(item), depth + 1, memo)
                }
                SimpleVariety::Union(members) => members.iter().all(|member| {
                    self.enumeration_is_context_free(&self.resolve_simple(member), depth + 1, memo)
                }),
            };
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Eligibility is a pure depth-keyed graph predicate; the same immutable type and depth recompute the same bool. This memo has no work-budget charge or published diagnostics and is discarded after preparation.")]
        memo.insert(key, eligible);
        eligible
    }

    fn enumeration_value_key(
        &self,
        st: &SimpleType,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> Option<String> {
        let value = apply_white_space(effective_white_space(st), value);
        let mut selected: Option<Arc<SimpleType>> = None;
        loop {
            let st = selected.as_deref().unwrap_or(st);
            match &st.variety {
                SimpleVariety::Atomic(base) => {
                    return Some(
                        canonical_atomic_in_namespaces(
                            *base,
                            &value,
                            context,
                            self.doc,
                            self.schema_namespaces.borrow().as_ref(),
                        )
                        .into_owned(),
                    );
                }
                SimpleVariety::List(item) => {
                    let item = self.resolve_simple(item);
                    let mut key = String::with_capacity(value.len());
                    for token in split_xml_whitespace(&value) {
                        self.push_canonical_item(&mut key, &item, token, context);
                    }
                    return Some(key);
                }
                SimpleVariety::Union(members) => {
                    let member = members
                        .iter()
                        .find(|member| self.union_member_matches(member, &value, context))?;
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Union selection must advance to the selected member.")]
                    selected =
                    // #[gamma::skip(assign_value.default, tag = "timeout", reason = "Discarding the selected member repeats the same union indefinitely.")]
                    {
                        // #[gamma::skip(option.some_to_none, tag = "timeout", reason = "Discarding the selected member repeats the same union indefinitely.")]
                        Some(self.resolve_simple(member))
                    };
                }
            }
        }
    }

    fn simple_type_is_namespace_sensitive(&self, st: &SimpleType, depth: u32) -> bool {
        let mut memo = BTreeMap::new();
        self.simple_type_is_namespace_sensitive_memo(st, depth, &mut memo)
    }

    fn simple_type_is_namespace_sensitive_memo(
        &self,
        st: &SimpleType,
        depth: u32,
        memo: &mut BTreeMap<(usize, u32), bool>,
    ) -> bool {
        if depth >= 32 {
            return true;
        }
        let children: &[SimpleRef] = match &st.variety {
            SimpleVariety::Atomic(base) => {
                return matches!(base, BuiltIn::QName | BuiltIn::Notation);
            }
            SimpleVariety::List(item) => core::slice::from_ref(item),
            SimpleVariety::Union(members) => members,
        };
        let key = (ptr::from_ref(st) as usize, depth);
        if let Some(&sensitive) = memo.get(&key) {
            return sensitive;
        }
        if let Err(error) = self.xpath_budget.charge_work(1) {
            self.record_xpath_failure(&error);
            return true;
        }
        let sensitive = children.iter().any(|child| {
            self.simple_type_is_namespace_sensitive_memo(
                &self.resolve_simple(child),
                depth + 1,
                memo,
            )
        });
        memo.insert(key, sensitive);
        sensitive
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::similar_names, clippy::unwrap_used, reason = "test code")]
    #![expect(
        clippy::default_trait_access,
        clippy::assertions_on_result_states,
        reason = "facet regressions assert exact acceptance boundaries"
    )]
    use super::*;
    use crate::dom::ReadOnlyDocument;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::validate::schema::Schema;
    use crate::{Error, Position};
    #[test]
    fn empty_enumeration_skips_namespace_sensitivity_work_charge() {
        let document = Document::new().expect("document");
        let schema = crate::xsd::validate::schema::Schema::new();
        let mut checker = Checker::new(&schema, &document);
        checker.xpath_budget = crate::xpath::MaterializationBudget::new(0);
        let list_type = SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::new(
                SimpleType::atomic(BuiltIn::QName),
            )))),
            facets: Facets::default(),
            id_kind: crate::xsd::validate::model::IdKind::None,
            base: None,
        };
        assert!(checker.check_enumeration_namespaces(&list_type).is_ok());
        assert!(!checker.resource_failed());
    }

    #[test]
    fn zero_dec11_tiny_negative_decimals_align_absolute_digits_not_signs() {
        let large = format!("-0.{}9", "0".repeat(199));
        let small = format!("-0.{}1", "0".repeat(399));
        assert_eq!(compare_decimal(&large, &small), Ordering::Less);
        assert_eq!(compare_decimal(&small, &large), Ordering::Greater);
        let same = format!("{large}{}", "0".repeat(200));
        assert_eq!(compare_decimal(&large, &same), Ordering::Equal);
    }

    #[test]
    fn zero_dec11_recurring_months_and_days_use_calendar_not_decimal_fallbacks() {
        assert_eq!(
            compare_calendar(BuiltIn::GMonth, "--02", "--10"),
            Ordering::Less
        );
        assert_eq!(
            compare_calendar(BuiltIn::GDay, "---02", "---10"),
            Ordering::Less
        );
        assert_eq!(
            compare_calendar(BuiltIn::GMonthDay, "--02-28", "--10-01"),
            Ordering::Less
        );
    }

    #[test]
    fn zero_dec11_deep_context_free_list_items_share_their_enumeration_keys() {
        let document = Document::new().expect("document");
        let schema = crate::xsd::validate::schema::Schema::new();
        let checker = Checker::new(&schema, &document);
        let mut item = SimpleType::atomic(BuiltIn::Int);
        for _ in 0..31 {
            let mut wrapper = SimpleType::atomic(BuiltIn::String);
            wrapper.variety = SimpleVariety::Union(vec![SimpleRef::Inline(Arc::new(item))]);
            item = wrapper;
        }
        let facets = Facets {
            enumeration: vec!["1 2".into()],
            ..Facets::default()
        };
        let key = ptr::from_ref(&facets).addr();
        let tokens = ["01", "2"];
        assert!(checker.check_list_enumeration_cached(
            Some(key), &facets, &item, &tokens.into_iter(), None,
        ).is_ok());
        let first = checker
            .list_enumeration_cache
            .borrow()
            .get(&key)
            .cloned()
            .expect("context-free keys retained");
        assert!(checker.check_list_enumeration_cached(
            Some(key), &facets, &item, &tokens.into_iter(), None,
        ).is_ok());
        assert!(Rc::ptr_eq(
            &first,
            checker
                .list_enumeration_cache
                .borrow()
                .get(&key)
                .expect("same keys")
        ));
    }
    use crate::dom::ReadOnlyDocument as Document;
    use alloc::boxed::Box;
    use alloc::vec;

    #[test]
    fn dec10_late_shared_work_allowance_also_bounds_simple_assertion_xpath() {
        let schema = crate::xsd::validate::schema::Schema::new();
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .expect("instance");
        let work = Arc::new(crate::U64Cell::new(1));
        let checker = Checker::new(&schema, &document).with_validation_work(Arc::clone(&work));
        let mut simple = SimpleType::atomic(BuiltIn::String);
        simple
            .facets
            .assertions
            .push(crate::xsd::validate::model::Assertion {
                test: "$value = 'allowed'".into(),
                namespaces: Arc::default(),
                default_ns: None,
            });
        let error = checker
            .validate_simple(
                &simple,
                "allowed",
                Some(document.document_element().expect("root").as_node()),
            )
            .expect_err("the XPath binding must share the supplied one-unit budget");
        assert!(error.contains("work limit"), "{error}");
        assert_eq!(work.get(), 0);
    }

    #[test]
    fn dec10_late_list_keys_do_not_skip_union_member_assertions_when_context_is_present() {
        let schema = crate::xsd::validate::schema::Schema::new();
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .expect("instance");
        let checker = Checker::new(&schema, &document);
        let mut integer = SimpleType::atomic(BuiltIn::Int);
        integer
            .facets
            .assertions
            .push(crate::xsd::validate::model::Assertion {
                test: "false()".into(),
                namespaces: Arc::default(),
                default_ns: None,
            });
        let item = SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Inline(Arc::new(integer)),
                SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String))),
            ]),
            ..SimpleType::atomic(BuiltIn::String)
        };
        let facets = Facets {
            enumeration: vec!["01".into()],
            ..Facets::default()
        };
        let keys = checker.list_enumeration_keys(
            &facets,
            &item,
            Some(document.document_element().expect("root").as_node()),
        );
        assert!(keys.contains("01\0"));
        assert!(!keys.contains("1\0"));
    }

    #[test]
    fn dec10_late_negative_decimals_compare_absolute_digits_above_rescale_limit() {
        let near = format!("-1.{}1", "0".repeat(128));
        let far = format!("-2.{}1", "0".repeat(128));
        assert_eq!(compare_decimal(&near, "-1"), Ordering::Less);
        assert_eq!(compare_decimal("-1", &near), Ordering::Greater);
        assert_eq!(compare_decimal(&far, "-1"), Ordering::Less);
        assert_eq!(compare_decimal("-1", &far), Ordering::Greater);
        let mut facets = Facets {
            min_inclusive: Some("-1".into()),
            ..Facets::default()
        };
        facets.prepare_bounds();
        assert!(check_range(BuiltIn::Decimal, &near, &facets).is_err());
        assert!(check_range(BuiltIn::Decimal, "-1", &facets).is_ok());
    }

    #[test]
    fn dec10_late_list_enumeration_diagnostic_keeps_the_first_token_unprefixed() {
        let schema = crate::xsd::validate::schema::Schema::new();
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .expect("instance");
        let checker = Checker::new(&schema, &document);
        let facets = Facets {
            enumeration: vec!["1 2".into()],
            ..Facets::default()
        };
        let item = SimpleType::atomic(BuiltIn::Int);
        assert_eq!(
            checker.check_list_enumeration(&facets, &item, &["3", "4"], None),
            Err("\"3 4\" is not one of the enumerated values".into()),
        );
    }

    #[test]
    fn dec10_decimal_calendar_and_namespace_length_facets_keep_value_semantics() {
        let values = [
            "-10", "-0.5", "0", "0.0009", "0.001", "0.01", "0.1", "1", "10",
        ];
        for (i, a) in values.iter().enumerate() {
            for (j, b) in values.iter().enumerate() {
                assert_eq!(compare_decimal(a, b), i.cmp(&j), "{a} versus {b}");
            }
        }
        let huge = "99999999999999999999999999999999999999999";
        assert_eq!(
            compare_calendar_partial(BuiltIn::GYear, huge, &format!("{huge}Z")),
            None
        );
        assert_eq!(
            compare_calendar_partial(
                BuiltIn::GYearMonth,
                &format!("{huge}-02"),
                &format!("{huge}-01Z")
            ),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_calendar(
                BuiltIn::GYearMonth,
                &format!("{huge}-02"),
                &format!("{huge}-01Z")
            ),
            Ordering::Greater
        );
        assert_eq!(
            compare_calendar(
                BuiltIn::Date,
                &format!("{huge}-02-01"),
                &format!("{huge}-03-01")
            ),
            Ordering::Less
        );
        assert_eq!(
            compare_calendar(
                BuiltIn::Date,
                &format!("{huge}-03-01"),
                &format!("{huge}-02-01")
            ),
            Ordering::Greater
        );
        assert_eq!(
            compare_calendar(BuiltIn::GMonth, "--02--", "--01"),
            Ordering::Greater
        );
        assert_eq!(
            compare_calendar_partial(
                BuiltIn::Date,
                &format!("{huge}-02-01"),
                &format!("{huge}-03-01Z")
            ),
            Some(Ordering::Less)
        );
        let lengths = Facets {
            length: Some(1),
            ..Facets::default()
        };
        for base in [BuiltIn::QName, BuiltIn::Notation] {
            assert!(
                validate_atomic_after_enumeration(base, &lengths, "xml:lang", |_, _| Ok(()))
                    .is_ok()
            );
        }
        let digits = Facets {
            total_digits: Some(2),
            ..Facets::default()
        };
        assert!(
            validate_atomic_after_enumeration(BuiltIn::Integer, &digits, "123", |_, _| Ok(()))
                .is_err()
        );
        assert!(
            validate_atomic_after_enumeration(BuiltIn::Integer, &digits, "12", |_, _| Ok(()))
                .is_ok()
        );
        assert_eq!(parse_ymd(&format!("{huge}-01-01")), None);
        let mut range = Facets {
            min_inclusive: Some("0".into()),
            max_inclusive: Some("100".into()),
            min_exclusive: Some("10".into()),
            max_exclusive: Some("20".into()),
            ..Facets::default()
        };
        range.prepare_bounds();
        for value in ["11", "15", "19"] {
            assert!(check_range(BuiltIn::Int, value, &range).is_ok(), "{value}");
        }
        for value in ["10", "20"] {
            assert!(check_range(BuiltIn::Int, value, &range).is_err(), "{value}");
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "The shared checker fixture distinguishes list patterns, sequence assertions, context-sensitive union keys, and named value constraints."
    )]
    fn dec10_list_validation_retains_patterns_empty_enumerations_and_sequence_assertions() {
        let mut schema = crate::xsd::validate::schema::Schema::new();
        for name in ["anyType", "anySimpleType"] {
            let integer = Arc::new(SimpleType::atomic(BuiltIn::Int));
            schema
                .simple_types
                .insert(name.into(), Arc::clone(&integer));
            schema.simple_types_ns.insert(
                crate::xsd::validate::schema::expanded_key(None, name),
                integer,
            );
        }
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let context = NodeRef::new(
            &document,
            document.document_element_handle().unwrap().as_node(),
        );
        let checker = Checker::new(&schema, &document);
        let item = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Int)));
        let enumerated = Facets {
            enumeration: vec!["".into()],
            ..Facets::default()
        };
        assert!(
            checker
                .validate_list_inner(&enumerated, &item, None, "", Some(context))
                .is_ok()
        );
        let patterned = Facets {
            patterns: vec![vec![super::super::super::regex::Regex::compile(
                "[0-9] [0-9]",
            )]],
            ..Facets::default()
        };
        assert!(
            checker
                .validate_list_inner(&patterned, &item, None, "1 2", Some(context))
                .is_ok()
        );
        assert!(
            checker
                .validate_list_inner(&patterned, &item, None, "1", Some(context))
                .is_err()
        );
        let asserted = Facets {
            assertions: vec![crate::xsd::validate::model::Assertion {
                test: "$value = '2'".into(),
                namespaces: Arc::default(),
                default_ns: None,
            }],
            ..Facets::default()
        };
        checker
            .validate_list_inner(&asserted, &item, None, "1 2", Some(context))
            .expect("list sequence assertion");
        assert!(
            checker
                .validate_list_inner(&asserted, &item, None, "1 3", Some(context))
                .is_err()
        );
        let mut restricted_item = SimpleType::atomic(BuiltIn::Int);
        restricted_item
            .facets
            .assertions
            .push(crate::xsd::validate::model::Assertion {
                test: "$value != '01'".into(),
                namespaces: Arc::default(),
                default_ns: None,
            });
        let restricted = SimpleRef::Inline(Arc::new(restricted_item.clone()));
        let invalid_entry = Facets {
            enumeration: vec!["01 2".into()],
            ..Facets::default()
        };
        assert!(
            checker
                .validate_list_inner(&invalid_entry, &restricted, None, "1 2", Some(context))
                .is_err()
        );
        assert!(
            checker
                .validate_simple(&restricted_item, "01", Some(context))
                .is_err()
        );
        assert!(
            checker
                .validate_value_constraint(&restricted_item, "01", Some(context))
                .is_err()
        );
        let union_item = SimpleType {
            variety: SimpleVariety::Union(vec![
                restricted,
                SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String))),
            ]),
            facets: Facets::default(),
            id_kind: super::super::IdKind::None,
            base: None,
        };
        let union_item = SimpleRef::Inline(Arc::new(union_item));
        let lexical_enum = Facets {
            enumeration: vec!["01".into()],
            ..Facets::default()
        };
        assert!(
            checker
                .validate_list_inner(&lexical_enum, &union_item, None, "01", Some(context))
                .is_ok()
        );
        assert!(
            checker
                .validate_list_inner(&lexical_enum, &union_item, None, "1", Some(context))
                .is_err()
        );
        for name in ["anyType", "anySimpleType"] {
            assert!(
                checker
                    .validate_named_value_constraint(name, "1", Some(context))
                    .is_ok()
            );
            assert!(
                checker
                    .validate_named_value_constraint(name, "not-an-integer", Some(context))
                    .is_err()
            );
        }
    }

    #[test]
    fn latest_context_classification_distinguishes_each_depth_and_mixed_union() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &|_| None,
        )
        .unwrap();
        let doc = Document::new().unwrap();
        let checker = Checker::new(&schema, &doc);
        let scalar = Arc::new(SimpleType::atomic(BuiltIn::String));
        for depth in [0, 1, 30, 31, 32, 33] {
            *checker.union_context_cache.borrow_mut() = Default::default();
            assert_eq!(
                checker.union_member_needs_context(&scalar, depth),
                depth >= 32
            );
            assert_eq!(
                checker.enumeration_is_context_free(&scalar, depth, &mut BTreeMap::new()),
                depth < 32
            );
        }
        for layers in [31, 32] {
            let mut nested = Arc::clone(&scalar);
            for _ in 0..layers {
                let mut next = SimpleType::atomic(BuiltIn::String);
                next.variety = SimpleVariety::List(Box::new(SimpleRef::Inline(nested)));
                nested = Arc::new(next);
            }
            *checker.union_context_cache.borrow_mut() = Default::default();
            assert_eq!(checker.union_member_needs_context(&nested, 0), layers == 32);
        }
        let mut mixed = SimpleType::atomic(BuiltIn::String);
        mixed.variety = SimpleVariety::Union(vec![
            SimpleRef::Inline(Arc::clone(&scalar)),
            SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::QName))),
        ]);
        assert!(checker.union_member_needs_context(&Arc::new(mixed), 0));
        checker.pattern_exhausted(0);
        assert_eq!(
            checker.validate_simple_inner(&scalar, None, "ok", None),
            Err("XSD validation resource limit exceeded".to_string())
        );
    }

    #[test]
    fn latest_lexical_widening_never_rejects_string_lookalikes() {
        let doc = Document::new().unwrap();
        for value in ["+INF", "0000-01-01", "0000"] {
            assert!(
                validate_atomic_lexical(BuiltIn::String, value, None, &doc, false, None).is_ok()
            );
        }
    }

    #[test]
    fn latest_union_enumeration_respects_member_patterns_and_single_first_validation() {
        let schema = crate::xsd::validate::parse::compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="P"><xs:restriction base="xs:integer"><xs:pattern value="0*[0-9]+"/></xs:restriction></xs:simpleType><xs:simpleType name="N"><xs:restriction base="xs:integer"><xs:pattern value="0[0-9]"/></xs:restriction></xs:simpleType></xs:schema>"#, &|_| None).unwrap();
        let doc = Document::new().unwrap();
        let string = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String)));
        let integer = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Integer)));
        let checker = Checker::new(&schema, &doc);
        let facets = Facets {
            enumeration: vec!["01".into()],
            ..Facets::default()
        };
        let members = [
            string.clone(),
            SimpleRef::Inline(Arc::clone(&schema.simple_types["N"])),
        ];
        assert!(
            checker
                .check_union_enumeration(None, &members, 0, &facets, "1", None)
                .is_err()
        );
        let facets = Facets {
            enumeration: vec!["1".into()],
            ..Facets::default()
        };
        assert!(
            checker
                .check_union_enumeration(None, &[string, integer], 0, &facets, "01", None)
                .is_ok()
        );
        let patterned = &schema.simple_types["P"];
        let oracle = Checker::new(&schema, &doc);
        oracle.validation_work.set(1000);
        assert!(oracle.validate_simple_cached(patterned, "1", None).is_ok());
        let one_check_work = 1000 - oracle.validation_work.get();
        assert!(one_check_work > 0);
        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(one_check_work);
        assert!(
            checker
                .check_union_enumeration(
                    None,
                    &[SimpleRef::Inline(Arc::clone(patterned))],
                    0,
                    &facets,
                    "01",
                    None
                )
                .is_ok()
        );
        assert_eq!(checker.validation_work.get(), 0);
    }

    #[test]
    fn latest_assertion_admission_charges_one_before_reporting_absent_focus() {
        let schema = crate::xsd::validate::parse::compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="S"><xs:restriction base="xs:boolean"><xs:assertion test="count(.) = 1"/></xs:restriction></xs:simpleType></xs:schema>"#, &|_| None).unwrap();
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let node = NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        for work in [0, 1] {
            let checker = Checker::new(&schema, &doc);
            checker.validation_work.set(work);
            let error = checker
                .check_simple_assertions(
                    &schema.simple_types["S"].facets,
                    Some(node),
                    &Value::Bool(false),
                )
                .unwrap_err();
            if work == 0 {
                assert!(error.starts_with("xs:assertion XPath failed:"));
                assert!(checker.resource_failed());
            } else {
                assert_eq!(error, "xs:assertion references the (absent) context item");
                assert!(!checker.resource_failed());
            }
            assert_eq!(checker.validation_work.get(), 0);
        }
    }

    #[test]
    fn latest_scalar_boundaries_have_independent_exact_oracles() {
        assert_eq!(duration_partial_cmp("P1M", "P28D"), None);
        assert_eq!(duration_partial_cmp("P1M", "P31D"), None);
        assert_eq!(duration_partial_cmp("P28D", "P1M"), None);
        assert_eq!(duration_partial_cmp("P1M", "P27D"), Some(Ordering::Greater));
        assert_eq!(duration_partial_cmp("P1M", "P32D"), Some(Ordering::Less));
        assert_eq!(duration_partial_cmp("P1Y", "P365D"), None);
        assert_eq!(duration_partial_cmp("P1Y", "P366D"), None);
        assert_eq!(duration_partial_cmp("P400Y", "P146097D"), None);
        assert_eq!(
            duration_components_cmp(
                &IBig::from(i128::MAX),
                &IBig::from(0),
                "",
                &IBig::from(i128::MAX - 1),
                &IBig::from(0),
                "",
            ),
            Some(Ordering::Greater)
        );
        for (seconds, fraction, expected_seconds, expected_fraction) in [
            (0, "1", -1, "9"),
            (0, "01", -1, "99"),
            (2, "123", -3, "877"),
            (12, "909", -13, "091"),
        ] {
            let (whole, digits) = signed_duration_seconds(IBig::from(seconds), fraction, true);
            assert_eq!(whole, IBig::from(expected_seconds));
            assert_eq!(digits, expected_fraction);
        }
        let span = 50_400;
        for (left, left_zone, right, right_zone, expected) in [
            (0, None, span, Some(0), None),
            (0, None, span + 1, Some(0), Some(Ordering::Less)),
            (0, None, -span, Some(0), None),
            (0, None, -span - 1, Some(0), Some(Ordering::Greater)),
            (span, Some(0), 0, None, None),
            (span + 1, Some(0), 0, None, Some(Ordering::Greater)),
            (-span - 1, Some(0), 0, None, Some(Ordering::Less)),
            (0, Some(0), 0, Some(0), None),
            (0, Some(0), 1, Some(0), Some(Ordering::Less)),
            (0, None, 2 * span, None, None),
            (0, None, 2 * span + 1, None, Some(Ordering::Less)),
        ] {
            assert_eq!(
                compare_calendar_uncertainty(
                    (&IBig::from(left), ""),
                    left_zone,
                    (&IBig::from(right), ""),
                    right_zone,
                ),
                expected,
                "{left}/{left_zone:?}, {right}/{right_zone:?}"
            );
        }
        for lexical in [
            "2000",
            "2000-01",
            "2000-x-01",
            "2000-01-x",
            "2000-01-01Tx:00:00",
            "2000-01-01T00",
            "2000-01-01T00:x:00",
            "2000-01-01T00:00",
            "2000-01-01T00:00:x",
            "2000-01-01T00:00:00.x",
        ] {
            assert!(
                calendar_instant(BuiltIn::DateTime, lexical).is_none(),
                "{lexical}"
            );
        }
        assert_eq!(
            calendar_instant(BuiltIn::Date, "-0001-01-01"),
            Some((IBig::from(-62_198_755_200_i128), ""))
        );
        for (base, invalid, valid) in [
            (BuiltIn::GYear, "bad", "1972"),
            (BuiltIn::GYearMonth, "1972", "1972-01"),
            (BuiltIn::GMonthDay, "--02-x", "--02-29"),
            (BuiltIn::GDay, "---x", "---31"),
        ] {
            assert!(gregorian_value(base, invalid).is_none(), "{invalid}");
            assert_eq!(
                gregorian_value(base, valid),
                gregorian_value(base, &format!("{valid}Z"))
            );
        }
        let all_zero = "0".repeat(39);
        let parsed = BigDecimal::parse(&all_zero).unwrap();
        assert_eq!(parsed, BigDecimal::zero());
        let digits = Facets {
            total_digits: Some(1),
            fraction_digits: Some(1),
            ..Facets::default()
        };
        for lexical in ["+12", "-12", "+1.23", "-1.23"] {
            assert!(check_digit_counts(&digits, lexical).is_err(), "{lexical}");
        }
        assert!(!is_already_collapsed("\t"));
        assert!(!is_already_collapsed("a  b"));
    }

    #[test]
    fn mutation_scalar_parsers_preserve_errors_fields_and_arbitrary_precision() {
        for lexical in ["1.x", ".x", "x.1"] {
            assert!(BigDecimal::parse(lexical).is_none(), "{lexical}");
        }
        for lexical in [
            "99999999999999999999999999999999999999",
            "999999999999999999999999999999999999999",
            "99999999999999999999.999999999999999999",
        ] {
            let parsed = BigDecimal::parse(lexical).unwrap();
            assert_eq!(
                parsed.cmp(&BigDecimal::parse("0").unwrap()),
                Ordering::Greater
            );
            assert_eq!(
                parsed.cmp(&BigDecimal::parse(&format!("{lexical}0")).unwrap()),
                if lexical.contains('.') {
                    Ordering::Equal
                } else {
                    Ordering::Less
                }
            );
        }
        assert!(duration_value("not-a-duration").is_none());
        let (months, seconds, fraction, negative) = duration_value("P2Y3M4DT5H6M7.890S").unwrap();
        assert_eq!(months, IBig::from(27));
        assert_eq!(seconds, IBig::from(363_967));
        assert_eq!(fraction, "89");
        assert!(!negative);
        for lexical in ["x:00:00", "12:x:00", "12", "12:30"] {
            assert!(
                calendar_instant(BuiltIn::Time, lexical).is_none(),
                "{lexical}"
            );
        }
        for (lexical, seconds, fraction) in [
            ("24:00:00", 0, ""),
            ("24:00:01", 86401, ""),
            ("24:01:00", 86460, ""),
            ("24:00:00.1", 86400, "1"),
        ] {
            assert_eq!(
                calendar_instant(BuiltIn::Time, lexical),
                Some((IBig::from(seconds), fraction))
            );
        }
        assert_eq!(days_from_civil(-1, 3, 1) - days_from_civil(-2, 3, 1), 365);
        assert_eq!(days_from_civil(0, 3, 1) - days_from_civil(-1, 3, 1), 366);
        assert_eq!(
            days_from_civil(-399, 3, 1) - days_from_civil(-400, 3, 1),
            365
        );
    }

    #[test]
    fn exact_duration_comparisons_keep_negative_fraction_carries_and_equivalence() {
        for (a, b, order) in [
            ("P1D", "PT86400S", Ordering::Equal),
            ("PT1H", "PT3600S", Ordering::Equal),
            ("PT1M", "PT60S", Ordering::Equal),
            ("PT1S", "PT1.0S", Ordering::Equal),
            ("-PT0.01S", "-PT0.1S", Ordering::Greater),
            ("-PT1.0001S", "-PT1.001S", Ordering::Greater),
            ("-PT0.999S", "-PT1S", Ordering::Greater),
            ("-PT1.001S", "-PT1S", Ordering::Less),
            ("-PT0.000S", "PT0S", Ordering::Equal),
            ("P1DT1H0.01S", "PT90000.0100S", Ordering::Equal),
            ("-P1DT1H0.01S", "-PT90000.0100S", Ordering::Equal),
        ] {
            assert_eq!(duration_partial_cmp(a, b), Some(order), "{a}, {b}");
            assert_eq!(
                duration_partial_cmp(b, a),
                Some(order.reverse()),
                "{b}, {a}"
            );
            if order == Ordering::Equal {
                assert_eq!(canonical_duration(a), canonical_duration(b));
            }
        }
    }

    #[test]
    fn decimal_comparison_does_not_rescale_by_fraction_length() {
        let tiny = BigDecimal::from_scaled(1, 100_000_000);
        let one = BigDecimal::from_scaled(1, 0);
        assert_eq!(tiny.cmp(&one), Ordering::Less);
        assert_eq!(one.cmp(&tiny), Ordering::Greater);
        let half = BigDecimal::from_scaled(5, 1);
        assert_eq!(tiny.cmp(&half), Ordering::Less);
        assert_eq!(half.cmp(&tiny), Ordering::Greater);
    }

    #[test]
    fn decimal_comparison_orders_extreme_and_ordinary_values() {
        let zeros = "0".repeat(130);
        let cases = [
            ("1.0".to_string(), "1.0".to_string(), Ordering::Equal),
            ("1.0".to_string(), "1.00".to_string(), Ordering::Equal),
            ("1".to_string(), "1.00".to_string(), Ordering::Equal),
            ("-1.20".to_string(), "-1.2".to_string(), Ordering::Equal),
            ("0".to_string(), "0.000".to_string(), Ordering::Equal),
            (".001".to_string(), "0.0009".to_string(), Ordering::Greater),
            ("-0.5".to_string(), "-0.5001".to_string(), Ordering::Greater),
            (
                "123.45".to_string(),
                "123.4500".to_string(),
                Ordering::Equal,
            ),
            ("999".to_string(), "1000.0".to_string(), Ordering::Less),
            (format!("0.{zeros}1"), "0.5".to_string(), Ordering::Less),
            (format!("1.{zeros}1"), "1.0".to_string(), Ordering::Greater),
            (format!("-1.{zeros}1"), "-1.0".to_string(), Ordering::Less),
            (
                format!("0.{zeros}1"),
                format!("0.{zeros}01"),
                Ordering::Greater,
            ),
        ];
        for (left, right, expected) in cases {
            let left = BigDecimal::parse(&left).unwrap();
            let right = BigDecimal::parse(&right).unwrap();
            assert_eq!(left.cmp(&right), expected);
            assert_eq!(right.cmp(&left), expected.reverse());
        }
    }

    #[test]
    fn digitwise_decimal_comparison_orders_values_across_zero() {
        let zeros = "0".repeat(130);
        for (left, right, expected) in [
            (format!("-0.{zeros}1"), "0".to_string(), Ordering::Less),
            (format!("-0.{zeros}1"), "1".to_string(), Ordering::Less),
            ("0".to_string(), format!("-0.{zeros}1"), Ordering::Greater),
            ("1".to_string(), format!("-0.{zeros}1"), Ordering::Greater),
            ("0".to_string(), format!("0.{zeros}1"), Ordering::Less),
            (format!("0.{zeros}1"), "0".to_string(), Ordering::Greater),
        ] {
            let left = BigDecimal::parse(&left).unwrap();
            let right = BigDecimal::parse(&right).unwrap();
            assert_eq!(left.cmp(&right), expected);
        }
    }

    #[test]
    fn duration_seconds_larger_than_float_capacity_still_compare_exactly() {
        let huge = format!("PT{}S", "9".repeat(400));
        assert_eq!(duration_partial_cmp(&huge, &huge), Some(Ordering::Equal));
        assert_eq!(duration_partial_cmp(&huge, "PT1S"), Some(Ordering::Greater));
    }

    #[test]
    fn mutant_apply_white_space_replace_condition() {
        let result = apply_white_space(WhiteSpace::Replace, "a\tb\nc");
        assert_eq!(
            result.as_ref(),
            "a b c",
            "Replace must turn TAB and newline to space"
        );

        // A string with only spaces must borrow unchanged (fast path).
        let result2 = apply_white_space(WhiteSpace::Replace, "a b c");
        assert!(
            matches!(result2, Cow::Borrowed(_)),
            "Replace on a space-only string must borrow the original"
        );

        // A string with a TAB must not borrow.
        let result3 = apply_white_space(WhiteSpace::Replace, "a\tb");
        assert_eq!(result3.as_ref(), "a b");
    }
    #[test]
    fn mutant_is_already_collapsed_fn_value_and_operators() {
        assert!(
            !is_already_collapsed(" leading"),
            "leading space must not be collapsed"
        );
        assert!(
            !is_already_collapsed("trailing "),
            "trailing space must not be collapsed"
        );
        assert!(
            !is_already_collapsed("double  space"),
            "double internal space must not be collapsed"
        );
        assert!(
            !is_already_collapsed("tab\there"),
            "internal tab must not be collapsed"
        );
        assert!(
            is_already_collapsed("already collapsed"),
            "single-space separated is collapsed"
        );
        assert!(is_already_collapsed(""), "empty string is collapsed");
        assert!(
            is_already_collapsed("single"),
            "no-space string is collapsed"
        );
    }
    #[test]
    fn mutant_check_digits_and_condition() {
        let f_both = Facets {
            total_digits: Some(4),
            fraction_digits: Some(2),
            ..Facets::default()
        };
        // "12.345" has 3 fraction digits → violation.
        assert!(
            check_digits(&f_both, "12.345").is_err(),
            "3 fraction digits must violate fd=2"
        );
        // "1.23" has 2 fraction digits → OK.
        assert!(
            check_digits(&f_both, "1.23").is_ok(),
            "2 fraction digits must satisfy fd=2"
        );

        // Only fractionDigits set, totalDigits absent.
        let f_fd_only = Facets {
            total_digits: None,
            fraction_digits: Some(1),
            ..Facets::default()
        };
        assert!(
            check_digits(&f_fd_only, "1.23").is_err(),
            "2 fractions must violate fd=1"
        );
        assert!(
            check_digits(&f_fd_only, "1.2").is_ok(),
            "1 fraction must satisfy fd=1"
        );

        // Only totalDigits set, fractionDigits absent.
        let f_td_only = Facets {
            total_digits: Some(2),
            fraction_digits: None,
            ..Facets::default()
        };
        assert!(
            check_digits(&f_td_only, "1234").is_err(),
            "4 digits must violate td=2"
        );
        assert!(
            check_digits(&f_td_only, "12").is_ok(),
            "2 digits must satisfy td=2"
        );
    }
    #[test]
    fn mutant_canonical_atomic_false_arm() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());

        assert_eq!(
            canonical_atomic(BuiltIn::Boolean, "false", Some(root), &doc),
            "false",
            "canonical_atomic must canonicalize \"false\" to \"false\""
        );
        assert_eq!(
            canonical_atomic(BuiltIn::Boolean, "0", Some(root), &doc),
            "false",
            "canonical_atomic must canonicalize \"0\" to \"false\""
        );
        assert_eq!(
            canonical_atomic(BuiltIn::Boolean, "1", Some(root), &doc),
            "true",
            "canonical_atomic must canonicalize \"1\" to \"true\""
        );
    }
    /// Keeps distinct duration values distinct above `f64` integer precision.
    #[test]
    fn enormous_durations_stay_distinct_above_f64_integer_precision() {
        // 2^53 months and its immediate successor. The premise, stated as an assertion so the
        // test cannot quietly stop discriminating: these two counts are *one* `f64`.
        assert_eq!(
            9_007_199_254_740_992.0_f64.to_bits(),
            9_007_199_254_740_993.0_f64.to_bits(),
            "the premise: these two month counts are one and the same f64"
        );

        let a = "P9007199254740992M";
        let b = "P9007199254740993M";
        assert_ne!(
            canonical_duration(a),
            canonical_duration(b),
            "durations one month apart must not share a value-space key"
        );
        assert_eq!(duration_partial_cmp(a, b), Some(Ordering::Less));
        assert_eq!(duration_partial_cmp(b, a), Some(Ordering::Greater));
        assert_eq!(duration_partial_cmp(a, a), Some(Ordering::Equal));

        // Years multiply by twelve, so the boundary is reached twelve times sooner.
        assert_eq!(
            duration_partial_cmp("P750599937895082Y", "P750599937895082Y1M"),
            Some(Ordering::Less)
        );

        // Negative durations order the other way, and the sign survives the widening.
        assert_eq!(
            duration_partial_cmp("-P9007199254740993M", a),
            Some(Ordering::Less)
        );

        // A count too large even for `i128` saturates rather than being rejected: the value is
        // lexically valid, so it must still parse and still sort at the top.
        let vast = "P999999999999999999999999999999999999999999Y";
        assert!(
            canonical_duration(vast).is_some(),
            "a valid duration must parse"
        );
        assert_eq!(duration_partial_cmp(a, vast), Some(Ordering::Less));
    }

    #[test]
    fn mutant_canonical_duration_zero_value_condition() {
        let key_p1m = canonical_duration("P1M");
        let key_p2m = canonical_duration("P2M");
        assert!(key_p1m.is_some(), "P1M must parse");
        assert!(key_p2m.is_some(), "P2M must parse");
        assert_ne!(
            key_p1m, key_p2m,
            "P1M and P2M must have distinct canonical keys"
        );

        // Zero months: P0M and PT0S should also be distinguishable from P1M.
        let key_p0m = canonical_duration("P0M");
        assert_ne!(
            key_p1m, key_p0m,
            "P1M and P0M must have distinct canonical keys"
        );

        // The zero-check specifically: P0M should produce the zero-months key.
        assert_eq!(
            key_p0m,
            canonical_duration("PT0S"),
            "P0M and PT0S must have the same canonical key (both 0 months, 0 seconds)"
        );
    }

    #[test]
    fn year_timezone_pattern_and_digit_boundaries_are_exact() {
        assert!(!has_year_zero("000"));
        assert!(has_year_zero("0000"));
        assert!(has_year_zero("-0000-01"));
        assert!(has_year_zero("00000Z"));
        assert!(!has_year_zero("1000"));

        assert!(value_has_timezone("+00:00"));
        assert!(value_has_timezone("2000Z"));
        assert!(value_has_timezone("2000-01-01-12:34"));
        assert!(!value_has_timezone("2000-01-01-12:3x"));
        assert!(!value_has_timezone("2000-01-01"));

        let required = Facets {
            explicit_timezone: Some(ExplicitTimezone::Required),
            ..Facets::default()
        };
        assert_eq!(
            check_explicit_timezone(BuiltIn::Date, "2000-01-01", &required).unwrap_err(),
            "value requires an explicit timezone"
        );
        let prohibited = Facets {
            explicit_timezone: Some(ExplicitTimezone::Prohibited),
            ..Facets::default()
        };
        assert_eq!(
            check_explicit_timezone(BuiltIn::Date, "2000-01-01Z", &prohibited).unwrap_err(),
            "value must not carry an explicit timezone"
        );

        let digits = Facets {
            total_digits: Some(1),
            fraction_digits: Some(0),
            ..Facets::default()
        };
        check_digits(&digits, "0").unwrap();
        assert!(check_digits(&digits, "10").is_err());
        check_digits(&digits, "1.0").unwrap();
        assert!(check_digits(&digits, "1.1").is_err());

        let patterns = Facets {
            patterns: vec![vec![
                super::super::super::regex::Regex::compile("a"),
                super::super::super::regex::Regex::compile("b"),
            ]],
            ..Facets::default()
        };
        check_patterns(&patterns, "a").unwrap();
        check_patterns(&patterns, "b").unwrap();
        assert!(check_patterns(&patterns, "c").is_err());

        let bounded = Facets {
            min_inclusive: Some("0".into()),
            ..Facets::default()
        };
        assert!(check_range(BuiltIn::Double, "NaN", &bounded).is_err());
    }

    #[test]
    fn atomic_canonical_forms_cover_binary_numeric_and_special_values() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        assert_eq!(
            canonical_atomic(BuiltIn::HexBinary, "aBcD", Some(root), &doc),
            "ABCD"
        );
        assert_eq!(
            canonical_atomic(BuiltIn::QName, "xml:lang", Some(root), &doc),
            format!("{XML_NS_URI}|lang")
        );
        assert_eq!(canonical_duration("-PT0S").as_deref(), Some("D0|0"));
        assert_eq!(
            canonical_g_year_month(BuiltIn::GYear, "0000"),
            Some("0|None|L".to_string())
        );
        assert_eq!(
            canonical_g_year_month(BuiltIn::GYear, "0000Z"),
            Some("0|None|Z0".to_string())
        );
        assert_eq!(
            canonical_g_year_month(BuiltIn::GYear, "999999999999999999999999"),
            None
        );

        assert_eq!(parse_xsd_float("INF"), Some(f64::INFINITY));
        assert_eq!(parse_xsd_float("-INF"), Some(f64::NEG_INFINITY));
        assert!(parse_xsd_float("NaN").unwrap().is_nan());
        assert_eq!(canonical_double("0"), "0");
        assert_eq!(canonical_double("+INF"), "INF");
        assert_eq!(canonical_double("-INF"), "-INF");
        assert_eq!(canonical_double("NaN"), "NaN");
        assert_eq!(canonical_decimal("-000.5000"), "-0.5");
        assert_eq!(canonical_decimal(".5000"), "0.5");
        assert_eq!(canonical_decimal("-0.0"), "0");
    }

    #[test]
    fn decimal_digitwise_boundaries_match_value_space_ordering() {
        assert_eq!(compare_decimal("0.1", "0.10"), Ordering::Equal);
        assert_eq!(compare_decimal("0.11", "0.10"), Ordering::Greater);
        assert_eq!(compare_decimal("0.009", "0.01"), Ordering::Less);
        assert_eq!(compare_decimal("0.001", "0.001000"), Ordering::Equal);
        assert_eq!(compare_decimal("1.0001", "1.001"), Ordering::Less);
    }

    #[test]
    fn gregorian_arithmetic_uses_exact_calendar_constants() {
        assert_eq!(
            [1900, 2000, 2004, 2100].map(|year| days_in_month_big(&IBig::from(year), 2)),
            [28, 29, 29, 28]
        );
        assert_eq!(
            (1..=12)
                .map(|month| days_in_month_big(&IBig::from(2023), month))
                .collect::<Vec<_>>(),
            [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
        );
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(0, 3, 1), -719_468);
        assert_eq!(days_from_civil(-400, 2, 29), -865_566);

        assert_eq!(
            instant_after_adding(2020, 1, 31, &IBig::from(1)),
            IBig::from(1_582_934_400)
        );
        assert_eq!(
            instant_after_adding(2021, 3, 31, &IBig::from(-1)),
            IBig::from(1_614_470_400)
        );
        assert!(
            instant_after_adding(0, 1, 1, &IBig::from(i128::MAX))
                > instant_after_adding(0, 1, 1, &IBig::from(i128::MAX - 1))
        );
        assert!(
            instant_after_adding(0, 1, 1, &IBig::from(i128::MIN))
                < instant_after_adding(0, 1, 1, &IBig::from(i128::MIN + 1))
        );
    }

    #[test]
    fn calendar_instants_preserve_fields_offsets_and_fractions() {
        assert_eq!(
            gregorian_instant(BuiltIn::GYear, "1972Z"),
            Some(IBig::from(63_072_000))
        );
        assert_eq!(
            gregorian_instant(BuiltIn::GYearMonth, "1972-02Z"),
            Some(IBig::from(65_750_400))
        );
        assert_eq!(
            gregorian_instant(BuiltIn::GMonth, "--02Z"),
            Some(IBig::from(65_750_400))
        );
        assert_eq!(
            gregorian_instant(BuiltIn::GMonthDay, "--02-29Z"),
            Some(IBig::from(68_169_600))
        );
        assert_eq!(
            gregorian_instant(BuiltIn::GDay, "---31Z"),
            Some(IBig::from(94_608_000))
        );
        assert_eq!(gregorian_instant(BuiltIn::String, "1972Z"), None);
        assert_eq!(gregorian_instant(BuiltIn::GYear, "1972"), None);

        assert_eq!(
            calendar_instant(BuiltIn::Date, "1970-01-02Z"),
            Some((IBig::from(86_400), ""))
        );
        assert_eq!(
            calendar_instant(BuiltIn::Time, "01:02:03.25+01:00"),
            Some((IBig::from(123), "25"))
        );
        assert_eq!(
            calendar_instant(BuiltIn::DateTime, "1970-01-01T01:02:03.5+01:00"),
            Some((IBig::from(123), "5"))
        );
        // Oversized year with leading '+' overflows i64 and must be rejected by the ASCII-digit guard
        // instead of reaching IBig::from_str (which accepts a leading '+').
        assert_eq!(
            calendar_instant(BuiltIn::Date, "+999999999999999999999999-01-01"),
            None
        );
        assert_eq!(split_calendar_timezone("2000-01-01"), ("2000-01-01", 0));

        // Prepared decimal bound comparison charges `1 + digits / 64`: a 63-digit value and bound
        // charge exactly 1 for parsing plus 1 for comparison (2 total, not 3 as `/ 63` would).
        let mut decimal_facets = Facets::default();
        let bound_63 = "9".repeat(63);
        decimal_facets.min_inclusive = Some(bound_63.clone().into());
        decimal_facets.prepare_bounds();
        let mut work = 10u64;
        assert!(
            check_range_with_work(BuiltIn::Decimal, &bound_63, &decimal_facets, &mut work).is_ok()
        );
        assert_eq!(10 - work, 2);
    }

    /// Each of the four digit positions of a `±HH:MM` timezone is checked at its own index.
    #[test]
    fn timezone_recognition_checks_every_digit_at_its_own_index() {
        assert!(value_has_timezone("2000-01-01T00:00:00Z"));
        assert!(value_has_timezone("2000-01-01T00:00:00+12:59"));
        assert!(value_has_timezone("2000-01-01T00:00:00-12:59"));
        for bad in [
            "2000-01-01T00:00:00+Y0:00",
            "2000-01-01T00:00:00+0Y:00",
            "2000-01-01T00:00:00+00:Y0",
            "2000-01-01T00:00:00+00:0Y",
            "2000-01-01T00:00:00+00Y00",
            "2000-01-01T00:00:00*00:00",
        ] {
            assert!(!value_has_timezone(bad), "{bad:?} carries no timezone");
        }
    }

    /// `canonical_decimal` strips insignificant zeros from both ends and writes a point only when
    /// a fraction survives.
    #[test]
    fn decimal_canonical_form_strips_only_insignificant_zeros() {
        assert_eq!(canonical_decimal("007"), "7");
        assert_eq!(canonical_decimal("12"), "12");
        assert_eq!(canonical_decimal("12.500"), "12.5");
        assert_eq!(canonical_decimal("0.5"), "0.5");
        assert_eq!(canonical_decimal("-0.50"), "-0.5");
        assert_eq!(canonical_decimal("0.0"), "0");
        assert_eq!(canonical_decimal("+12.5"), "12.5");
    }

    /// A `gYear`/`gYearMonth` whose year is not in canonical form has no numeric key at all, so it
    /// falls back to a lexical comparison rather than collapsing onto one shared key.
    #[test]
    fn a_non_canonical_year_has_no_numeric_key() {
        assert_eq!(canonical_g_year_month(BuiltIn::GYear, "01999"), None);
        assert_eq!(canonical_g_year_month(BuiltIn::GYear, "00000"), None);
        assert!(canonical_g_year_month(BuiltIn::GYear, "1999").is_some());
        assert!(canonical_g_year_month(BuiltIn::GYearMonth, "1999-07").is_some());
    }

    /// The `xml` prefix is bound everywhere, so a `QName` using it needs no context node.
    #[test]
    fn the_xml_prefix_needs_no_context_to_be_bound() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).expect("valid instance");
        check_qname_prefix("xml:lang", None, &doc, None).unwrap();
        check_qname_prefix("plain", None, &doc, None).unwrap();
        assert!(check_qname_prefix("zz:x", None, &doc, None).is_err());
    }

    /// The proleptic-Gregorian day count is exact on both sides of the epoch, including the
    /// century and quadricentennial boundaries where the era arithmetic changes sign.
    #[test]
    fn the_civil_day_count_is_exact_across_era_boundaries() {
        for (y, m, d, days) in [
            (1970_i128, 1_i128, 1_i128, 0_i128),
            (2000, 3, 1, 11_017),
            (1999, 12, 31, 10_956),
            (2024, 2, 29, 19_782),
            (100, 1, 1, -683_003),
            (399, 1, 1, -573_796),
            (400, 3, 1, -573_371),
            (0, 1, 1, -719_528),
            (-1, 1, 1, -719_893),
            (-399, 12, 31, -864_895),
            (-400, 1, 1, -865_625),
            (200, 3, 1, -646_420),
            (300, 3, 1, -609_896),
            (399, 3, 1, -573_737),
            (250, 7, 15, -628_022),
        ] {
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
    }

    /// Adding months clamps the day into the target month and the year into the representable
    /// range, and the resulting instant is the plain civil day count of that date.
    #[test]
    fn adding_months_clamps_the_day_and_keeps_exact_large_years() {
        assert_eq!(
            instant_after_adding(2000, 1, 15, &IBig::from(1)),
            IBig::from(days_from_civil(2000, 2, 15) * 86_400),
            "a day inside the target month is kept"
        );
        assert_eq!(
            instant_after_adding(2000, 1, 31, &IBig::from(1)),
            IBig::from(days_from_civil(2000, 2, 29) * 86_400),
            "a day past the end of the target month is clamped to it"
        );
        assert_eq!(
            instant_after_adding(2001, 1, 31, &IBig::from(1)),
            IBig::from(days_from_civil(2001, 2, 28) * 86_400),
            "and the clamp follows the leap rule"
        );
        let high = instant_after_adding(0, 1, 1, &IBig::from(i128::MAX));
        let higher = instant_after_adding(0, 1, 1, &(IBig::from(i128::MAX) + IBig::from(1)));
        assert!(higher > high);
        let low = instant_after_adding(0, 1, 1, &IBig::from(i128::MIN));
        let lower = instant_after_adding(0, 1, 1, &(IBig::from(i128::MIN) - IBig::from(1)));
        assert!(lower < low);
    }

    /// `totalDigits`/`fractionDigits` count *significant* digits, so leading zeros in the integer
    /// part and trailing zeros in the fraction do not count.
    #[test]
    fn digit_facets_ignore_insignificant_zeros() {
        let facets = |total: Option<usize>, fraction: Option<usize>| Facets {
            total_digits: total,
            fraction_digits: fraction,
            ..Facets::default()
        };
        check_digits(&facets(Some(1), None), "007").unwrap();
        assert!(check_digits(&facets(Some(1), None), "77").is_err());
        check_digits(&facets(None, Some(0)), "7.00").unwrap();
        assert!(check_digits(&facets(None, Some(0)), "7.01").is_err());
        check_digits(&facets(Some(2), Some(1)), "01.50").unwrap();
    }

    /// A simple-type assertion is reported by name: one that reaches for the (absent) context item
    /// and one that simply evaluates false are distinct diagnostics.
    #[test]
    fn simple_type_assertion_diagnostics_are_distinct() {
        let run = |assertion: &str, value: &str| {
            let xsd = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                     <xs:simpleType name="S">
                       <xs:restriction base="xs:string">
                         <xs:assertion test="{assertion}"/>
                       </xs:restriction>
                     </xs:simpleType>
                     <xs:element name="root" type="S"/>
                   </xs:schema>"#
            );
            match crate::xsd::validate::validate_for_test(
                &xsd,
                &format!("<root>{value}</root>"),
                |_| None,
            ) {
                Ok(()) => String::new(),
                Err(e) => ToString::to_string(&e),
            }
        };
        assert!(
            run("$value = 'ok'", "ok").is_empty(),
            "a satisfied assertion passes"
        );
        let false_result = run("$value = 'ok'", "no");
        assert!(
            false_result.contains("xs:assertion test evaluated to false"),
            "got {false_result:?}"
        );
        let focus = run("count(.) = 1", "ok");
        assert!(
            focus.contains("xs:assertion references the (absent) context item"),
            "got {focus:?}"
        );
    }

    /// Each `(member, value)` pair of a nested union DAG is validated once after the memo's
    /// warm-up, so the count grows linearly with the nesting depth and not as `2^levels`.
    #[test]
    fn nested_union_members_are_validated_once_per_distinct_member() {
        use core::fmt::Write as _;

        const LEVELS: usize = 16;
        let mut xsd = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="u0"><xs:restriction base="xs:int"/></xs:simpleType>"#,
        );
        for level in 1..=LEVELS {
            let member = level - 1;
            write!(
                xsd,
                r#"<xs:simpleType name="u{level}"><xs:union memberTypes="u{member} u{member}"/></xs:simpleType>"#
            )
            .expect("write schema");
        }
        write!(
            xsd,
            r#"<xs:element name="v" type="u{LEVELS}"/></xs:schema>"#
        )
        .expect("write schema");
        for (value, valid) in [("abc", false), ("42", true)] {
            UNION_MEMBER_CHECKS.with(|checks| checks.set(0));
            let outcome =
                crate::xsd::validate::validate_for_test(&xsd, &format!("<v>{value}</v>"), |_| None);
            assert_eq!(outcome.is_ok(), valid, "{value}: {outcome:?}");
            let checks = UNION_MEMBER_CHECKS.with(Cell::get);
            assert!(
                checks <= 4 * LEVELS,
                "{value}: {checks} member validations for {LEVELS} union levels"
            );
        }
    }

    /// A union enumeration is satisfied by *any* enumerated literal, and a union with a
    /// namespace-sensitive member compares schema and instance names in their own scopes.
    #[test]
    fn union_enumeration_matches_any_literal_and_respects_namespace_sensitivity() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:one">
                       <xs:simpleType name="E">
                         <xs:restriction>
                           <xs:simpleType><xs:union memberTypes="xs:QName xs:int"/></xs:simpleType>
                           <xs:enumeration value="p:a"/>
                           <xs:enumeration value="p:b"/>
                         </xs:restriction>
                       </xs:simpleType>
                       <xs:element name="root">
                         <xs:complexType>
                           <xs:sequence>
                             <xs:element name="v" type="E" maxOccurs="unbounded"/>
                           </xs:sequence>
                         </xs:complexType>
                       </xs:element>
                     </xs:schema>"#;
        let run = |xml: &str| match crate::xsd::validate::validate_for_test(xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        };
        let ok = run(
            r#"<root xmlns:p="urn:one"><v>p:b</v><v xmlns:p="urn:two" xmlns:q="urn:one">q:a</v></root>"#,
        );
        assert!(
            ok.is_empty(),
            "both values name a schema-enumerated QName: {ok}"
        );
        let bad = run(r#"<root xmlns:p="urn:one"><v>p:c</v></root>"#);
        assert!(
            bad.contains("is not one of the enumerated values"),
            "an unlisted name is rejected; got {bad:?}"
        );
        assert_ne!(run(r#"<root xmlns:p="urn:two"><v>p:a</v></root>"#), "");
    }

    /// A *list* whose item type is a union containing a namespace-sensitive member is itself
    /// namespace-sensitive, so its schema keys must retain their original bindings.
    #[test]
    fn a_list_of_a_union_inherits_its_members_namespace_sensitivity() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:one">
                       <xs:simpleType name="Item">
                         <xs:union memberTypes="xs:QName xs:int"/>
                       </xs:simpleType>
                       <xs:simpleType name="L">
                         <xs:restriction>
                           <xs:simpleType><xs:list itemType="Item"/></xs:simpleType>
                           <xs:enumeration value="p:a"/>
                         </xs:restriction>
                       </xs:simpleType>
                       <xs:element name="root">
                         <xs:complexType>
                           <xs:sequence>
                             <xs:element name="v" type="L" maxOccurs="unbounded"/>
                           </xs:sequence>
                         </xs:complexType>
                       </xs:element>
                     </xs:schema>"#;
        let run = |xml: &str| match crate::xsd::validate::validate_for_test(xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        };
        let ok = run(
            r#"<root xmlns:p="urn:one"><v>p:a</v><v xmlns:p="urn:two" xmlns:q="urn:one">q:a</v></root>"#,
        );
        assert!(
            ok.is_empty(),
            "each element compares against the schema's list items: {ok}"
        );
        assert!(
            !run(r#"<root xmlns:p="urn:one" xmlns:q="urn:two"><v>q:a</v></root>"#).is_empty(),
            "a name in another namespace is not the enumerated one"
        );
    }

    #[test]
    fn calendar_fallbacks_and_list_enumeration_cache_and_budget_edges() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::validate::schema::Schema;
        use crate::{Error, Position};

        // Malformed <4-digit gYearMonth and invalid gMonth exercise the non-instant fallbacks.
        assert_eq!(
            compare_calendar_partial(BuiltIn::GYearMonth, "999-01", "999-02Z"),
            Some(Ordering::Less),
        );
        assert_eq!(
            compare_calendar_partial(BuiltIn::GYearMonth, "999-01", "999-01Z"),
            None,
        );
        assert_eq!(
            compare_calendar_partial(BuiltIn::GMonth, "--99--", "--99--Z"),
            None,
        );
        assert_eq!(
            compare_calendar(BuiltIn::GYearMonth, "999-01Z", "999-01+01:00"),
            Ordering::Greater,
        );

        let mut schema = Schema::new();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("doc");
        let item = SimpleType::atomic(BuiltIn::Int);
        let facets = Facets {
            enumeration: vec!["1 2".into()],
            ..Facets::default()
        };

        // Un-precomputed list enumeration: first call populates cache, second hits cache miss error.
        let checker = Checker::new(&schema, &doc);
        assert!(
            checker
                .check_list_enumeration_cached(
                    Some(1),
                    &facets,
                    &item,
                    &["1", "2"].into_iter(),
                    None,
                )
                .is_ok()
        );
        let err = checker
            .check_list_enumeration_cached(Some(1), &facets, &item, &["9", "9"].into_iter(), None)
            .expect_err("cached list enumeration rejects unlisted value");
        assert!(err.contains("enumerated"), "{err}");

        // Already-failed checker breaks immediately out of list_enumeration_keys.
        checker.record_xpath_failure(&Error::resource_limit(Position::START));
        let empty = checker.list_enumeration_keys(&facets, &item, None);
        assert!(!empty.contains("1\u{0}2\u{0}"));

        // Empty enumeration token charges work on the `!saw_token` path.
        schema.validation_work_limit = 0;
        let zero_checker = Checker::new(&schema, &doc);
        let blank_facets = Facets {
            enumeration: vec!["".into()],
            ..Facets::default()
        };
        let _ = zero_checker.list_enumeration_keys(&blank_facets, &item, None);
        assert!(zero_checker.resource_failed());
    }

    #[test]
    fn range_work_charging_and_bounds_cost_formulas_are_exact() {
        let mut work = 5;
        assert!(charge_range_work(&mut work, 5).is_ok());
        assert_eq!(work, 0);
        work = 4;
        assert!(matches!(
            charge_range_work(&mut work, 5),
            Err(RangeFailure::Exhausted)
        ));
        assert_eq!(work, 0);
        work = 10;
        assert!(charge_range_work(&mut work, 3).is_ok());
        assert_eq!(work, 7);

        for base in [
            BuiltIn::Duration,
            BuiltIn::YearMonthDuration,
            BuiltIn::DayTimeDuration,
        ] {
            assert!(is_duration_family(base), "{base:?}");
        }
        for base in [
            BuiltIn::Decimal,
            BuiltIn::Date,
            BuiltIn::Double,
            BuiltIn::String,
        ] {
            assert!(!is_duration_family(base), "{base:?}");
        }

        // Prepared decimal: exact parse (1 + len/64) and comparison (1 + min(v, b)/64) work.
        let mut dec_facets = Facets {
            min_inclusive: Some("1".into()),
            ..Facets::default()
        };
        dec_facets.prepare_bounds();
        for len in [63usize, 64, 65, 128] {
            let val = format!("1{}", "0".repeat(len - 1));
            let expected_parse = 1 + (len as u64) / 64;
            let expected_cmp = 1; // min(len, 1) / 64 == 0
            let expected = expected_parse + expected_cmp;
            let mut w = 100;
            assert!(check_bounds_with_work(BuiltIn::Decimal, &val, &dec_facets, &mut w).is_ok());
            assert_eq!(100 - w, expected, "prepared decimal len={len}");
            let mut tight = expected_parse - 1;
            assert!(matches!(
                check_bounds_with_work(BuiltIn::Decimal, &val, &dec_facets, &mut tight),
                Err(RangeFailure::Exhausted)
            ));
            let mut tight_cmp = expected - 1;
            assert!(matches!(
                check_bounds_with_work(BuiltIn::Decimal, &val, &dec_facets, &mut tight_cmp),
                Err(RangeFailure::Exhausted)
            ));
        }
        // min(val_digits, bound_digits) vs max: 10-digit value against 128-digit bound, and vice versa.
        let bound_128 = format!("-1{}", "0".repeat(127));
        let mut long_bound = Facets {
            min_inclusive: Some(bound_128.into()),
            ..Facets::default()
        };
        long_bound.prepare_bounds();
        let mut w = 100;
        assert!(
            check_bounds_with_work(BuiltIn::Decimal, "1234567890", &long_bound, &mut w).is_ok()
        );
        assert_eq!(100 - w, 2); // 1 + 10/64 + 1 + min(10,128)/64
        let val_128 = format!("1{}", "0".repeat(127));
        let mut w = 100;
        assert!(check_bounds_with_work(BuiltIn::Decimal, &val_128, &long_bound, &mut w).is_ok());
        assert_eq!(100 - w, 6); // (1 + 128/64) + (1 + 128/64)
        // Non-decimal base with manually populated prepared_bounds must not charge decimal parse work.
        let mut dbl_facets = Facets {
            min_inclusive: Some("0".into()),
            ..Facets::default()
        };
        dbl_facets.prepare_bounds();
        let mut w = 100;
        assert!(check_bounds_with_work(BuiltIn::Double, "1.0", &dbl_facets, &mut w).is_ok());
        assert_eq!(w, 100);
    }

    #[test]
    fn prepared_duration_and_date_range_work_charging_is_exact() {
        // Prepared duration vs prepared non-duration (Date): exact parse (1 + len/32) and cmp (1 + (v+b)/32).
        for (base, bound, suffix) in [
            (BuiltIn::Duration, "P1D", "D"),
            (BuiltIn::YearMonthDuration, "P1M", "M"),
            (BuiltIn::DayTimeDuration, "P1D", "D"),
        ] {
            let mut dur_facets = Facets {
                min_inclusive: Some(bound.into()),
                ..Facets::default()
            };
            dur_facets.prepare_ordered_range(base);
            for len in [31usize, 32, 33, 64] {
                let val = format!("P{}1{suffix}", "0".repeat(len - 3));
                assert_eq!(val.len(), len);
                let parse_cost = 1 + (len as u64) / 32;
                let cmp_cost = 1 + ((len + bound.len()) as u64) / 32;
                let total = parse_cost + cmp_cost;
                let mut w = 100;
                assert!(check_bounds_with_work(base, &val, &dur_facets, &mut w).is_ok());
                assert_eq!(100 - w, total, "prepared {base:?} len={len}");
                let mut tight_parse = parse_cost - 1;
                assert!(matches!(
                    check_bounds_with_work(base, &val, &dur_facets, &mut tight_parse),
                    Err(RangeFailure::Exhausted)
                ));
                let mut tight_cmp = total - 1;
                assert!(matches!(
                    check_bounds_with_work(base, &val, &dur_facets, &mut tight_cmp),
                    Err(RangeFailure::Exhausted)
                ));
            }
            // Boundary where val.len() + bound.len() == 31 vs 32 vs 33 (val len 28/29/30 + bound len 3).
            for vlen in [28usize, 29, 30] {
                let val = format!("P{}1{suffix}", "0".repeat(vlen - 3));
                let total = 1 + (vlen as u64) / 32 + 1 + ((vlen + bound.len()) as u64) / 32;
                let mut w = 100;
                assert!(check_bounds_with_work(base, &val, &dur_facets, &mut w).is_ok());
                assert_eq!(
                    100 - w,
                    total,
                    "prepared {base:?} sum={}",
                    vlen + bound.len()
                );
            }
        }
        let mut date_facets = Facets {
            min_inclusive: Some("2020-01-01".into()),
            ..Facets::default()
        };
        date_facets.prepare_ordered_range(BuiltIn::Date);
        let mut w = 100;
        assert!(check_bounds_with_work(BuiltIn::Date, "2020-01-02", &date_facets, &mut w).is_ok());
        assert_eq!(w, 100);
    }

    #[test]
    fn unprepared_range_work_charging_and_checker_persistence_are_exact() {
        // Unprepared duration, decimal, and date paths.
        for (base, bound, suffix) in [
            (BuiltIn::Duration, "P1D", "D"),
            (BuiltIn::YearMonthDuration, "P1M", "M"),
            (BuiltIn::DayTimeDuration, "P1D", "D"),
        ] {
            let dur_facets = Facets {
                min_inclusive: Some(bound.into()),
                ..Facets::default()
            };
            for sum in [31usize, 32, 33, 64] {
                let vlen = sum - bound.len();
                let val = format!("P{}1{suffix}", "0".repeat(vlen - 3));
                let expected = 1 + (sum as u64) / 32;
                let mut w = 100;
                assert!(check_bounds_with_work(base, &val, &dur_facets, &mut w).is_ok());
                assert_eq!(100 - w, expected, "unprepared {base:?} sum={sum}");
                let mut tight = expected - 1;
                assert!(matches!(
                    check_bounds_with_work(base, &val, &dur_facets, &mut tight),
                    Err(RangeFailure::Exhausted)
                ));
            }
        }
        let unprep_dec = Facets {
            min_inclusive: Some("1".into()),
            ..Facets::default()
        };
        for sum in [63usize, 64, 65, 128] {
            let vlen = sum - 1;
            let val = format!("1{}", "0".repeat(vlen - 1));
            let expected = 1 + (sum as u64) / 64;
            let mut w = 100;
            assert!(check_bounds_with_work(BuiltIn::Decimal, &val, &unprep_dec, &mut w).is_ok());
            assert_eq!(100 - w, expected, "unprepared decimal sum={sum}");
            let mut tight = expected - 1;
            assert!(matches!(
                check_bounds_with_work(BuiltIn::Decimal, &val, &unprep_dec, &mut tight),
                Err(RangeFailure::Exhausted)
            ));
        }
        let unprep_date = Facets {
            min_inclusive: Some("2020-01-01".into()),
            ..Facets::default()
        };
        let mut w = 100;
        assert!(check_bounds_with_work(BuiltIn::Date, "2020-01-02", &unprep_date, &mut w).is_ok());
        assert_eq!(w, 100);

        // check_range_charged must persist decremented validation_work back into the Checker.
        let mut dec_facets = Facets {
            min_inclusive: Some("1".into()),
            ..Facets::default()
        };
        dec_facets.prepare_bounds();
        let schema = Schema::new();
        let doc = Document::new().expect("doc");
        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(100);
        assert!(
            checker
                .check_range_charged(BuiltIn::Decimal, "10", &dec_facets)
                .is_ok()
        );
        assert_eq!(checker.validation_work.get(), 98);
    }

    #[test]
    fn canonical_gregorian_duration_calendar_and_decimal_edge_cases_are_exact() {
        let gm_l = canonical_context_free(BuiltIn::GMonth, "--05");
        let gm_z = canonical_context_free(BuiltIn::GMonth, "--05Z");
        let gm_tz = canonical_context_free(BuiltIn::GMonth, "--05+02:00");
        assert!(gm_l.starts_with("GM|L|"), "{gm_l}");
        assert!(gm_z.starts_with("GM|Z|"), "{gm_z}");
        assert!(gm_tz.starts_with("GM|Z|"), "{gm_tz}");
        assert_ne!(gm_z, gm_tz);
        assert_eq!(canonical_context_free(BuiltIn::GMonth, " --05 "), gm_l);
        assert_eq!(canonical_g_month_day(BuiltIn::GMonth, "GM", "bad"), None);
        assert_eq!(canonical_context_free(BuiltIn::GMonth, "bad"), "bad");

        let gd_l = canonical_context_free(BuiltIn::GDay, "---15");
        let gd_z = canonical_context_free(BuiltIn::GDay, "---15Z");
        assert!(gd_l.starts_with("GD|L|"), "{gd_l}");
        assert!(gd_z.starts_with("GD|Z|"), "{gd_z}");
        assert_eq!(canonical_g_month_day(BuiltIn::GDay, "GD", "bad"), None);
        assert_eq!(canonical_context_free(BuiltIn::GDay, "bad"), "bad");

        let gmd_l = canonical_context_free(BuiltIn::GMonthDay, "--05-15");
        let gmd_z = canonical_context_free(BuiltIn::GMonthDay, "--05-15Z");
        assert!(gmd_l.starts_with("GMD|L|"), "{gmd_l}");
        assert!(gmd_z.starts_with("GMD|Z|"), "{gmd_z}");
        assert_eq!(
            canonical_g_month_day(BuiltIn::GMonthDay, "GMD", "bad"),
            None
        );
        assert_eq!(canonical_context_free(BuiltIn::GMonthDay, "bad"), "bad");

        let base_dur = duration_value("PT1S").unwrap();
        for padded in [" PT1S", "\tPT1S", "\nPT1S", "\rPT1S", " \t\n\rPT1S "] {
            assert_eq!(duration_value(padded), Some(base_dur.clone()), "{padded:?}");
        }

        // Date with malformed time suffix passes parse_date, then fails calendar_instant.
        assert_eq!(canonical_datetime(BuiltIn::Date, "2020-01-01Tbad"), None);

        // P1M vs P29D is Greater at 1696-09 (30d) and Less at 1697-02 (28d), never Equal.
        assert_eq!(duration_partial_cmp("P1M", "P29D"), None);
        assert_eq!(duration_partial_cmp("P29D", "P1M"), None);

        assert_eq!(
            div_rem_euclid_i64(&IBig::from(-1), 400),
            (IBig::from(-1), 399)
        );
        assert_eq!(
            div_rem_euclid_i64(&IBig::from(-401), 400),
            (IBig::from(-2), 399)
        );
        assert_eq!(
            div_rem_euclid_i64(&IBig::from(-400), 400),
            (IBig::from(-1), 0)
        );
        assert_eq!(
            days_from_civil_big(&IBig::from(2100), 3, 1),
            IBig::from(days_from_civil(2100, 3, 1))
        );

        assert_eq!(f32_of("INF"), Some(f32::INFINITY));
        assert_eq!(f32_of("+INF"), Some(f32::INFINITY));
        assert_eq!(f32_of("-INF"), Some(f32::NEG_INFINITY));
        assert!(f32_of("NaN").is_some_and(f32::is_nan));

        let dec = BigDecimal::parse("123.45").unwrap();
        assert_eq!(dec.digit_len(), 5);
        let frac = BigDecimal::parse("0.005").unwrap();
        assert_eq!(frac.frac_leading_zeros, 2);
        assert_eq!(frac.digit_len(), 1);
        let whole = BigDecimal::parse("5.00").unwrap();
        assert_eq!(whole.frac_leading_zeros, 0);
        assert_eq!(
            BigDecimal::parse("0.5")
                .unwrap()
                .cmp(&BigDecimal::parse("0.05").unwrap()),
            Ordering::Greater
        );

        assert_eq!(
            compare_calendar_partial(BuiltIn::Date, "bad1Z", "bad2"),
            None
        );
        assert_eq!(
            compare_calendar_partial(BuiltIn::GYear, "100", "20Z"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_calendar(BuiltIn::GDay, "---15-13:00", "---16+13:00"),
            Ordering::Greater
        );
        assert_eq!(
            compare_calendar(BuiltIn::GYear, "100", "20"),
            Ordering::Greater
        );
        assert_eq!(
            compare_calendar(BuiltIn::GDay, "---bad2", "---bad1"),
            Ordering::Greater
        );

        // Huge-year (> i64::MAX) calendar_instant branch and rejection guards.
        let y1 = calendar_instant(BuiltIn::Date, "100000000000000000000-01-01").unwrap();
        let y2 = calendar_instant(BuiltIn::Date, "100000000000000000000-01-02").unwrap();
        assert_eq!(&y2.0 - &y1.0, IBig::from(86_400));
        let y1_t =
            calendar_instant(BuiltIn::DateTime, "100000000000000000000-01-01T01:02:03.5").unwrap();
        assert_eq!(&y1_t.0 - &y1.0, IBig::from(3_723));
        assert_eq!(y1_t.1, "5");
        let y_neg = calendar_instant(BuiltIn::Date, "-100000000000000000000-01-01").unwrap();
        assert!(y_neg.0 < IBig::from(0));
        assert_eq!(calendar_instant(BuiltIn::Date, "-01-01"), None);
        assert_eq!(calendar_instant(BuiltIn::Date, "12a-01-01"), None);
    }

    #[test]
    fn list_union_and_namespace_enumeration_budgets_and_caches_are_exact() {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("doc");
        let schema = Schema::new();
        let with_work = |units: u64| {
            let work = Arc::new(crate::U64Cell::new(units));
            let mut checker = Checker::new(&schema, &doc);
            checker.xpath_budget = crate::xpath::MaterializationBudget::default()
                .with_operation_work_budget(Arc::clone(&work), "test");
            (checker, work)
        };

        // Empty enumeration on a namespace-sensitive list must not charge xpath_budget.
        let list_qname = SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::new(
                SimpleType::atomic(BuiltIn::QName),
            )))),
            facets: Facets::default(),
            id_kind: super::super::IdKind::None,
            base: None,
        };
        let (checker, _work) = with_work(0);
        assert!(checker.check_enumeration_namespaces(&list_qname).is_ok());
        assert!(!checker.resource_failed());

        // simple_type_is_namespace_sensitive_memo: cache hit (true & false) and work exhaustion.
        let list_str = SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::new(
                SimpleType::atomic(BuiltIn::String),
            )))),
            facets: Facets::default(),
            id_kind: super::super::IdKind::None,
            base: None,
        };
        let (checker, work) = with_work(1);
        let mut memo = BTreeMap::new();
        assert!(!checker.simple_type_is_namespace_sensitive_memo(&list_str, 0, &mut memo));
        assert_eq!(work.get(), 0);
        assert!(!checker.simple_type_is_namespace_sensitive_memo(&list_str, 0, &mut memo));
        assert!(!checker.resource_failed());

        let (checker, work) = with_work(1);
        let mut memo = BTreeMap::new();
        assert!(checker.simple_type_is_namespace_sensitive_memo(&list_qname, 0, &mut memo));
        assert_eq!(work.get(), 0);
        assert!(checker.simple_type_is_namespace_sensitive_memo(&list_qname, 0, &mut memo));
        assert!(!checker.resource_failed());

        let (checker, _work) = with_work(0);
        let mut memo = BTreeMap::new();
        assert!(checker.simple_type_is_namespace_sensitive_memo(&list_str, 0, &mut memo));
        assert!(checker.resource_failed());

        // list_enumeration_keys & check_list_enumeration_cached: partial cache & work boundaries.
        let int_item = SimpleType::atomic(BuiltIn::Int);
        let two_entries = Facets {
            enumeration: vec!["1".into(), "2".into()],
            ..Facets::default()
        };
        // Exhaust budget on entry 2: entry 1 matches via uncached fallback, cache stays unpopulated.
        let (checker, _work) = with_work(1);
        assert!(
            checker
                .check_list_enumeration_cached(
                    Some(77),
                    &two_entries,
                    &int_item,
                    &core::iter::once("1"),
                    None
                )
                .is_ok()
        );
        assert!(checker.resource_failed());
        assert!(checker.list_enumeration_cache.borrow().get(&77).is_none());

        let (checker, _work) = with_work(1);
        assert!(
            checker
                .check_list_enumeration_cached(
                    Some(78),
                    &two_entries,
                    &int_item,
                    &core::iter::once("9"),
                    None
                )
                .is_err()
        );
        assert!(checker.resource_failed());
        assert!(checker.list_enumeration_cache.borrow().get(&78).is_none());

        // Pre-failed checker must not charge xpath_budget or push keys in list_enumeration_keys.
        let (checker, work) = with_work(10);
        checker.record_xpath_failure(&Error::resource_limit(Position::START));
        let keys = checker.list_enumeration_keys(&two_entries, &int_item, None);
        assert!(!keys.contains("1\u{0}"));
        assert_eq!(work.get(), 10);

        // Single-token entry with budget=1 kills saw_token deletion and charge_work(1->2).
        let one_entry = Facets {
            enumeration: vec!["1".into()],
            ..Facets::default()
        };
        let (checker, work) = with_work(1);
        let keys = checker.list_enumeration_keys(&one_entry, &int_item, None);
        assert!(keys.contains("1\u{0}"));
        assert!(!checker.resource_failed());
        assert_eq!(work.get(), 0);

        // Empty-token entry with budget=1 succeeds (kills !saw_token charge_work(1->2)).
        let blank_entry = Facets {
            enumeration: vec!["".into()],
            ..Facets::default()
        };
        let (checker, work) = with_work(1);
        let keys = checker.list_enumeration_keys(&blank_entry, &int_item, None);
        assert!(keys.contains(""));
        assert!(!checker.resource_failed());
        assert_eq!(work.get(), 0);
    }

    #[test]
    fn list_union_enumeration_mid_entry_and_union_cache_budgets_are_exact() {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("doc");
        let schema = Schema::new();
        let with_work = |units: u64| {
            let work = Arc::new(crate::U64Cell::new(units));
            let mut checker = Checker::new(&schema, &doc);
            checker.xpath_budget = crate::xpath::MaterializationBudget::default()
                .with_operation_work_budget(Arc::clone(&work), "test");
            (checker, work)
        };
        let one_entry = Facets {
            enumeration: vec!["1".into()],
            ..Facets::default()
        };
        let two_entries = Facets {
            enumeration: vec!["1".into(), "2".into()],
            ..Facets::default()
        };

        // Mid-entry resource failure inside push_canonical_item stops before token 2.
        let mut bounded_int = SimpleType::atomic(BuiltIn::Int);
        bounded_int.facets.min_inclusive = Some("0".into());
        bounded_int.facets.prepare_bounds();
        let union_item = SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Inline(Arc::new(bounded_int.clone())),
                SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String))),
            ]),
            facets: Facets::default(),
            id_kind: super::super::IdKind::None,
            base: None,
        };
        let pair_entry = Facets {
            enumeration: vec!["1 2".into()],
            ..Facets::default()
        };
        let (checker, work) = with_work(10);
        checker.validation_work.set(0);
        let keys = checker.list_enumeration_keys(&pair_entry, &union_item, None);
        assert!(checker.resource_failed());
        assert!(!keys.contains("1\u{0}2\u{0}"));
        assert_eq!(work.get(), 9);

        // check_union_enumeration: cached hit with first=0 matching only member 0; no caching on failure.
        let members = [
            SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Int))),
            SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String))),
        ];
        let (checker, _work) = with_work(10);
        assert!(
            checker
                .check_union_enumeration(Some(91), &members, 0, &one_entry, "01", None)
                .is_ok()
        );
        assert!(checker.union_enumeration_cache.borrow().get(&91).is_some());
        assert!(
            checker
                .check_union_enumeration(Some(91), &members, 0, &one_entry, "01", None)
                .is_ok()
        );

        let (checker, _work) = with_work(1);
        let _ = checker.check_union_enumeration(Some(92), &members, 0, &two_entries, "01", None);
        assert!(checker.resource_failed());
        assert!(checker.union_enumeration_cache.borrow().get(&92).is_none());

        // union_enumeration_keys: pre-failed skips members; budget=1 succeeds for 1 member x 1 entry;
        // mid-entry resource failure breaks before entry 2.
        let (checker, work) = with_work(10);
        checker.record_xpath_failure(&Error::resource_limit(Position::START));
        let keys = checker.union_enumeration_keys(&members, &one_entry, None);
        assert!(keys.is_empty());
        assert_eq!(work.get(), 10);

        let (checker, work) = with_work(1);
        let keys = checker.union_enumeration_keys(&members[..1], &one_entry, None);
        assert!(!checker.resource_failed());
        assert_eq!(keys.len(), 1);
        assert!(keys[0].contains("1"));
        assert_eq!(work.get(), 0);

        let bounded_members = [SimpleRef::Inline(Arc::new(bounded_int))];
        let (checker, work) = with_work(10);
        checker.validation_work.set(0);
        let _ = checker.union_enumeration_keys(&bounded_members, &two_entries, None);
        assert!(checker.resource_failed());
        assert_eq!(work.get(), 9);
    }
}
#[cfg(test)]
#[path = "facets_campaign_tests.rs"]
mod campaign_tests;
