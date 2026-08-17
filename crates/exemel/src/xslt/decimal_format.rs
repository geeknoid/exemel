//! XSLT type `DecimalFormat` and the `format-number`/`xsl:number` formatting it drives.

use crate::xpath::MaterializationBudget;
use crate::xslt::round_to::RoundTo;
use crate::{Error, Position, Result};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::iter;
use core::num::NonZeroUsize;
use core::{fmt, mem};

fn charge_budget(
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
    bytes: usize,
) -> Result<()> {
    if let Some(meter) = work_meter {
        meter(u64::try_from(bytes).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "A real usize byte count always fits u64 on supported pointer widths, so this conversion fallback is unreachable.")]
            u64::MAX,
        ))?;
    }
    budget.charge(bytes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DecimalFormat {
    pub(super) decimal_separator: char,
    pub(super) grouping_separator: char,
    pub(super) percent: char,
    pub(super) per_mille: char,
    pub(super) zero_digit: char,
    pub(super) digit: char,
    pub(super) pattern_separator: char,
    pub(super) minus_sign: char,
    pub(super) nan: CompactString,
    pub(super) infinity: CompactString,
}

#[derive(Debug)]
pub(super) struct ParsedNumberPicture {
    numeric: ParsedNumericPicture,
    positive: ParsedAffix,
    negative: Option<ParsedAffix>,
}

#[derive(Debug)]
struct ParsedNumericPicture {
    max_frac: usize,
    min_frac: usize,
    min_int: usize,
    grouping: Option<usize>,
}

#[derive(Debug)]
struct ParsedAffix {
    prefix: String,
    suffix: String,
    scale: f64,
}

/// A picture is cached only when it misses twice within the last 8 misses, so one-off pictures
/// never fill the cache. More slots admit more pictures but lengthen the linear scan.
const RECENT_PICTURES: usize = 8;

/// Cached parsed pictures, which describe number formats.
/// The cache stores a picture only after it sees its identity/picture pair twice.
///
/// Report stylesheets reuse a small set of pictures, while generated pictures are often one-offs.
/// This delay avoids storing each one-off picture and its parsed strings when the next call will not reuse them.
#[derive(Default)]
pub(super) struct NumberPictureCache {
    default: BTreeMap<String, Arc<ParsedNumberPicture>>,
    named: BTreeMap<String, BTreeMap<String, Arc<ParsedNumberPicture>>>,
    recent: [u64; RECENT_PICTURES],
    recent_len: usize,
    recent_next: usize,
}

impl NumberPictureCache {
    pub(super) fn charge_insertion(
        &self,
        identity: Option<&str>,
        picture: &str,
        parsed: &ParsedNumberPicture,
        budget: &crate::xpath::MaterializationBudget,
    ) -> Result<()> {
        budget.charge_map_entry::<String, Arc<ParsedNumberPicture>>()?;
        budget.charge(picture.len())?;
        budget.charge(mem::size_of::<ParsedNumberPicture>() + 2 * mem::size_of::<usize>())?;
        for affix in iter::once(&parsed.positive).chain(parsed.negative.iter()) {
            budget.charge(affix.prefix.capacity())?;
            budget.charge(affix.suffix.capacity())?;
        }
        if let Some(name) = identity
            && !self.named.contains_key(name)
        {
            budget.charge_map_entry::<String, BTreeMap<String, Arc<ParsedNumberPicture>>>()?;
            budget.charge(name.len())?;
        }
        Ok(())
    }

    pub(super) fn get(
        &self,
        identity: Option<&str>,
        picture: &str,
    ) -> Option<Arc<ParsedNumberPicture>> {
        match identity {
            Some(name) => self.named.get(name)?.get(picture).map(Arc::clone),
            None => self.default.get(picture).map(Arc::clone),
        }
    }

    pub(super) fn record_miss(&mut self, identity: Option<&str>, picture: &str) -> bool {
        let fingerprint = picture_fingerprint(identity, picture);
        if self.recent[..self.recent_len].contains(&fingerprint) {
            return true;
        }
        self.recent[self.recent_next] = fingerprint;
        self.recent_next = (self.recent_next + 1) % RECENT_PICTURES;
        self.recent_len = self.recent_len.saturating_add(1).min(RECENT_PICTURES);
        false
    }

    pub(super) fn insert(
        &mut self,
        identity: Option<&str>,
        picture: &str,
        parsed: ParsedNumberPicture,
    ) -> Arc<ParsedNumberPicture> {
        let parsed = Arc::new(parsed);
        match identity {
            Some(name) => {
                self.named
                    .entry(name.to_string())
                    .or_default()
                    .insert(picture.to_string(), Arc::clone(&parsed));
            }
            None => {
                self.default
                    .insert(picture.to_string(), Arc::clone(&parsed));
            }
        }
        parsed
    }
}

fn picture_fingerprint(identity: Option<&str>, picture: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut add = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    match identity {
        Some(name) => {
            add(&[1]);
            add(name.as_bytes());
        }
        None => add(&[0]),
    }
    add(&[0xff]);
    add(picture.as_bytes());
    hash
}

impl Default for DecimalFormat {
    fn default() -> Self {
        Self {
            decimal_separator: '.',
            grouping_separator: ',',
            percent: '%',
            per_mille: '‰',
            zero_digit: '0',
            digit: '#',
            pattern_separator: ';',
            minus_sign: '-',
            nan: "NaN".into(),
            infinity: "Infinity".into(),
        }
    }
}

pub(super) fn parse_decimal_format(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
) -> DecimalFormat {
    let mut df = DecimalFormat::default();
    set_char(
        node.stylesheet_attribute("decimal-separator"),
        &mut df.decimal_separator,
    );
    set_char(
        node.stylesheet_attribute("grouping-separator"),
        &mut df.grouping_separator,
    );
    set_char(node.stylesheet_attribute("percent"), &mut df.percent);
    set_char(node.stylesheet_attribute("per-mille"), &mut df.per_mille);
    set_char(node.stylesheet_attribute("zero-digit"), &mut df.zero_digit);
    set_char(node.stylesheet_attribute("digit"), &mut df.digit);
    set_char(
        node.stylesheet_attribute("pattern-separator"),
        &mut df.pattern_separator,
    );
    set_char(node.stylesheet_attribute("minus-sign"), &mut df.minus_sign);
    if let Some(nan) = node.stylesheet_attribute("NaN") {
        df.nan = nan.into();
    }
    if let Some(infinity) = node.stylesheet_attribute("infinity") {
        df.infinity = infinity.into();
    }
    df
}

fn set_char(attr: Option<&str>, slot: &mut char) {
    if let Some(c) = attr.and_then(|s| s.chars().next()) {
        *slot = c;
    }
}

/// Make sure that an `xsl:decimal-format` element follows XSLT 1.0 §12.3.
/// Each single-character control attribute must contain exactly one character when present.
/// These attributes are `decimal-separator`, `grouping-separator`, `percent`, `per-mille`, `zero-digit`, `digit`, `pattern-separator`, and `minus-sign`.
pub(super) fn validate_decimal_format(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
) -> Result<()> {
    const SINGLE_CHAR: &[&str] = &[
        "decimal-separator",
        "grouping-separator",
        "percent",
        "per-mille",
        "zero-digit",
        "digit",
        "pattern-separator",
        "minus-sign",
    ];
    for name in SINGLE_CHAR {
        if let Some(value) = node.stylesheet_attribute(name)
            && value.chars().count() != 1
        {
            let mut msg = String::from("xsl:decimal-format ");
            msg.push_str(name);
            msg.push_str(" must be a single character");
            return Err(Error::well_formedness(Position::START).with_context(msg));
        }
    }
    Ok(())
}

/// Make sure that a `format-number` picture string follows XSLT 1.0 §12.3 (the JDK `DecimalFormat` subset).
/// Returns an error for a malformed picture.
/// Errors include more than two sub-patterns, more than one decimal separator, out-of-order optional/zero digit runs, or number digits split across a literal.
/// All special characters come from `df`, so the function honors a custom `xsl:decimal-format`.
/// XSLT 1.0 §12.3 prohibits the currency sign, including inside quoted literals.
pub(super) fn validate_number_picture(picture: &str, df: &DecimalFormat) -> Result<()> {
    if picture.contains('\u{a4}') {
        return Err(picture_error(
            "currency signs are not allowed in format-number pictures",
        ));
    }
    let mut count = 1;
    let mut in_quote = false;
    for c in picture.chars() {
        if c == '\'' {
            in_quote = !in_quote;
        } else if c == df.pattern_separator && !in_quote {
            count += 1;
        }
    }
    if count > 2 {
        return Err(picture_error(
            "a format-number picture has at most two sub-patterns",
        ));
    }
    let mut sub = String::new();
    in_quote =
        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The default bool value is exactly false.")]
        false;
    for c in picture.chars() {
        if c == '\'' {
            in_quote = !in_quote;
            sub.push(c);
        } else if c == df.pattern_separator && !in_quote {
            validate_subpicture(&sub, df)?;
            sub.clear();
        } else {
            sub.push(c);
        }
    }
    validate_subpicture(&sub, df)
}

fn picture_error(msg: &str) -> Error {
    Error::well_formedness(Position::START).with_context(msg)
}

/// Make sure that one `format-number` sub-pattern is valid (one side of the `positive;negative` pair).
fn validate_subpicture(sub: &str, df: &DecimalFormat) -> Result<()> {
    let mut in_quote = false;
    let mut seen_number = false; // any number-region character seen
    let mut ended_number = false; // a literal has closed the number region
    let mut seen_decimal = false;
    let mut in_fraction = false;
    let mut int_seen_zero = false; // integer part: a zero-digit has appeared
    let mut frac_seen_optional = false; // fraction part: an optional-digit has appeared
    for c in sub.chars() {
        if c == '\'' {
            in_quote = !in_quote;
            ended_number |= seen_number;
            continue;
        }
        if in_quote {
            continue;
        }
        let is_number = c == df.digit
            || c == df.zero_digit
            || c == df.grouping_separator
            || c == df.decimal_separator;
        if !is_number {
            ended_number |= seen_number;
            continue;
        }
        if ended_number {
            return Err(picture_error(
                "format-number digits are split across a literal",
            ));
        }
        seen_number = true;
        if c == df.decimal_separator {
            if seen_decimal && df.decimal_separator != df.grouping_separator {
                return Err(picture_error(
                    "more than one decimal separator in a format-number picture",
                ));
            }
            seen_decimal = true;
            in_fraction = true;
        } else if c == df.zero_digit {
            if in_fraction {
                if frac_seen_optional {
                    return Err(picture_error(
                        "a zero-digit follows an optional-digit in a format-number fraction",
                    ));
                }
            } else {
                int_seen_zero = true;
            }
        } else if c == df.digit {
            if in_fraction {
                frac_seen_optional = true;
            } else if int_seen_zero {
                return Err(picture_error(
                    "an optional-digit follows a zero-digit in a format-number integer",
                ));
            }
        }
    }
    Ok(())
}

#[inline(never)]
pub(super) fn parse_number_picture(
    picture: &str,
    df: &DecimalFormat,
) -> Result<ParsedNumberPicture> {
    parse_number_picture_budgeted(
        picture,
        df,
        &MaterializationBudget::new(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Every reachable &str has length at most isize::MAX = (usize::MAX - 1) / 2, so picture.len().saturating_mul(2).max(1) never exceeds usize::MAX - 1.")]
            usize::MAX,
        ),
        None,
    )
}

#[inline(never)]
pub(super) fn parse_number_picture_budgeted(
    picture: &str,
    df: &DecimalFormat,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<ParsedNumberPicture> {
    charge_budget(budget, work_meter, picture.len().saturating_mul(2).max(1))?;
    validate_number_picture(picture, df)?;
    let subs = split_unquoted(picture, df.pattern_separator);
    let positive_pic = subs.first().map_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "split_unquoted always pushes cur after its scan, even for empty input. subs therefore always has at least one element, so subs.first() is Some and map_or never evaluates/selects this fallback literal. The replacement cannot affect parsing or allocation.")]
        "",
        String::as_str,
    );
    let negative_pic = subs.get(1).map(String::as_str);
    let (prefix, numeric, suffix) = parse_subpattern(positive_pic, df);
    let positive = ParsedAffix {
        prefix,
        suffix,
        scale: subpattern_scale(positive_pic, df),
    };
    let negative = negative_pic
        .map(|subpattern| {
            let (prefix, _, suffix) = parse_subpattern(subpattern, df);
            ParsedAffix {
                prefix,
                suffix,
                scale: subpattern_scale(subpattern, df),
            }
        })
        // Keep libxslt's explicit empty negative affix. Identical nonempty
        // subpatterns still use the configured minus sign.
        .filter(|negative| {
            negative_pic == Some("")
                || negative.prefix != positive.prefix
                || negative.suffix != positive.suffix
        });
    Ok(ParsedNumberPicture {
        numeric: parse_numeric_picture(&numeric, df),
        positive,
        negative,
    })
}

fn subpattern_scale(subpattern: &str, df: &DecimalFormat) -> f64 {
    if contains_unquoted(subpattern, df.percent) {
        100.0
    } else if contains_unquoted(subpattern, df.per_mille) {
        1000.0
    } else {
        1.0
    }
}

fn parse_numeric_picture(numeric: &str, df: &DecimalFormat) -> ParsedNumericPicture {
    // With equal separators, libxslt treats the first as decimal and counts
    // fractional placeholders across subsequent occurrences.
    let (int_pat, frac_pat) = numeric
        .split_once(df.decimal_separator)
        .unwrap_or((numeric, ""));
    ParsedNumericPicture {
        max_frac: frac_pat
            .chars()
            .filter(|&c| c == df.digit || c == df.zero_digit)
            .count(),
        min_frac: frac_pat.chars().filter(|&c| c == df.zero_digit).count(),
        min_int: int_pat.chars().filter(|&c| c == df.zero_digit).count(),
        grouping: grouping_size(int_pat, df),
    }
}

#[cfg(test)]
pub(super) fn format_decimal(n: f64, picture: &ParsedNumberPicture, df: &DecimalFormat) -> String {
    format_decimal_budgeted(
        n,
        picture,
        df,
        &MaterializationBudget::new(usize::MAX),
        None,
    )
    .expect("unbounded format_decimal cannot fail")
}

pub(super) fn format_decimal_budgeted(
    n: f64,
    picture: &ParsedNumberPicture,
    df: &DecimalFormat,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    if n.is_nan() {
        charge_budget(budget, work_meter, df.nan.len())?;
        return Ok(df.nan.to_string());
    }
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Every ParsedAffix scale is strictly positive and finite (1.0, 100.0, or 1000.0), so any infinite n still yields infinite scaled with zero side effects or charges in between and enters the identical scaled.is_infinite() handler immediately below.")]
    n.is_infinite() {
        let sign_len = usize::from(n.is_sign_negative()) * df.minus_sign.len_utf8();
        let total = sign_len.saturating_add(df.infinity.len());
        charge_budget(budget, work_meter, total)?;
        let mut out = String::with_capacity(total);
        if n.is_sign_negative() {
            out.push(df.minus_sign);
        }
        out.push_str(&df.infinity);
        return Ok(out);
    }
    let signed = if n.is_sign_negative() {
        picture.negative.as_ref().unwrap_or(&picture.positive)
    } else {
        &picture.positive
    };
    let scaled = n.abs() * signed.scale;
    if scaled.is_infinite() {
        let sign_len = usize::from(n.is_sign_negative()) * df.minus_sign.len_utf8();
        let total = sign_len.saturating_add(df.infinity.len());
        charge_budget(budget, work_meter, total)?;
        let mut out = String::with_capacity(total);
        if n.is_sign_negative() {
            out.push(df.minus_sign);
        }
        out.push_str(&df.infinity);
        return Ok(out);
    }
    let number = scaled.round_to(picture.numeric.max_frac);
    // A value that rounds to zero, negative zero included, takes the positive form under either
    // picture shape.
    let negative = n.is_sign_negative() && number != 0.0;
    let affix = if negative { signed } else { &picture.positive };
    let mut formatted =
        format_fixed_parsed_budgeted(number, &picture.numeric, df, budget, work_meter)?;
    translate_zero_digit_budgeted(&mut formatted, df.zero_digit, budget, work_meter)?;
    let sign_len = usize::from(negative && picture.negative.is_none()) * df.minus_sign.len_utf8();
    let total = sign_len
        .saturating_add(affix.prefix.len())
        .saturating_add(formatted.len())
        .saturating_add(affix.suffix.len());
    charge_budget(budget, work_meter, total)?;
    let mut out = String::with_capacity(total);
    if negative && picture.negative.is_none() {
        out.push(df.minus_sign);
    }
    out.push_str(&affix.prefix);
    out.push_str(&formatted);
    out.push_str(&affix.suffix);
    Ok(out)
}

/// Split a `format-number` picture on a separator character, ignoring separators that fall inside a
/// single-quoted (JDK escape) region.
fn split_unquoted(picture: &str, sep: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for c in picture.chars() {
        if c == '\'' {
            in_quote = !in_quote;
            cur.push(c);
        } else if c == sep && !in_quote {
            parts.push(mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    parts.push(cur);
    parts
}

/// Whether `picture` contains `ch` outside a single-quoted region.
fn contains_unquoted(picture: &str, ch: char) -> bool {
    let mut in_quote = false;
    for c in picture.chars() {
        if c == '\'' {
            in_quote = !in_quote;
        } else if c == ch && !in_quote {
            return true;
        }
    }
    false
}

/// Parse one JDK subpattern into `(prefix, numeric, suffix)`.
/// The numeric part is the longest run of unquoted digit, grouping, and decimal pattern characters.
/// The prefix and suffix are literal text with single-quote escapes removed.
/// `''` is a literal apostrophe, and `'x'` is a literal `x`.
fn parse_subpattern(pic: &str, df: &DecimalFormat) -> (String, String, String) {
    let mut in_quote = false;
    let mut first = None;
    let mut last_end = None;
    for (byte_idx, c) in pic.char_indices() {
        if c == '\'' {
            in_quote = !in_quote;
        } else if !in_quote && is_picture_digit(c, df) {
            if first.is_none() {
                first = Some(byte_idx);
            }
            last_end = Some(byte_idx + c.len_utf8());
        }
    }
    match (first, last_end) {
        (Some(f), Some(l)) => (
            unwrap_quotes(&pic[..f]),
            pic[f..l].to_string(),
            unwrap_quotes(&pic[l..]),
        ),
        // No digit characters: the whole subpattern is a literal prefix, numeric defaults to "0".
        _ => (unwrap_quotes(pic), "0".to_string(), String::new()),
    }
}

/// Remove JDK single-quote escapes from a `format-number` prefix/suffix: `''` becomes a literal
/// apostrophe and `'x'` becomes the literal characters between the quotes.
fn unwrap_quotes(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.peek() == Some(&'\'') {
                out.push('\'');
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn is_picture_digit(c: char, df: &DecimalFormat) -> bool {
    c == df.digit || c == df.zero_digit || c == df.decimal_separator || c == df.grouping_separator
}

#[cfg(test)]
fn format_fixed(n: f64, numeric: &str, df: &DecimalFormat) -> String {
    format_fixed_parsed_budgeted(
        n,
        &parse_numeric_picture(numeric, df),
        df,
        &MaterializationBudget::new(usize::MAX),
        None,
    )
    .expect("unbounded format_fixed cannot fail")
}

fn format_fixed_parsed_budgeted(
    n: f64,
    numeric: &ParsedNumericPicture,
    df: &DecimalFormat,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    let raw = format_with_precision_budgeted(n, numeric.max_frac, budget, work_meter)?;
    let (mut int_s, mut frac_s) = raw.split_once('.').map_or_else(
        || (raw.clone(), String::new()),
        |(i, f)| (i.to_string(), f.to_string()),
    );
    // A '#' does not force an integer digit (for example, .00 renders 0.12 as .12).
    while
    // #[gamma::skip(logical.and_remove_left, relational.gt_to_ge, tag = "equivalent", reason = "raw is unpadded decimal formatting: a leading zero is its sole integer digit. Any extra removal here only removes that zero; the immediately following minimum-width padding restores exactly the required zero digits. For min_int zero the original already removes it. No meter or callback observes this constant extra removal.")]
    int_s.len() > numeric.min_int && int_s.starts_with('0') {
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Removing the leading zero is the loop's only progress step.")]
        int_s.remove(0);
    }
    if
    // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "At equal integer widths the padding count is zero, so copying through padded preserves the same digits.")]
    int_s.len() < numeric.min_int {
        charge_budget(budget, work_meter, numeric.min_int)?;
        let mut padded = String::with_capacity(numeric.min_int);
        padded.extend(iter::repeat_n('0', numeric.min_int - int_s.len()));
        padded.push_str(&int_s);
        int_s = padded;
    }
    while frac_s.len() > numeric.min_frac && frac_s.ends_with('0') {
        let _ = frac_s.pop();
    }
    if let Some(grouping) = numeric.grouping {
        int_s =
            apply_grouping_budgeted(&int_s, grouping, df.grouping_separator, budget, work_meter)?;
    }
    if frac_s.is_empty() {
        // A pattern that shows neither an integer nor a fractional digit (e.g. `#` on 0) still
        // renders a single zero rather than the empty string.
        if int_s.is_empty() {
            Ok("0".to_string())
        } else {
            Ok(int_s)
        }
    } else {
        let mut out = int_s;
        out.push(df.decimal_separator);
        out.push_str(&frac_s);
        Ok(out)
    }
}

#[cfg(test)]
fn format_with_precision(n: f64, precision: usize) -> String {
    format_with_precision_budgeted(n, precision, &MaterializationBudget::new(usize::MAX), None)
        .expect("unbounded format_with_precision cannot fail")
}

fn format_with_precision_budgeted(
    n: f64,
    precision: usize,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    // Every finite f64 has an exact decimal expansion within 1074 fractional digits.
    let bounded = precision.min(
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every finite f64 has an exact decimal expansion within 1074 fractional digits. Raising the formatter bound to 1075 merely formats one exact trailing zero instead of appending that same zero afterward. Nonfinite formatting is unchanged and the output allocation/work policy is not charged here.")]
        1074,
    );
    charge_budget(budget, work_meter, bounded)?;
    let mut s = String::new();
    let _ = fmt::write(&mut s, format_args!("{n:.bounded$}"));
    let extra_digits = s.len().saturating_sub(bounded);
    if extra_digits > 0 {
        charge_budget(budget, work_meter, extra_digits)?;
    }
    if
    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "precision.min(1074) never exceeds precision. Any newly entered zero-extension branch therefore has precision == bounded and appends exactly zero characters. The finite guard and formatting result remain unchanged.")]

    // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "precision.min(1074) never exceeds precision. Any newly entered zero-extension branch therefore has precision == bounded and appends exactly zero characters. The finite guard and formatting result remain unchanged.")]
    precision > bounded && n.is_finite() {
        let trailing = precision - bounded;
        charge_budget(budget, work_meter, trailing)?;
        s.extend(iter::repeat_n('0', trailing));
    }
    Ok(s)
}

fn grouping_size(int_pat: &str, df: &DecimalFormat) -> Option<usize> {
    let pos = int_pat.rfind(df.grouping_separator)?;
    let size = int_pat[pos + df.grouping_separator.len_utf8()..]
        .chars()
        .filter(|&c| c == df.digit || c == df.zero_digit)
        .count();
    (size > 0).then_some(size)
}

fn apply_grouping_budgeted(
    s: &str,
    grouping: usize,
    sep: char,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    let char_count = s.len();
    // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    let sep_count = char_count.saturating_sub(1) / grouping;
    let total = s
        .len()
        .saturating_add(sep_count.saturating_mul(sep.len_utf8()));
    charge_budget(budget, work_meter, total)?;
    let mut out = String::with_capacity(total);
    for (i, b) in s.bytes().enumerate() {
        if i > 0 && (char_count - i).is_multiple_of(grouping) {
            out.push(sep);
        }
        out.push(char::from(b));
    }
    Ok(out)
}

#[cfg(test)]
pub(super) fn apply_grouping_to_digit_runs(s: &str, grouping: usize, sep: char) -> String {
    apply_grouping_to_digit_runs_budgeted(
        s,
        grouping,
        sep,
        &MaterializationBudget::new(usize::MAX),
        None,
    )
    .expect("unbounded apply_grouping_to_digit_runs cannot fail")
}

pub(super) fn apply_grouping_to_digit_runs_budgeted(
    s: &str,
    grouping: usize,
    sep: char,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    let grouping = NonZeroUsize::new(grouping);
    let sep_len = sep.len_utf8();
    let extra = grouping.map_or(0, |size| {
        s.split(|c: char| !c.is_ascii_digit())
            .map(|digits| digits.len().saturating_sub(1) / size)
            .fold(0usize, |acc, n| {
                acc.saturating_add(n.saturating_mul(sep_len))
            })
    });
    let total = s.len().saturating_add(extra);
    charge_budget(budget, work_meter, total)?;
    let mut out = String::with_capacity(total);
    for part in s.split_inclusive(|c: char| !c.is_ascii_digit()) {
        let digits = part.trim_end_matches(|c: char| !c.is_ascii_digit());
        for (index, digit) in digits.bytes().enumerate() {
            if index > 0
                && grouping.is_some_and(|size| (digits.len() - index).is_multiple_of(size.get()))
            {
                out.push(sep);
            }
            out.push(char::from(digit));
        }
        out.push_str(&part[digits.len()..]);
    }
    Ok(out)
}

#[cfg(test)]
fn translate_zero_digit(s: &mut String, zero: char) {
    translate_zero_digit_budgeted(s, zero, &MaterializationBudget::new(usize::MAX), None)
        .expect("unbounded translate_zero_digit cannot fail");
}

fn translate_zero_digit_budgeted(
    s: &mut String,
    zero: char,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<()> {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When zero is ASCII 0, the full mapping loop maps each ASCII digit back to the same digit and copies every nondigit unchanged. Removing only this shortcut changes allocation, not the resulting text, and this helper has no work/allocation meter.")]
    zero == '0' {
        return Ok(());
    }
    let base = u32::from(zero);
    let out_len: usize = s
        .chars()
        .map(|c| {
            c.to_digit(10)
                .and_then(|d| char::from_u32(base + d))
                .unwrap_or(c)
                .len_utf8()
        })
        // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        .fold(0usize, usize::saturating_add);
    charge_budget(budget, work_meter, out_len)?;
    let mut out = String::with_capacity(out_len);
    for c in s.chars() {
        if let Some(d) = c.to_digit(10)
            && let Some(mapped) = char::from_u32(base + d)
        {
            out.push(mapped);
            continue;
        }
        out.push(c);
    }
    *s = out;
    Ok(())
}

#[cfg(test)]
fn format_number_token(value: i64, token: &str) -> String {
    let mut out = String::new();
    format_number_token_into(
        value,
        token,
        &mut out,
        &MaterializationBudget::new(usize::MAX),
        None,
    )
    .expect("unbounded format_number_token cannot fail");
    out
}

fn format_number_token_into(
    value: i64,
    token: &str,
    output: &mut String,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<()> {
    match token {
        "a" => {
            let rendered = alpha_number(value, false);
            // #[gamma::skip(expr.decrement, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            charge_budget(budget, work_meter, rendered.len())?;
            output.push_str(&rendered);
        }
        "A" => {
            let rendered = alpha_number(value, true);
            charge_budget(budget, work_meter, rendered.len())?;
            output.push_str(&rendered);
        }
        "i" => {
            let rendered = roman_number(value, false);
            charge_budget(budget, work_meter, rendered.len())?;
            output.push_str(&rendered);
        }
        "I" => {
            let rendered = roman_number(value, true);
            charge_budget(budget, work_meter, rendered.len())?;
            output.push_str(&rendered);
        }
        token if decimal_number_token(token) => {
            let width = token.len();
            let digits = value.unsigned_abs();
            let digit_count = usize::try_from(digits.checked_ilog10().map_or(1, |log| log + 1))
                .expect("a u64 has at most twenty decimal digits");
            let pad = width.saturating_sub(digit_count);
            let total = usize::from(value < 0)
                .saturating_add(pad)
                .saturating_add(digit_count);
            charge_budget(budget, work_meter, total)?;
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "String::reserve is only a capacity pre-allocation hint; the subsequent push/extend/write produce the identical string and budget charge.")]
            output.reserve(total);
            if value < 0 {
                output.push('-');
            }
            output.extend(iter::repeat_n('0', pad));
            let _ = fmt::write(output, format_args!("{digits}"));
        }
        _ => {
            let rendered = value.to_string();
            charge_budget(budget, work_meter, rendered.len())?;
            output.push_str(&rendered);
        }
    }
    Ok(())
}

fn decimal_number_token(token: &str) -> bool {
    token
        .strip_suffix('1')
        .is_some_and(|prefix| prefix.bytes().all(|byte| byte == b'0'))
}

/// Format a list of numbers using an `xsl:number` format string (§7.7.1).
/// The format alternates format tokens (alphanumeric runs) and separator tokens (all other characters).
/// It can have a leading prefix and trailing suffix.
/// Each number uses the format token at its position. The last format token repeats.
/// Matching separators join the numbers. The last separator, or `.`, repeats.
#[cfg(test)]
pub(super) fn format_number_list(values: &[i64], format: &str) -> String {
    format_number_list_prepared(values, &super::number_format::NumberFormat::new(format))
}

#[cfg(test)]
pub(super) fn format_number_list_prepared(
    values: &[i64],
    format: &super::number_format::NumberFormat,
) -> String {
    format.render(values, |value, token| format_number_token(*value, token))
}

#[cfg(test)]
fn format_number_value(value: f64, format: &str) -> String {
    let budget = MaterializationBudget::new(usize::MAX);
    format_number_value_budgeted(value, format, &budget, None).unwrap_or_default()
}

pub(super) fn format_number_list_budgeted(
    values: &[i64],
    format: &str,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    let plan = super::number_format::NumberFormat::new_budgeted(format, budget, work_meter)?;
    format_number_list_prepared_budgeted(values, &plan, budget, work_meter)
}

pub(super) fn format_number_list_prepared_budgeted(
    values: &[i64],
    format: &super::number_format::NumberFormat,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    format.try_render(values, budget, work_meter, |value, token, out| {
        format_number_token_into(*value, token, out, budget, work_meter)
    })
}

pub(super) fn format_number_value_budgeted(
    value: f64,
    format: &str,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    let plan = super::number_format::NumberFormat::new_budgeted(format, budget, work_meter)?;
    format_number_value_prepared_budgeted(value, &plan, budget, work_meter)
}

pub(super) fn format_number_value_prepared_budgeted(
    value: f64,
    format: &super::number_format::NumberFormat,
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
) -> Result<String> {
    if value < 9_223_372_036_854_775_808.0 {
        return format_number_list_prepared_budgeted(&[value as i64], format, budget, work_meter);
    }
    let decimal = format!("{value:.0}");
    format.try_render(
        &[decimal],
        budget,
        work_meter,
        |digits, token, out| match token {
            "a" => {
                let rendered = alpha_decimal(digits, false);
                charge_budget(budget, work_meter, rendered.len())?;
                out.push_str(&rendered);
                Ok(())
            }
            "A" => {
                let rendered = alpha_decimal(digits, true);
                charge_budget(budget, work_meter, rendered.len())?;
                out.push_str(&rendered);
                Ok(())
            }
            token if decimal_number_token(token) => {
                let width = token.len();
                let pad = width.saturating_sub(digits.len());
                let total = pad.saturating_add(digits.len());
                charge_budget(budget, work_meter, total)?;
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "String::reserve is only a capacity pre-allocation hint; the subsequent extend/push_str produce the identical string and budget charge.")]
                out.reserve(total);
                out.extend(iter::repeat_n('0', pad));
                out.push_str(digits);
                Ok(())
            }
            _ => {
                charge_budget(budget, work_meter, digits.len())?;
                out.push_str(digits);
                Ok(())
            }
        },
    )
}

fn alpha_decimal(decimal: &str, upper: bool) -> String {
    let mut digits: Vec<u8> = decimal.bytes().map(|digit| digit - b'0').collect();
    let mut letters = Vec::new();
    while digits.iter().any(|digit|
        // #[gamma::skip(relational.ne_to_eq, tag = "outofmem", reason = "Alphabetic division must stop when all decimal digits are zero; continuing at zero underflows the bijective decrement and grows letters.")]
        *digit !=
        // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Alphabetic division terminates only when all digits are zero, not one.")]
        0)
    {
        for digit in
            // #[gamma::skip(iter.remove_rev, tag = "outofmem", reason = "Bijective decrement must borrow from the least significant decimal digit before division.")]
            digits.iter_mut().rev()
        {
            if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "A nonzero decimal digit must terminate borrowing or the decimal number does not decrease.")]
            *digit != 0 {
                *digit -= 1;
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "Borrowing ends at the first nonzero digit; continuing can prevent the decimal number from decreasing.")]
                break;
            }
            *digit = 9;
        }
        let mut remainder =
            // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Long division starts with zero carry; a nonzero carry can keep the quotient nonzero indefinitely.")]
            0_u16;
        for digit in &mut digits {
            let value =
                // #[gamma::skip(arith.mul_to_add, tag = "outofmem", reason = "Decimal long division scales the carry by ten; addition can prevent quotient exhaustion and grow the output indefinitely.")]
                (remainder * 10)
                + u16::from(*digit);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Each digit must be replaced with its quotient so alphabetic division consumes the decimal number.")]
            *digit = u8::try_from(
                // #[gamma::skip(arith.div_to_rem, tag = "outofmem", reason = "Only the quotient decreases the decimal number; retaining remainders can keep alphabetic output growing indefinitely.")]
                value /
                // #[gamma::skip(literal.int_to_one, tag = "outofmem", reason = "Division by one cannot exhaust the decimal number in the alphabetic conversion loop.")]
                26,
            )
            .unwrap_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Long division has carry below 26 and decimal digit below 10, so value is at most 259 and its quotient fits u8.")]
                0,
            );
            remainder = value % 26;
        }
        letters.push(char::from(
            (if upper { b'A' } else { b'a' })
                + u8::try_from(remainder).unwrap_or(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The remainder modulo 26 is at most 25 and always fits u8.")]
                    0,
                ),
        ));
    }
    letters.into_iter().rev().collect()
}

fn alpha_number(value: i64, upper: bool) -> String {
    if value <= 0 {
        return value.to_string();
    }
    let mut n = value.unsigned_abs();
    let mut chars = Vec::new();
    while n > 0 {
        n -= 1;
        let base = if upper { b'A' } else { b'a' };
        chars.push(char::from(
            base + u8::try_from(n % 26).unwrap_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The remainder modulo 26 is at most 25 and always fits u8.")]
                0,
            ),
        ));
        n /= 26;
    }
    chars.iter().rev().collect()
}

fn roman_number(value: i64, upper: bool) -> String {
    if !(1..=3999).contains(&value) {
        return value.to_string();
    }
    let mut n = value;
    let mut out = String::new();
    for (val, sym) in [
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (1000, "M"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (900, "CM"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (500, "D"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (400, "CD"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (100, "C"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (90, "XC"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (50, "L"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (40, "XL"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (10, "X"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (9, "IX"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (5, "V"),
        // #[gamma::skip(literal.int_to_zero, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (4, "IV"),
        // #[gamma::skip(literal.int_decrement, tag = "outofmem", reason = "A zero Roman divisor repeatedly emits its symbol without reducing the number.")]
        (1, "I"),
    ] {
        while
        // #[gamma::skip(cond.negate, relational.ge_to_le, tag = "outofmem", reason = "The reversed exhaustion check emits symbols after the value is exhausted instead of terminating.")]
        n >= val {
            out.push_str(sym);
            // #[gamma::skip(assign.sub_to_add, stmt.delete_assign, tag = "outofmem", reason = "Not reducing the Roman remainder repeatedly appends the same symbol.")]
            n -= val;
        }
    }
    if upper { out } else { ascii_lower(&out) }
}

fn ascii_lower(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests unwrap known-good decimal format values"
    )]

    use super::{
        DecimalFormat, NumberPictureCache, RECENT_PICTURES, contains_unquoted, format_decimal,
        format_fixed, format_number_list, format_number_token, format_with_precision,
        grouping_size, is_picture_digit, parse_decimal_format, parse_number_picture,
        parse_subpattern, picture_fingerprint, split_unquoted, translate_zero_digit, unwrap_quotes,
        validate_decimal_format, validate_number_picture,
    };
    use crate::dom::LegacyNavigator;
    use crate::stream::adapters::StringEventReader;
    use alloc::collections::BTreeMap;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::sync::Arc;
    use alloc::vec;

    #[test]
    fn dec10_picture_cache_reports_each_late_retention_charge() {
        use crate::xpath::MaterializationBudget;
        use core::mem::size_of;
        let picture = "'prefix'000'suffix'";
        let parsed = parse_number_picture(picture, &DecimalFormat::default()).unwrap();
        let map_entry =
            16 * (size_of::<(String, Arc<super::ParsedNumberPicture>)>() + size_of::<usize>());
        let base = map_entry
            + picture.len()
            + size_of::<super::ParsedNumberPicture>()
            + 2 * size_of::<usize>();
        let prefix = parsed.positive.prefix.capacity();
        let suffix = parsed.positive.suffix.capacity();
        assert!(prefix > 0 && suffix > 0);
        let named_entry = 16
            * (size_of::<(
                String,
                super::BTreeMap<String, Arc<super::ParsedNumberPicture>>,
            )>() + size_of::<usize>());
        let cache = NumberPictureCache::default();
        for bytes in [
            base + prefix - 1,
            base + prefix + suffix - 1,
            base + prefix + suffix + named_entry - 1,
        ] {
            assert_eq!(
                cache
                    .charge_insertion(
                        Some("named"),
                        picture,
                        &parsed,
                        &MaterializationBudget::new(bytes),
                    )
                    .unwrap_err()
                    .context(),
                Some("XPath materialization budget exceeded")
            );
        }
        cache
            .charge_insertion(
                Some("named"),
                picture,
                &parsed,
                &MaterializationBudget::new(base + prefix + suffix + named_entry + 5),
            )
            .unwrap();
    }

    #[test]
    fn dec10_late_fixed_padding_and_disabled_grouping_keep_all_digits() {
        let df = DecimalFormat::default();
        for (number, picture, expected) in [
            (7.5, "000.00", "007.50"),
            (1234.0, "00000", "01234"),
            (0.25, "00.000", "00.250"),
        ] {
            let parsed = parse_number_picture(picture, &df).unwrap();
            assert_eq!(format_decimal(number, &parsed, &df), expected);
        }
        assert_eq!(
            super::apply_grouping_to_digit_runs("12345.6789/-12", 0, ','),
            "12345.6789/-12"
        );
    }

    #[test]
    fn dec10_number_padding_and_zero_grouping_preserve_exact_digit_runs() {
        let df = DecimalFormat::default();
        let parsed = parse_number_picture("00000", &df).unwrap();
        assert_eq!(format_decimal(12.0, &parsed, &df), "00012");
        assert_eq!(
            super::apply_grouping_to_digit_runs("12/345/67", 0, ','),
            "12/345/67"
        );
    }

    #[test]
    fn interrupted_campaign_distinct_negative_scaling_and_custom_zero_digits_do_not_leak() {
        let df = DecimalFormat::default();
        let picture = parse_number_picture("0;0%", &df).unwrap();
        assert_eq!(format_decimal(2.0, &picture, &df), "2");
        assert_eq!(format_decimal(-2.0, &picture, &df), "200%");
        assert_eq!(
            super::apply_grouping_to_digit_runs("123x45", 0, ','),
            "123x45"
        );
        let mut ascii = "203.04x".to_string();
        translate_zero_digit(&mut ascii, '0');
        assert_eq!(ascii, "203.04x");
        let mut arabic = "203.04x".to_string();
        translate_zero_digit(&mut arabic, '٠');
        assert_eq!(arabic, "٢٠٣.٠٤x");
        for (zero, expected) in [('x', "x\u{81}"), ('\0', "\0\t")] {
            let mut text = "09".to_string();
            translate_zero_digit(&mut text, zero);
            assert_eq!(text, expected);
        }
        let picture = parse_number_picture("0", &df).unwrap();
        assert_eq!(picture.numeric.max_frac, 0);
        assert_eq!(picture.numeric.min_frac, 0);
        assert!(picture.negative.is_none());
        let custom = DecimalFormat { digit: 'x', ..df };
        let picture = parse_number_picture("0", &custom).unwrap();
        assert_eq!(format_decimal(1.25, &picture, &custom), "1");
    }

    #[test]
    fn interrupted_campaign_picture_cache_charges_each_new_named_map_and_picture_byte() {
        use crate::xpath::MaterializationBudget;

        let df = DecimalFormat::default();
        let picture = "000.00";
        let parsed = parse_number_picture(picture, &df).unwrap();
        for identity in [None, Some("named")] {
            let cache = NumberPictureCache::default();
            let budget = MaterializationBudget::new(usize::MAX);
            cache
                .charge_insertion(identity, picture, &parsed, &budget)
                .unwrap();
            let charge = usize::MAX - budget.remaining();
            let expected =
                (size_of::<(String, Arc<super::ParsedNumberPicture>)>() + size_of::<usize>()) * 16
                    + picture.len()
                    + size_of::<super::ParsedNumberPicture>()
                    + 2 * size_of::<usize>()
                    + parsed.positive.prefix.capacity()
                    + parsed.positive.suffix.capacity()
                    + identity.map_or(0, |name| {
                        (size_of::<(String, BTreeMap<String, Arc<super::ParsedNumberPicture>>)>()
                            + size_of::<usize>())
                            * 16
                            + name.len()
                    });
            assert_eq!(charge, expected);
            for limit in [charge - 1, charge] {
                let budget = MaterializationBudget::new(limit);
                let result = cache.charge_insertion(identity, picture, &parsed, &budget);
                if limit == charge {
                    result.unwrap();
                    assert_eq!(budget.remaining(), 0);
                } else {
                    assert_eq!(
                        result.unwrap_err().category(),
                        crate::ErrorCategory::ResourceLimit
                    );
                }
            }
            let first_map_charge =
                (size_of::<(String, Arc<super::ParsedNumberPicture>)>() + size_of::<usize>()) * 16;
            let budget = MaterializationBudget::new(first_map_charge);
            assert_eq!(
                cache
                    .charge_insertion(identity, picture, &parsed, &budget)
                    .unwrap_err()
                    .category(),
                crate::ErrorCategory::ResourceLimit
            );
        }
    }

    #[test]
    fn interrupted_campaign_negative_suffix_and_per_mille_are_not_defaulted() {
        let df = DecimalFormat::default();
        for (number, format, expected) in [
            (-2.0, "0'x';0'y'", "2y"),
            (0.125, "0‰", "125‰"),
            (0.125, "0'‰'", "0‰"),
            (3.0, "00000", "00003"),
        ] {
            let picture = parse_number_picture(format, &df).unwrap();
            assert_eq!(format_decimal(number, &picture, &df), expected, "{format}");
        }
        assert_eq!(unwrap_quotes("a''''b"), "a''b");
    }

    #[test]
    fn interrupted_campaign_unknown_number_tokens_do_not_gain_zero_padding() {
        assert_eq!(format_number_list(&[7], "101"), "7");
        assert_eq!(
            super::format_number_value(9_223_372_036_854_775_808.0, "xxxxxxxxxxxxxxxxxxxx"),
            "9223372036854775808"
        );
    }

    #[test]
    fn interrupted_campaign_smallest_subnormal_keeps_its_last_exact_decimal_digit() {
        let text = format_with_precision(f64::from_bits(1), 1074);
        assert_eq!(text.len(), 1076);
        assert!(text.starts_with("0."));
        // 2^-1074 = 5^1074 / 10^1074; these are the final thirty digits of 5^1074.
        assert!(text.ends_with("538682506419718265533447265625"), "{text}");
    }

    #[test]
    fn interrupted_campaign_picture_misses_keep_named_and_default_identities_separate() {
        let mut cache = NumberPictureCache::default();
        assert!(!cache.record_miss(Some("named"), "0"));
        assert!(!cache.record_miss(None, "0"));
        assert!(cache.record_miss(Some("named"), "0"));
        assert!(cache.record_miss(None, "0"));
    }

    #[test]
    fn stopped_campaign_number_formats_preserve_padding_signs_and_affixes() {
        let df = DecimalFormat::default();
        let picture = parse_number_picture("000", &df).unwrap();
        assert_eq!(format_decimal(7.0, &picture, &df), "007");
        assert_eq!(format_decimal(f64::INFINITY, &picture, &df), "Infinity");
        assert_eq!(
            format_decimal(f64::NEG_INFINITY, &picture, &df),
            "-Infinity"
        );
        assert_eq!(format_number_token(-1, "1"), "-1");
        assert_eq!(format_number_token(i64::MIN, "1"), "-9223372036854775808");
        assert_eq!(
            super::apply_grouping_to_digit_runs("123x45", 0, ','),
            "123x45"
        );
        for (format, expected) in [
            (".1", ".7"),
            ("1", "7"),
            ("1.", "7."),
            ("(1)", "(7)"),
            (".", ".7."),
        ] {
            assert_eq!(format_number_list(&[7], format), expected, "{format}");
        }
        assert_eq!(
            validate_number_picture("0.0.0;0", &df)
                .unwrap_err()
                .context(),
            Some("more than one decimal separator in a format-number picture")
        );
    }

    #[test]
    fn quoted_picture_digits_and_zero_roman_numbers_keep_literal_semantics() {
        let df = DecimalFormat::default();
        validate_number_picture("'0'#", &df).unwrap();
        assert_eq!(
            format_decimal(7.0, &parse_number_picture("'0'#", &df).unwrap(), &df),
            "07"
        );
        assert!(validate_number_picture("0'0'0", &df).is_err());
        assert_eq!(format_number_token(0, "I"), "0");
        assert_eq!(format_number_token(0, "i"), "0");
        assert_eq!(format_number_token(1, "I"), "I");
    }

    #[test]
    fn quote_delimiters_override_custom_picture_separator_characters() {
        for (df, picture, expected) in [
            (
                DecimalFormat {
                    decimal_separator: '\'',
                    ..DecimalFormat::default()
                },
                "'prefix'#0",
                "prefix7",
            ),
            (
                DecimalFormat {
                    grouping_separator: '\'',
                    ..DecimalFormat::default()
                },
                "0'suffix'",
                "7suffix",
            ),
        ] {
            validate_number_picture(picture, &df).unwrap();
            let parsed = parse_number_picture(picture, &df).unwrap();
            assert_eq!(format_decimal(7.0, &parsed, &df), expected);
        }
    }

    #[test]
    fn number_picture_helpers_cover_quote_and_grouping_cases() {
        let df = DecimalFormat::default();

        assert_eq!(
            split_unquoted("a';'b;c", ';'),
            vec!["a';'b".to_string(), "c".to_string()]
        );
        assert!(!contains_unquoted("a';'b", ';'));
        assert!(contains_unquoted("a;b", ';'));

        assert_eq!(parse_subpattern("'USD' #,##0.00 'x'", &df).0, "USD ");
        assert_eq!(
            parse_subpattern("'#'0", &df),
            ("#".into(), "0".into(), String::new())
        );
        assert_eq!(
            parse_subpattern("literal", &df),
            ("literal".into(), "0".into(), String::new())
        );
        assert_eq!(unwrap_quotes("a''b'cd'"), "a'bcd");
        for c in [
            df.digit,
            df.zero_digit,
            df.decimal_separator,
            df.grouping_separator,
        ] {
            assert!(is_picture_digit(c, &df));
        }
        assert_eq!(format_fixed(0.0, "#", &df), "0");
        assert_eq!(format_fixed(0.12, "#.##", &df), ".12");
        assert_eq!(format_fixed(12.0, "0000", &df), "0012");
        assert_eq!(grouping_size(",", &df), None);
        assert_eq!(grouping_size("##,###", &df), Some(3));
        let mut odd_df = df;
        odd_df.grouping_separator = odd_df.digit;
        assert_eq!(grouping_size("0#00", &odd_df), Some(2));
        assert_eq!(format_number_token(0, "00"), "0");
        assert_eq!(format_number_token(0, "01"), "00");
        assert_eq!(format_number_list(&[1, 2, 3], "1-1/1"), "1-2/3");
    }

    #[test]
    fn number_picture_cache_admits_reuse_and_separates_format_identity() {
        let df = DecimalFormat::default();
        let mut cache = NumberPictureCache::default();
        let picture = "#,##0.00";

        assert!(cache.get(None, picture).is_none());
        assert!(!cache.record_miss(None, picture));
        assert!(cache.get(None, picture).is_none());
        assert!(cache.record_miss(None, picture));
        let parsed = parse_number_picture(picture, &df).unwrap();
        cache.insert(None, picture, parsed);

        assert!(cache.get(None, picture).is_some());
        assert!(cache.get(Some("named"), picture).is_none());
        let named_picture = "0.000";
        let named_parsed = parse_number_picture(named_picture, &df).unwrap();
        let inserted = cache.insert(Some("named"), named_picture, named_parsed);
        let retrieved = cache.get(Some("named"), named_picture).unwrap();
        assert!(Arc::ptr_eq(&inserted, &retrieved));
        assert!(cache.get(None, named_picture).is_none());
    }

    #[test]
    fn format_number_list_empty_and_tokenless_format() {
        assert_eq!(format_number_list(&[], "1"), "");
        // The only non-alphanumeric token is both the first and last token (§7.7.1).
        assert_eq!(format_number_list(&[3, 4], "-"), "-3.4-");
    }

    #[test]
    fn decimal_number_token_formats_many_values() {
        for value in [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
            25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46,
            47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68,
            69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90,
            91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109,
            110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126,
            127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143,
            144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160,
            161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177,
            178, 179, 180,
        ] {
            assert_eq!(format_number_token(value, "1"), value.to_string());
        }
    }

    #[test]
    fn picture_cache_fingerprints_and_ring_eviction_are_observable() {
        assert_eq!(picture_fingerprint(None, "0"), 0xd6c3_e818_69e7_98f0);
        assert_eq!(
            picture_fingerprint(Some("named"), "0"),
            0xbae8_d58b_6315_6446
        );
        assert_eq!(picture_fingerprint(None, "00"), 0xd67c_217b_f488_8e40);

        let mut cache = NumberPictureCache::default();
        for i in 0..RECENT_PICTURES {
            let picture = i.to_string();
            assert!(!cache.record_miss(None, &picture));
            assert!(cache.record_miss(None, &picture));
            assert_eq!(cache.recent_len, i + 1);
            assert_eq!(cache.recent_next, (i + 1) % RECENT_PICTURES);
        }
        assert!(!cache.record_miss(None, "replacement"));
        assert!(!cache.record_miss(None, "0"));
        assert!(cache.record_miss(None, "0"));
        assert_eq!(cache.recent_len, RECENT_PICTURES);
        assert_eq!(cache.recent_next, 2);
    }

    #[test]
    fn decimal_format_parsing_reads_every_custom_symbol() {
        use crate::xslt::stylesheet_document::StylesheetDocument;
        let doc = StylesheetDocument::parse(StringEventReader::from_str(
            r#"<xsl:decimal-format xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                decimal-separator="d" grouping-separator="g" percent="p" per-mille="m"
                zero-digit="z" digit="D" pattern-separator="s" minus-sign="n"
                NaN="not-a-number" infinity="forever"/>"#,
        ))
        .unwrap();
        let node = doc.document_element_handle().unwrap();
        let parsed = parse_decimal_format(crate::dom::NodeRef::new(&doc, node));
        assert_eq!(parsed.decimal_separator, 'd');
        assert_eq!(parsed.grouping_separator, 'g');
        assert_eq!(parsed.percent, 'p');
        assert_eq!(parsed.per_mille, 'm');
        assert_eq!(parsed.zero_digit, 'z');
        assert_eq!(parsed.digit, 'D');
        assert_eq!(parsed.pattern_separator, 's');
        assert_eq!(parsed.minus_sign, 'n');
        assert_eq!(parsed.nan, "not-a-number");
        assert_eq!(parsed.infinity, "forever");
    }

    #[test]
    fn decimal_picture_errors_identify_each_malformed_rule() {
        use crate::xslt::stylesheet_document::StylesheetDocument;
        let df = DecimalFormat::default();
        for (picture, expected) in [
            ("0;0;0", "at most two sub-patterns"),
            ("0'x'0", "digits are split across a literal"),
            ("0.0.0", "more than one decimal separator"),
            ("0.#0", "a zero-digit follows an optional-digit"),
            ("#0#", "an optional-digit follows a zero-digit"),
        ] {
            let error = validate_number_picture(picture, &df)
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{picture:?}: {error}");
        }

        let doc = StylesheetDocument::parse(StringEventReader::from_str(r#"<xsl:decimal-format xmlns:xsl="http://www.w3.org/1999/XSL/Transform" percent="too-long"/>"#))
        .unwrap();
        let error = validate_decimal_format(crate::dom::NodeRef::new(
            &doc,
            doc.document_element_handle().unwrap(),
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("xsl:decimal-format percent must be a single character"),
            "{error}"
        );
    }

    #[test]
    fn fixed_list_and_roman_formatting_boundaries_are_exact() {
        let df = DecimalFormat::default();
        assert_eq!(format_fixed(-12.5, "000.00", &df), "-12.50");
        assert_eq!(format_fixed(12_345.0, "#,##0", &df), "12,345");
        assert_eq!(format_fixed(1.234, "0.00", &df), "1.23");
        assert_eq!(format_number_list(&[], ""), "");
        assert_eq!(format_number_list(&[1], ""), "1");
        assert_eq!(format_number_list(&[1, 2, 3, 4], "1-a/A"), "1-b/C/D");
        assert_eq!(format_number_token(26, "a"), "z");
        assert_eq!(format_number_token(27, "a"), "aa");
        assert_eq!(format_number_token(26, "A"), "Z");
        assert_eq!(format_number_token(-12, "001"), "-012");
        assert_eq!(format_number_token(i64::MIN, "1"), i64::MIN.to_string());
        for token in ["a", "A"] {
            assert_eq!(format_number_token(0, token), "0");
            assert_eq!(format_number_token(-1, token), "-1");
        }

        for (value, expected) in [
            (4, "IV"),
            (5, "V"),
            (9, "IX"),
            (10, "X"),
            (40, "XL"),
            (50, "L"),
            (90, "XC"),
            (100, "C"),
            (400, "CD"),
            (500, "D"),
            (900, "CM"),
            (1000, "M"),
        ] {
            assert_eq!(format_number_token(value, "I"), expected, "{value}");
        }
    }

    #[test]
    fn parsed_affixes_quotes_grouping_and_zero_translation_are_exact() {
        let df = DecimalFormat::default();
        let picture = parse_number_picture("'P'0;'N'0", &df).unwrap();
        assert_eq!(format_decimal(2.0, &picture, &df), "P2");
        assert_eq!(format_decimal(-2.0, &picture, &df), "N2");
        assert_eq!(format_decimal(0.0, &picture, &df), "P0");
        let implicit_negative = parse_number_picture("0", &df).unwrap();
        assert_eq!(format_decimal(-2.0, &implicit_negative, &df), "-2");
        let unterminated_quote = parse_number_picture("'0;0", &df).unwrap();
        assert_eq!(format_decimal(2.0, &unterminated_quote, &df), "0;02");
        validate_number_picture("0;0'", &df).unwrap();
        let quoted_digit = parse_number_picture("'0'0", &df).unwrap();
        assert_eq!(format_decimal(2.0, &quoted_digit, &df), "02");
        validate_number_picture("#,##0", &df).unwrap();
        validate_number_picture("0,", &df).unwrap();
        assert_eq!(grouping_size("#,0", &df), Some(1));
        assert_eq!(format_fixed(12.0, "00", &df), "12");

        assert_eq!(unwrap_quotes("''"), "'");
        assert_eq!(unwrap_quotes("'a''b'"), "a'b");
        assert_eq!(
            super::apply_grouping_to_digit_runs("x12345y67", 3, ','),
            "x12,345y67"
        );
        assert_eq!(
            super::apply_grouping_to_digit_runs("x12345y67", 0, ','),
            "x12345y67"
        );
        assert_eq!(super::apply_grouping_to_digit_runs("", 3, ','), "");

        let mut ascii = "10.25".to_string();
        translate_zero_digit(&mut ascii, '0');
        assert_eq!(ascii, "10.25");
        let mut arabic = "90.25a".to_string();
        translate_zero_digit(&mut arabic, '٠');
        assert_eq!(arabic, "٩٠.٢٥a");

        assert_eq!(format_number_token(-1, "0"), "-1");
        assert_eq!(format_number_list(&[], "-1-"), "");
        assert_eq!(format_number_list(&[1], ""), "1");
    }

    #[test]
    fn quoted_picture_digits_stay_literal() {
        let df = DecimalFormat::default();
        validate_number_picture("'0'0", &df).unwrap();
        let parsed = parse_number_picture("'0'0", &df).unwrap();
        assert_eq!(format_decimal(2.0, &parsed, &df), "02");
    }

    #[test]
    fn fractional_precision_beyond_formatter_argument_limits_is_zero_extended() {
        let precision = 1_000_000;
        for (number, prefix) in [(0.125, "0.125"), (-0.125, "-0.125")] {
            assert_eq!(
                format_with_precision(number, precision),
                format!("{prefix}{}", "0".repeat(precision - 3))
            );
        }
        for (number, expected) in [(f64::INFINITY, "inf"), (f64::NAN, "NaN")] {
            assert_eq!(format_with_precision(number, precision), expected);
        }
    }

    #[test]
    fn minimum_integer_width_stops_at_equality() {
        assert_eq!(format_fixed(12.0, "00", &DecimalFormat::default()), "12");
    }

    #[test]
    fn zero_grouping_is_an_exact_noop() {
        assert_eq!(
            super::apply_grouping_to_digit_runs("12345", 0, ','),
            "12345"
        );
        assert_eq!(super::apply_grouping_to_digit_runs("123", 1, ','), "1,2,3");
        assert_eq!(
            super::apply_grouping_to_digit_runs("α12345β67!", 0, ','),
            "α12345β67!"
        );
        assert_eq!(
            super::apply_grouping_to_digit_runs("α12345β67!", 3, ','),
            "α12,345β67!"
        );
        assert_eq!(format_fixed(7.0, "000", &DecimalFormat::default()), "007");
    }

    #[test]
    fn empty_number_format_inserts_decimal_default_token() {
        assert_eq!(format_number_list(&[7], ""), "7");
    }

    fn record_budgeted_charges(
        f: impl FnOnce(&crate::xpath::MaterializationBudget, &(dyn Fn(u64) -> crate::Result<()> + Sync)),
    ) -> alloc::vec::Vec<u64> {
        let charges = std::sync::Mutex::new(alloc::vec::Vec::new());
        let meter = |units: u64| -> crate::Result<()> {
            charges.lock().unwrap().push(units);
            Ok(())
        };
        let budget = crate::xpath::MaterializationBudget::new(100_000);
        f(&budget, &meter);
        let recorded = charges.lock().unwrap().clone();
        let total: usize = recorded.iter().map(|&u| usize::try_from(u).unwrap()).sum();
        assert_eq!(100_000 - budget.remaining(), total);
        recorded
    }

    fn fail_on_budget_call(target: usize) -> impl Fn(u64) -> crate::Result<()> + Sync {
        let calls = core::sync::atomic::AtomicUsize::new(0);
        move |_| {
            if calls.fetch_add(1, core::sync::atomic::Ordering::Relaxed) == target {
                return Err(crate::Error::resource_limit(crate::Position::START));
            }
            Ok(())
        }
    }

    #[test]
    fn budgeted_picture_parsing_and_decimal_inf_nan_charges_are_exact() {
        use super::{charge_budget, format_decimal_budgeted, parse_number_picture_budgeted};
        use crate::xpath::MaterializationBudget;

        let exact = MaterializationBudget::new(5);
        charge_budget(&exact, None, 5).unwrap();
        assert_eq!(exact.remaining(), 0);

        let default_df = DecimalFormat::default();
        assert_eq!(
            record_budgeted_charges(|b, m| {
                parse_number_picture_budgeted("", &default_df, b, Some(m)).unwrap();
            }),
            vec![1]
        );
        assert_eq!(
            record_budgeted_charges(|b, m| {
                parse_number_picture_budgeted("000", &default_df, b, Some(m)).unwrap();
            }),
            vec![6]
        );

        let multi_df = DecimalFormat {
            minus_sign: '−',
            ..DecimalFormat::default()
        };
        let pic_plain = parse_number_picture("0", &multi_df).unwrap();
        let pic_pct = parse_number_picture("0%", &multi_df).unwrap();

        for (val, pic, expected, charge, fail_limit) in [
            (f64::NAN, &pic_plain, "NaN", 3, 2),
            (f64::INFINITY, &pic_plain, "Infinity", 8, 4),
            (f64::NEG_INFINITY, &pic_plain, "−Infinity", 11, 4),
            (1e307, &pic_pct, "Infinity", 8, 4),
            (-1e307, &pic_pct, "−Infinity", 11, 4),
        ] {
            assert_eq!(
                record_budgeted_charges(|b, m| {
                    assert_eq!(
                        format_decimal_budgeted(val, pic, &multi_df, b, Some(m)).unwrap(),
                        expected
                    );
                }),
                vec![charge]
            );
            format_decimal_budgeted(
                val,
                pic,
                &multi_df,
                &MaterializationBudget::new(fail_limit),
                None,
            )
            .unwrap_err();
        }
    }

    #[test]
    fn budgeted_decimal_sign_len_fixed_and_precision_charges_are_exact() {
        use super::{
            format_decimal_budgeted, format_fixed_parsed_budgeted, format_with_precision_budgeted,
        };
        use crate::xpath::MaterializationBudget;

        let default_df = DecimalFormat::default();
        let multi_df = DecimalFormat {
            minus_sign: '−',
            ..DecimalFormat::default()
        };
        let pic_plain = parse_number_picture("0", &multi_df).unwrap();
        let pic_neg = parse_number_picture("0;(0)", &multi_df).unwrap();
        for (val, pic, expected, last_charge) in [
            (5.0, &pic_plain, "5", 1),
            (-5.0, &pic_plain, "−5", 4),
            (-5.0, &pic_neg, "(5)", 3),
        ] {
            assert_eq!(
                record_budgeted_charges(|b, m| {
                    assert_eq!(
                        format_decimal_budgeted(val, pic, &multi_df, b, Some(m)).unwrap(),
                        expected
                    );
                })
                .last()
                .copied(),
                Some(last_charge)
            );
        }

        let arabic_df = DecimalFormat {
            zero_digit: '٠',
            ..DecimalFormat::default()
        };
        let arabic_pic = parse_number_picture("٠", &arabic_df).unwrap();
        let fail_translate = fail_on_budget_call(2);
        format_decimal_budgeted(
            123.0,
            &arabic_pic,
            &arabic_df,
            &MaterializationBudget::new(100_000),
            Some(&fail_translate),
        )
        .unwrap_err();

        let pad_pic = parse_number_picture("00000", &default_df).unwrap();
        assert_eq!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    format_fixed_parsed_budgeted(1.0, &pad_pic.numeric, &default_df, b, Some(m))
                        .unwrap(),
                    "00001"
                );
            }),
            vec![0, 1, 5]
        );
        let fail_pad = fail_on_budget_call(2);
        format_fixed_parsed_budgeted(
            1.0,
            &pad_pic.numeric,
            &default_df,
            &MaterializationBudget::new(100_000),
            Some(&fail_pad),
        )
        .unwrap_err();

        let grp_pic = parse_number_picture("#,##0", &default_df).unwrap();
        let fail_grp = fail_on_budget_call(2);
        format_fixed_parsed_budgeted(
            1234.0,
            &grp_pic.numeric,
            &default_df,
            &MaterializationBudget::new(100_000),
            Some(&fail_grp),
        )
        .unwrap_err();

        assert_eq!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    format_with_precision_budgeted(0.0, 0, b, Some(m)).unwrap(),
                    "0"
                );
            }),
            vec![0, 1]
        );
        assert_eq!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    format_with_precision_budgeted(f64::NAN, 3, b, Some(m)).unwrap(),
                    "NaN"
                );
            }),
            vec![3]
        );
        format_with_precision_budgeted(1.0, 5, &MaterializationBudget::new(2), None).unwrap_err();
        format_with_precision_budgeted(1.0, 1080, &MaterializationBudget::new(1078), None)
            .unwrap_err();
    }

    #[test]
    fn budgeted_grouping_and_zero_digit_translation_charges_are_exact() {
        use super::{
            apply_grouping_budgeted, apply_grouping_to_digit_runs_budgeted,
            translate_zero_digit_budgeted,
        };
        use crate::xpath::MaterializationBudget;

        assert_eq!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    apply_grouping_budgeted("123456", 3, ',', b, Some(m)).unwrap(),
                    "123,456"
                );
            }),
            vec![7]
        );
        apply_grouping_budgeted("123456", 3, ',', &MaterializationBudget::new(6), None)
            .unwrap_err();

        assert_eq!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    apply_grouping_to_digit_runs_budgeted("12345", 0, ',', b, Some(m)).unwrap(),
                    "12345"
                );
            }),
            vec![5]
        );
        assert_eq!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    apply_grouping_to_digit_runs_budgeted("a123456b1234c", 3, ',', b, Some(m))
                        .unwrap(),
                    "a123,456b1,234c"
                );
            }),
            vec![15]
        );
        apply_grouping_to_digit_runs_budgeted(
            "123456",
            3,
            ',',
            &MaterializationBudget::new(6),
            None,
        )
        .unwrap_err();
        assert_eq!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    apply_grouping_to_digit_runs_budgeted("1234567", 3, ',', b, Some(m)).unwrap(),
                    "1,234,567"
                );
            }),
            vec![9]
        );
        apply_grouping_to_digit_runs_budgeted(
            "1234567",
            3,
            ',',
            &MaterializationBudget::new(8),
            None,
        )
        .unwrap_err();

        assert_eq!(
            record_budgeted_charges(|b, m| {
                let mut text = String::from("9a");
                translate_zero_digit_budgeted(&mut text, '٠', b, Some(m)).unwrap();
                assert_eq!(text, "٩a");
            }),
            vec![3]
        );
        let mut text = String::from("9a");
        translate_zero_digit_budgeted(&mut text, '٠', &MaterializationBudget::new(2), None)
            .unwrap_err();
    }

    #[test]
    fn budgeted_number_tokens_lists_and_large_values_charges_are_exact() {
        use super::{
            format_number_list_budgeted, format_number_token_into, format_number_value_budgeted,
            format_number_value_prepared_budgeted,
        };
        use crate::xpath::MaterializationBudget;
        use crate::xslt::number_format::NumberFormat;

        for (value, token, expected, charge) in [
            (27, "a", "aa", 2),
            (27, "A", "AA", 2),
            (4, "i", "iv", 2),
            (4, "I", "IV", 2),
            (0, "1", "0", 1),
            (-1, "1", "-1", 2),
            (42, "w", "42", 2),
        ] {
            assert_eq!(
                record_budgeted_charges(|b, m| {
                    let mut out = String::new();
                    format_number_token_into(value, token, &mut out, b, Some(m)).unwrap();
                    assert_eq!(out, expected);
                }),
                vec![charge]
            );
        }
        for (value, token) in [(27, "a"), (27, "A"), (4, "i"), (4, "I"), (42, "w")] {
            let mut out = String::new();
            format_number_token_into(value, token, &mut out, &MaterializationBudget::new(1), None)
                .unwrap_err();
        }

        assert_ne!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    format_number_list_budgeted(&[7], "1", b, Some(m)).unwrap(),
                    "7"
                );
            }),
            alloc::vec::Vec::<u64>::new()
        );
        format_number_list_budgeted(&[7], "1", &MaterializationBudget::new(0), None).unwrap_err();

        assert_ne!(
            record_budgeted_charges(|b, m| {
                assert_eq!(
                    format_number_value_budgeted(7.0, "1", b, Some(m)).unwrap(),
                    "7"
                );
            }),
            alloc::vec::Vec::<u64>::new()
        );
        format_number_value_budgeted(7.0, "1", &MaterializationBudget::new(0), None).unwrap_err();

        let huge = 1e20_f64;
        for (token, fail_budget) in [
            ("a", 4usize),
            ("A", 4usize),
            ("0000000000000000000000001", 10usize),
            ("w", 10usize),
        ] {
            let plan = NumberFormat::new(token);
            let mut rendered = String::new();
            let recorded = record_budgeted_charges(|b, m| {
                rendered = format_number_value_prepared_budgeted(huge, &plan, b, Some(m)).unwrap();
            });
            assert_eq!(recorded, vec![0, u64::try_from(rendered.len()).unwrap(), 0]);
            format_number_value_prepared_budgeted(
                huge,
                &plan,
                &MaterializationBudget::new(fail_budget),
                None,
            )
            .unwrap_err();
        }
    }
}
