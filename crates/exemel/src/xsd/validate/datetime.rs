//! Shared, validating value-space parsers for the XSD date/time family.
//!
//! The lexical *validation* (`built_in.rs`) and the value-space *canonicalization* (`check.rs`)
//! parse the same date/time lexical structure. This module holds a single parse per type that
//! both validates (strict field ranges/order) and yields the parsed fields, so validation is
//! `parse(..).is_some()` and canonicalization reuses the parsed fields, applying the same strict
//! parser it validated with.

use ibig::IBig;

/// A validated duration's signed calendar months and field families.
pub(super) struct Duration {
    /// Year and month fields are integral and have no lexical size limit; `IBig` preserves exact
    /// ordering without saturation.
    pub(super) months: IBig,
    pub(super) has_year_month: bool,
    pub(super) has_day_time: bool,
}

/// Parse **and validate** an `xs:duration` lexical form (`-?P[nY][nM][nD][T[nH][nM][nS]]`).
///
/// Enforces field order (`Y < M < D`, then `H < M < S`), at least one designator, a `T` that is not
/// trailing or repeated, and a decimal point only in the seconds field and only after an integer
/// digit. Returns `None` for any value that is not a valid duration.
/// Calendar months accumulate with arbitrary precision; clock fields remain lexical for exact
/// value comparisons.
pub(super) fn parse_duration(t: &str) -> Option<Duration> {
    let trimmed = t.trim_matches(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "trim_matches checks set membership over the delimiter array, so element order does not affect the result.")]
        [' ', '\t', '\n', '\r'],
    );
    let (neg, s) = match trimmed.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, trimmed),
    };
    let mut rest = s.strip_prefix('P')?;
    if rest.is_empty() {
        return None;
    }
    let mut months = IBig::from(0);
    let mut has_year_month = false;
    let mut has_day_time = false;
    let mut in_time = false;
    let mut last_order = 0;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('T') {
            // `T` introduces the time part exactly once. It needs no ordering barrier of its own:
            // every time designator outranks every date one, so the single ordering check below
            // already rejects a date field after `T`. A trailing `T` needs no check either: it
            // leaves an empty remainder, which the field scan below rejects.
            if in_time {
                return None;
            }
            in_time = true;
            rest = r;
        }
        // The numeric field runs up to its designator letter. A `.` is taken as part of the number
        // rather than as a terminator, so a misplaced one (`P1.5Y`, `PT1.2.3S`, `PT.5S`) is
        // rejected by `parse_field` instead of silently splitting the field. A remainder with no
        // designator at all (`P1`, `P1Y2`) is not a field, and ends the parse.
        let unit_pos = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let num = &rest[..unit_pos];
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "find located a character at unit_pos, so the suffix is nonempty and next is Some.")]
        let unit = rest[unit_pos..].chars().next()?;
        parse_field(num, unit)?;
        let order = unit_order(in_time, unit)?;
        // The ordinal drives the accumulation as well as the ordering check, so there is one
        // designator table rather than two that could disagree.
        match order {
            1 => months += int_val(num) * 12_i64,
            2 => months += int_val(num),
            _ => {}
        }
        if order <= 2 {
            has_year_month = true;
        } else {
            has_day_time = true;
        }
        if order <= last_order {
            return None;
        }
        last_order = order;
        rest = &rest[unit_pos + unit.len_utf8()..];
    }
    let months = if neg { -months } else { months };
    Some(Duration {
        months,
        has_year_month,
        has_day_time,
    })
}

/// The exact value of a validated all-digits field as an `IBig`.
fn int_val(digits: &str) -> IBig {
    digits.parse::<IBig>().unwrap_or_else(|_| {
        IBig::from(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Callers pass only non-empty all-ASCII-digit strings validated by parse_field, for which arbitrary-precision IBig::from_str never fails.")]
            0,
        )
    })
}

/// Validate the numeric field preceding a duration designator.
///
/// The field is `\d+`, or `\d+.\d+` for the seconds field alone: XSD admits no fraction in any
/// other field, and admits neither a bare `.5` nor a trailing `1.` anywhere (XSTS Simple/simple086).
fn parse_field(num: &str, unit: char) -> Option<()> {
    let (int_part, frac) = num
        .split_once('.')
        .map_or((num, None), |(i, f)| (i, Some(f)));
    if !all_digits(int_part) {
        return None;
    }
    if let Some(f) = frac
        && (unit != 'S' || !all_digits(f))
    {
        return None;
    }
    Some(())
}

/// The ordinal of a duration designator within the canonical `Y M D` / `H M S` sequence, or `None`
/// for a letter that is not a designator of the part (date or time) it appears in — which is what
/// rejects `PT1Y`, `P1H`, and any unknown letter. The date designators rank below the time ones, so
/// a single increasing-ordinal check enforces the whole field order across the `T`.
fn unit_order(in_time: bool, unit: char) -> Option<usize> {
    let idx = if in_time { "HMS" } else { "YMD" }.find(unit)?;
    Some(idx + if in_time { 4 } else { 1 })
}

/// Days in month `m` (1-12) of proleptic-Gregorian year `y` (absolute value).
fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => 0,
    }
}

/// The value of a decimal digit string modulo 400 — enough to decide leap-ness for a year of any
/// width, since the Gregorian leap rule depends only on `year % 4`, `% 100` and `% 400`.
fn year_mod_400(digits: &str) -> u32 {
    digits
        .bytes()
        .fold(0_u32, |acc, b| (acc * 10 + u32::from(b - b'0')) % 400)
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Parses an exactly-two-digit numeric field (a month, day, hour, minute, or whole-seconds
/// component), rejecting anything that is not two ASCII digits.
fn parse_2digit(field: &str) -> Option<u32> {
    if field.len() != 2 || !all_digits(field) {
        return None;
    }
    field.parse().ok()
}

/// A parsed `xs:date` body (no timezone; the caller strips it): the signed calendar year (`None` if
/// the year is well-formed but too large for `i64`), plus month and day. Canonicalization parses
/// arbitrary-width years separately.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "fields inspected by unit tests; non-test callers validate via Option<Date>"
    )
)]
pub(super) struct Date {
    pub(super) year: Option<i64>,
    pub(super) month: u32,
    pub(super) day: u32,
}

/// Parse **and validate** a `CCYY-MM-DD` date body (an optional leading `-` marks a BCE year; the
/// timezone must already be stripped). The year must be ≥ 4 digits, month/day exactly 2; the day is
/// range-checked against the (unsigned) year's month length. `Date::year` carries the sign, or is
/// `None` when the year overflows `i64`, allowing validation while canonicalization falls back to
/// the lexical form.
pub(super) fn parse_date(s: &str) -> Option<Date> {
    let (neg, rest) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
    let mut it = rest.splitn(3, '-');
    let (y, mo, d) = (
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This is the first splitn component, which exists even on an empty input; only subsequent next calls can be None.")]
        it.next()?,
        it.next()?,
        it.next()?,
    );
    if y.len() < 4 || !all_digits(y) {
        return None;
    }
    let month = parse_2digit(mo)?;
    let day = parse_2digit(d)?;
    // Leap-ness depends only on the year modulo 400, so fold the digits rather than parsing: a year
    // too large for a `u32` must not collapse to 0, which is divisible by 400 and would wrongly
    // admit 29 February. `days_in_month` is 0 outside 1-12, so it range-checks the month too.
    let leap_year = year_mod_400(y);
    if day < 1 || day > days_in_month(leap_year, month) {
        return None;
    }
    let year = y.parse::<i64>().ok().map(|v| if neg { -v } else { v });
    Some(Date { year, month, day })
}

/// A parsed `xs:time` body: seconds since midnight (the `24:00:00` midnight form is kept as `86400`
/// here; xs:time canonicalization normalizes it to `0`).
pub(super) struct Time {
    pub(super) seconds: f64,
}

/// Parse **and validate** an `HH:MM:SS(.fff)?` time body (timezone already stripped). Each field is
/// exactly two digits; the range is `00:00:00`–`23:59:59` plus the special `24:00:00` midnight form.
/// The seconds (with any fractional part) accumulate into `Time::seconds`.
pub(super) fn parse_time(s: &str) -> Option<Time> {
    let mut it = s.split(':');
    let (hh, mm, ss_full) = (
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "str::split always yields its first field, including an empty field for empty input.")]
        it.next()?,
        it.next()?,
        it.next()?,
    );
    if it.next().is_some() {
        return None;
    }
    let (ss_int, frac) = ss_full
        .split_once('.')
        .map_or((ss_full, None), |(i, f)| (i, Some(f)));
    if let Some(f) = frac
        && !all_digits(f)
    {
        return None;
    }
    let h = parse_2digit(hh)?;
    let m = parse_2digit(mm)?;
    let s = parse_2digit(ss_int)?;
    let midnight_24 =
        h == 24 && m == 0 && s == 0 && frac.is_none_or(|f| f.bytes().all(|b| b == b'0'));
    if !(midnight_24 || (h <= 23 && m <= 59 && s <= 59)) {
        return None;
    }
    // Include the fractional part in the canonical instant.
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Two validated seconds digits followed only by an optional decimal point and nonempty ASCII fractional digits always parse as f64.")]
    let se: f64 = ss_full.parse().ok()?;
    Some(Time {
        seconds: f64::from(h) * 3600.0 + f64::from(m) * 60.0 + se,
    })
}

/// A parsed `xs:gYear`/`xs:gYearMonth` body (timezone already stripped; any leading `-` sign is part
/// of `body`). `year` is the signed year (lenient parse; `None` on `i64` overflow — the value is
/// still valid but has no numeric canonical key, as with [`Date::year`]). `canonical_year_ok` is the
/// *strict* canonicalization predicate: the lexical year has no leading zeros beyond the four-digit
/// minimum (`0YYY` is allowed, `00000` is not), so canonicalization may fold the value into a numeric
/// key rather than deliberately falling back to the lexical form. `month` is `Some` for `gYearMonth`.
pub(super) struct GYearMonth {
    pub(super) year: Option<i64>,
    pub(super) canonical_year_ok: bool,
    pub(super) month: Option<u32>,
}

/// Parse **and validate** a `gYear` (`with_month = false`) or `gYearMonth` (`with_month = true`)
/// body (timezone already stripped). Validation is deliberately lenient on the year width — at least
/// four digits, any number of leading zeros — so that lexically valid values are accepted; the strict
/// leading-zero rule is surfaced only through [`GYearMonth::canonical_year_ok`] so canonicalization
/// can diverge (falling back to the lexical key) without the validator rejecting the value.
pub(super) fn parse_g_year_month(body: &str, with_month: bool) -> Option<GYearMonth> {
    let (neg, rest) = body.strip_prefix('-').map_or((false, body), |r| (true, r));
    let (year_str, month) = if with_month {
        let (y, m) = rest.split_once('-')?;
        let mv = parse_2digit(m)?;
        if !(1..=12).contains(&mv) {
            return None;
        }
        (y, Some(mv))
    } else {
        (rest, None)
    };
    if year_str.len() < 4 || !all_digits(year_str) {
        return None;
    }
    let canonical_year_ok = year_str.len() == 4 || !year_str.starts_with('0');
    let year = year_str
        .parse::<i64>()
        .ok()
        .map(|v| if neg { -v } else { v });
    Some(GYearMonth {
        year,
        canonical_year_ok,
        month,
    })
}

/// Parse **and validate** an `xs:gMonth` body `--MM` (timezone already stripped): month `01`-`12`.
pub(super) fn parse_g_month(body: &str) -> Option<u32> {
    let m = body.strip_prefix("--")?;
    let mv = parse_2digit(m)?;
    (1..=12).contains(&mv).then_some(mv)
}

/// Parse **and validate** an `xs:gDay` body `---DD` (timezone already stripped): day `01`-`31`.
pub(super) fn parse_g_day(body: &str) -> Option<u32> {
    let d = body.strip_prefix("---")?;
    let dv = parse_2digit(d)?;
    (1..=31).contains(&dv).then_some(dv)
}

/// Parse **and validate** an `xs:gMonthDay` body `--MM-DD` (timezone already stripped): month
/// `01`-`12` and a day valid for that month, using a leap year so `--02-29` is accepted.
/// `days_in_month` is 0 outside 1-12, so the day check range-checks the month too.
pub(super) fn parse_g_month_day(body: &str) -> Option<(u32, u32)> {
    let (m, d) = body.strip_prefix("--")?.split_once('-')?;
    let mv = parse_2digit(m)?;
    let dv = parse_2digit(d)?;
    if !(1..=days_in_month(
        // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Years zero and 2000 are both divisible by 400 and supply identical leap-year month lengths.")]
        2000, mv,
    ))
        .contains(&dv)
    {
        return None;
    }
    Some((mv, dv))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use alloc::format;

    #[test]
    fn campaign_calendar_fields_reject_signs_and_keep_first_day_boundaries() {
        assert_eq!(super::parse_2digit("+1"), None);
        assert_eq!(super::parse_2digit("-1"), None);
        assert!(super::parse_date("2000-+1-01").is_none());
        assert_eq!(super::parse_g_day("---01"), Some(1));
        assert_eq!(super::parse_g_month_day("--01-01"), Some((1, 1)));
        assert_eq!(super::parse_g_month_day("--01"), None);
        assert_eq!(super::parse_g_month_day("--02-29"), Some((2, 29)));
    }

    #[test]
    fn latest_date_requires_both_month_and_day_components() {
        assert!(super::parse_date("2024").is_none());
        assert!(super::parse_date("2024-01").is_none());
    }

    use ibig::IBig;

    use super::{
        days_in_month, int_val, parse_date, parse_duration, parse_field, parse_g_day,
        parse_g_month, parse_g_month_day, parse_g_year_month, parse_time, unit_order, year_mod_400,
    };

    #[test]
    fn duration_valid_forms() {
        for s in [
            "P1Y",
            "P1M",
            "P1D",
            "PT1H",
            "PT1M",
            "PT1S",
            "P1Y2M3DT4H5M6S",
            "-P1Y",
            "PT1.5S",
            "P0Y",
            "P1YT1S",
            "PT0S",
            "-PT1H30M",
        ] {
            assert!(parse_duration(s).is_some(), "expected valid: {s}");
        }
    }

    #[test]
    fn duration_invalid_forms() {
        for s in [
            "", "P", "1Y", "PT", "PTT", "PT1.", "PT1", "P1M1Y", "P1.5Y", "P.5S", "PT.5S", "P1Q",
            "P1YT", "P-1Y", "PT1S1H", "PT1H1H", "P1DT",
        ] {
            assert!(parse_duration(s).is_none(), "expected invalid: {s}");
        }
    }

    #[test]
    fn duration_field_families_and_sign() {
        let ym = parse_duration("P1Y2M").unwrap();
        assert!(ym.has_year_month && !ym.has_day_time);
        assert_eq!(ym.months, IBig::from(14));

        let dt = parse_duration("P1DT2H").unwrap();
        assert!(!dt.has_year_month && dt.has_day_time);
        assert_eq!(dt.months, IBig::from(0));

        let neg = parse_duration("-P1Y2M3DT4H5M6.5S").unwrap();
        assert_eq!(neg.months, IBig::from(-14));
        assert!(neg.has_day_time && neg.has_year_month);
    }

    #[test]
    fn duration_scanner_retains_each_field_boundary_and_order() {
        let parsed = parse_duration("P12Y34M56DT7H8M9.5S").expect("complete duration");
        assert_eq!(parsed.months, IBig::from(12 * 12 + 34));
        assert!(parsed.has_day_time && parsed.has_year_month);

        for invalid in ["P1Y2MT2M3H", "P1Y2D3M", "PT1.2.3S", "PT1S2M"] {
            assert!(
                parse_duration(invalid).is_none(),
                "invalid duration: {invalid}"
            );
        }
    }

    #[test]
    fn duration_each_designator_alone_sets_its_family_and_months() {
        for (text, months) in [
            ("P1Y", 12_i128),
            ("P1M", 1),
            ("P1D", 0),
            ("PT1H", 0),
            ("PT1M", 0),
            ("PT1S", 0),
        ] {
            let d = parse_duration(text).expect(text);
            assert_eq!(d.months, IBig::from(months), "{text} months");
            let year_month = months != 0;
            assert_eq!(d.has_year_month, year_month, "{text} has_year_month");
            assert_eq!(d.has_day_time, !year_month, "{text} has_day_time");
        }
        // `P0Y`/`P0M` still belong to the year-month family even though the count is zero.
        assert!(parse_duration("P0M").unwrap().has_year_month);
        assert!(!parse_duration("P0M").unwrap().has_day_time);
        assert!(parse_duration("PT0S").unwrap().has_day_time);
        assert!(!parse_duration("PT0S").unwrap().has_year_month);
    }

    /// The date designators must rank strictly below the time ones, so a date field is rejected
    /// after `T` and a time field is accepted immediately after the largest date field.
    #[test]
    fn duration_field_order_spans_the_time_separator() {
        assert!(parse_duration("P1DT1H").is_some());
        assert!(parse_duration("P1DT1S").is_some());
        for invalid in ["P1YT1Y", "PT1D", "P1H", "P1S", "PT1Y", "PT1M1M", "P1M1M"] {
            assert!(parse_duration(invalid).is_none(), "{invalid}");
        }
        // A second `T` is rejected however well the fields that follow it are ordered.
        for invalid in ["PT1MT1S", "PT1HT1M", "PTT1S", "P1DTT1S"] {
            assert!(parse_duration(invalid).is_none(), "{invalid}");
        }
        // A remainder with no designator at all is not a field.
        for invalid in ["P1", "P1Y2", "PT1H2"] {
            assert!(parse_duration(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn unit_order_ranks_the_designators_of_each_part() {
        for (in_time, unit, order) in [
            (false, 'Y', 1),
            (false, 'M', 2),
            (false, 'D', 3),
            (true, 'H', 4),
            (true, 'M', 5),
            (true, 'S', 6),
        ] {
            assert_eq!(unit_order(in_time, unit), Some(order), "{unit} {in_time}");
        }
        // A designator belonging to the other part, or to neither.
        for (in_time, unit) in [
            (false, 'H'),
            (false, 'S'),
            (true, 'Y'),
            (true, 'D'),
            (false, 'Q'),
            (true, 'Q'),
            (false, 'y'),
        ] {
            assert_eq!(unit_order(in_time, unit), None, "{unit} {in_time}");
        }
    }

    #[test]
    fn parse_field_admits_a_fraction_only_in_the_seconds_field() {
        assert_eq!(parse_field("12", 'Y'), Some(()));
        assert_eq!(parse_field("0", 'S'), Some(()));
        assert_eq!(parse_field("1.5", 'S'), Some(()));
        // A fraction anywhere but the seconds field.
        assert_eq!(parse_field("1.5", 'Y'), None);
        assert_eq!(parse_field("1.5", 'H'), None);
        // Malformed numbers, even in the seconds field.
        for num in ["", ".", ".5", "1.", "1.2.3", "1..2"] {
            assert_eq!(parse_field(num, 'S'), None, "{num}");
        }
    }

    #[test]
    fn int_val_preserves_enormous_counts_without_saturation() {
        assert_eq!(int_val("7"), IBig::from(7));
        let sixty_nines = "9".repeat(60);
        let expected: IBig = sixty_nines.parse().unwrap();
        assert_eq!(int_val(&sixty_nines), expected);
        let huge = parse_duration(&format!("P{sixty_nines}Y")).expect("valid duration");
        assert_eq!(huge.months, expected * 12_i64);
        assert!(parse_duration(" \t\n\rP1Y\r\n\t ").is_some());
        assert!(parse_duration("xP1Y").is_none());
        assert!(parse_duration("\0P1Y").is_none());
    }

    #[test]
    fn year_mod_400_folds_digits_of_any_width() {
        assert_eq!(year_mod_400("100"), 100);
        assert_eq!(year_mod_400("2020"), 20);
        assert_eq!(year_mod_400("0000"), 0);
        assert_eq!(year_mod_400("1900"), 300);
        // Far beyond u32, and still exact modulo 400.
        assert_eq!(year_mod_400("100000000000000000000"), 0);
        assert_eq!(year_mod_400("100000000000000000004"), 4);
    }

    #[test]
    fn date_valid_and_fields() {
        let d = parse_date("2020-02-29").unwrap();
        assert_eq!((d.year, d.month, d.day), (Some(2020), 2, 29));
        assert_eq!(parse_date("-0044-03-15").unwrap().year, Some(-44));
        // A well-formed year beyond i64 is still valid but has no numeric canonical year.
        let huge = parse_date("999999999999999999999999-01-01").unwrap();
        assert_eq!(huge.year, None);
        assert_eq!((huge.month, huge.day), (1, 1));
    }

    #[test]
    fn date_invalid_forms() {
        for s in [
            "2020",
            "2020-13-01",
            "2020-00-01",
            "2020-01-00",
            "2020-01-32",
            "2021-02-29",
            "20-01-01",
            "2020-1-01",
            "2020-01-1",
            "2020/01/01",
            "2020-01-01x",
            "abcd-01-01",
            // A fourth `-`-separated field is not a date body (the timezone is stripped earlier).
            "2020-01-01-01",
            "2020-01-01-05:00",
        ] {
            assert!(parse_date(s).is_none(), "expected invalid: {s}");
        }
        // April has 30 days.
        assert!(parse_date("2020-04-31").is_none());
        assert!(parse_date("2020-04-30").is_some());
        assert!(parse_date("2000-02-29").is_some());
        assert!(parse_date("1900-02-29").is_none());
    }

    #[test]
    fn time_valid_and_seconds() {
        assert_eq!(parse_time("00:00:00").unwrap().seconds, 0.0);
        assert_eq!(parse_time("24:00:00").unwrap().seconds, 86_400.0);
        assert_eq!(parse_time("24:00:00.00").unwrap().seconds, 86_400.0);
        assert_eq!(
            parse_time("23:59:59").unwrap().seconds,
            23.0 * 3600.0 + 59.0 * 60.0 + 59.0
        );
        assert!(
            (parse_time("12:30:30.5").unwrap().seconds - (12.0 * 3600.0 + 30.0 * 60.0 + 30.5))
                .abs()
                < 1e-9
        );
    }

    #[test]
    fn time_invalid_forms() {
        for s in [
            "25:00:00",
            "24:00:01",
            "24:00:00.5",
            "24:01:00",
            "12:60:00",
            "12:00:60",
            "1:00:00",
            "12:0:00",
            "12:00:0",
            "12:00",
            "12:00:00:00",
            "12:00:00.",
            "12:00:00.x",
            "ab:cd:ef",
        ] {
            assert!(parse_time(s).is_none(), "expected invalid: {s}");
        }
        assert!(parse_time("24:00:00.0001").is_none());
        assert!(parse_time("23:59:59.").is_none());
    }

    #[test]
    fn days_in_month_table() {
        assert_eq!(days_in_month(2020, 2), 29); // divisible by 4
        assert_eq!(days_in_month(1900, 2), 28); // divisible by 100 not 400
        assert_eq!(days_in_month(2000, 2), 29); // divisible by 400
        assert_eq!(days_in_month(2021, 2), 28);
        for (m, n) in [(1, 31), (4, 30), (6, 30), (9, 30), (11, 30), (12, 31)] {
            assert_eq!(days_in_month(2021, m), n);
        }
        assert_eq!(days_in_month(2021, 13), 0);
        assert_eq!(days_in_month(2021, 0), 0);
    }

    #[test]
    fn g_year_lenient_validation_and_strict_canonical_key() {
        // Valid, canonical: exactly four digits (or ≥5 with no leading zero).
        let y = parse_g_year_month("2026", false).unwrap();
        assert_eq!(
            (y.year, y.canonical_year_ok, y.month),
            (Some(2026), true, None)
        );
        assert!(parse_g_year_month("0000", false).unwrap().canonical_year_ok);
        assert!(
            parse_g_year_month("12345", false)
                .unwrap()
                .canonical_year_ok
        );
        // Signed (BCE) year; `-0000` normalizes to 0.
        assert_eq!(parse_g_year_month("-0044", false).unwrap().year, Some(-44));
        assert_eq!(parse_g_year_month("-0001", false).unwrap().year, Some(-1));
        assert_eq!(parse_g_year_month("-0000", false).unwrap().year, Some(0));
        // Lexically valid but NOT canonical: extra leading zeros -> validator accepts, but the
        // strict canonical key is withheld so canonicalization falls back to the lexical form.
        let z = parse_g_year_month("00000", false).unwrap();
        assert!(!z.canonical_year_ok);
        // The leading-zero rule looks at the *first* digit, not the last.
        assert!(
            !parse_g_year_month("01234", false)
                .unwrap()
                .canonical_year_ok
        );
        assert!(
            parse_g_year_month("12340", false)
                .unwrap()
                .canonical_year_ok
        );
        // A year beyond i64 stays valid but has no numeric key.
        let huge = parse_g_year_month("999999999999999999999999", false).unwrap();
        assert_eq!(huge.year, None);
        // Invalid shapes.
        for s in ["202", "20a6", "", "--2026", "2026-07"] {
            assert!(
                parse_g_year_month(s, false).is_none(),
                "expected invalid: {s}"
            );
        }
    }

    #[test]
    fn g_year_month_parses_year_and_month() {
        let ym = parse_g_year_month("2026-07", true).unwrap();
        assert_eq!((ym.year, ym.month), (Some(2026), Some(7)));
        assert_eq!(
            parse_g_year_month("-0001-12", true).unwrap().month,
            Some(12)
        );
        for s in ["2026", "2026-00", "2026-13", "2026-7", "2026-007", "202-07"] {
            assert!(
                parse_g_year_month(s, true).is_none(),
                "expected invalid: {s}"
            );
        }
        assert_eq!(parse_g_year_month("2026-12", true).unwrap().month, Some(12));
    }

    #[test]
    fn g_month_day_and_month_day_parsers() {
        assert_eq!(parse_g_month("--07"), Some(7));
        for s in ["--00", "--13", "--7", "07", "--007"] {
            assert!(parse_g_month(s).is_none(), "expected invalid gMonth: {s}");
        }
        assert_eq!(parse_g_day("---31"), Some(31));
        for s in ["---00", "---32", "---5", "--31"] {
            assert!(parse_g_day(s).is_none(), "expected invalid gDay: {s}");
        }
        assert_eq!(parse_g_month_day("--02-29"), Some((2, 29))); // leap-year day accepted
        assert_eq!(parse_g_month_day("--12-31"), Some((12, 31)));
        for s in [
            "--02-30", "--00-15", "--13-01", "--04-31", "--7-15", "--07-5", "07-15", "--01-00",
            "--12-32",
        ] {
            assert!(
                parse_g_month_day(s).is_none(),
                "expected invalid gMonthDay: {s}"
            );
        }
    }
}
