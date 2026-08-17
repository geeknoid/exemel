use super::super::built_in::BuiltIn;
use super::facets::{
    BigDecimal, calendar_instant, compare_calendar_partial, compare_calendar_uncertainty,
    gregorian_value, split_timezone_opt,
};
use compact_str::CompactString;
use core::cmp::Ordering;
use ibig::IBig;

#[derive(Clone, Debug)]
pub(super) struct CalendarValue {
    timezone: Option<i64>,
    instant: Option<(IBig, CompactString)>,
    year: Option<BigDecimal>,
    month: CompactString,
}

impl CalendarValue {
    pub(super) fn parse(base: BuiltIn, value: &str) -> Self {
        let (body, timezone) = split_timezone_opt(value);
        let instant = calendar_instant(base, value)
            .map(|(seconds, fraction)| (seconds, CompactString::from(fraction)))
            .or_else(|| {
                gregorian_value(base, value).map(|seconds| (seconds, CompactString::default()))
            });
        let (year, month) = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Every other admitted calendar lexical contains a nondigit separator, so BigDecimal rejects it before coefficient allocation; the extra scan is bounded by the existing input and retains the same None year and empty month.")]
        matches!(base, BuiltIn::GYear | BuiltIn::GYearMonth) {
            let (year, month) = if base == BuiltIn::GYearMonth {
                body.rsplit_once('-').unwrap_or((
                    body,
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Every lexically admitted gYearMonth has its required month separator, so this fallback is unreachable.")]
                    "",
                ))
            } else {
                (
                    body,
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Both gYear operands receive the same constant month sentinel; comparisons therefore remain equal. Empty and five-byte sentinels are inline CompactStrings, adding no allocation.")]
                    "",
                )
            };
            (BigDecimal::parse(year), CompactString::from(month))
        } else {
            (None, CompactString::default())
        };
        Self {
            timezone,
            instant,
            year,
            month,
        }
    }

    pub(super) fn compare(
        &self,
        other: &Self,
        base: BuiltIn,
        left: &str,
        right: &str,
    ) -> Option<Ordering> {
        if self.timezone.is_some() == other.timezone.is_some() {
            if let (Some(a), Some(b)) = (&self.instant, &other.instant) {
                return Some(a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            }
            if let (Some(a), Some(b)) = (&self.year, &other.year) {
                return Some(
                    a.cmp(b)
                        .then_with(|| self.month.cmp(&other.month))
                        .then_with(|| other.timezone.cmp(&self.timezone)),
                );
            }
            return compare_calendar_partial(base, left, right);
        }
        if let (Some(a), Some(b)) = (&self.instant, &other.instant) {
            compare_calendar_uncertainty(
                (&a.0, a.1.as_str()),
                self.timezone,
                (&b.0, b.1.as_str()),
                other.timezone,
            )
        } else if let (Some(a), Some(b)) = (&self.year, &other.year) {
            let order = a.cmp(b).then_with(|| self.month.cmp(&other.month));
            (order != Ordering::Equal).then_some(order)
        } else {
            compare_calendar_partial(base, left, right)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn campaign_calendar_preparation_computes_exact_instants_for_huge_years() {
        for (base, lexical) in [
            (BuiltIn::DateTime, "2000-01-02T03:04:05Z"),
            (BuiltIn::GYear, "123456789012345678901234567890"),
            (BuiltIn::Date, "123456789012345678901234567890-01-01"),
        ] {
            let value = CalendarValue::parse(base, lexical);
            assert!(value.instant.is_some() || value.year.is_some());
        }
        let huge = CalendarValue::parse(BuiltIn::Date, "10000000000000000000-01-01");
        let small = CalendarValue::parse(BuiltIn::Date, "2000-01-01");
        assert_eq!(
            huge.compare(
                &small,
                BuiltIn::Date,
                "10000000000000000000-01-01",
                "2000-01-01",
            ),
            Some(Ordering::Greater),
        );
    }

    #[test]
    fn campaign_large_negative_years_compare_numerically_and_keep_partial_order() {
        let earlier = "-123456789012345678901234567891";
        let later = "-123456789012345678901234567890";
        let a = CalendarValue::parse(BuiltIn::GYear, earlier);
        let b = CalendarValue::parse(BuiltIn::GYear, later);
        assert_eq!(
            a.compare(&b, BuiltIn::GYear, earlier, later),
            Some(Ordering::Less),
        );
        let zoned = format!("{later}Z");
        let z = CalendarValue::parse(BuiltIn::GYear, &zoned);
        assert_eq!(b.compare(&z, BuiltIn::GYear, later, &zoned), None);
        assert_eq!(
            a.compare(&z, BuiltIn::GYear, earlier, &zoned),
            Some(Ordering::Less),
        );
    }

    #[test]
    fn calendar_value_year_and_partial_fallbacks_when_instant_is_absent() {
        let ym1 = CalendarValue::parse(BuiltIn::GYearMonth, "999-01");
        let ym2 = CalendarValue::parse(BuiltIn::GYearMonth, "999-02");
        assert!(ym1.instant.is_none() && ym1.year.is_some());
        assert_eq!(
            ym1.compare(&ym2, BuiltIn::GYearMonth, "999-01", "999-02"),
            Some(Ordering::Less),
        );

        let ymz = CalendarValue::parse(BuiltIn::GYearMonth, "999-01Z");
        let ymp = CalendarValue::parse(BuiltIn::GYearMonth, "999-01+01:00");
        assert_eq!(
            ymz.compare(&ymp, BuiltIn::GYearMonth, "999-01Z", "999-01+01:00"),
            Some(Ordering::Greater),
        );

        assert_eq!(
            ym1.compare(&ymz, BuiltIn::GYearMonth, "999-01", "999-01Z"),
            None,
        );
        assert_eq!(
            ym2.compare(&ymz, BuiltIn::GYearMonth, "999-02", "999-01Z"),
            Some(Ordering::Greater),
        );

        let bad_a = CalendarValue::parse(BuiltIn::GMonth, "--99--");
        let bad_b = CalendarValue::parse(BuiltIn::GMonth, "--99--Z");
        assert!(bad_a.instant.is_none() && bad_a.year.is_none());
        assert_eq!(
            bad_a.compare(&bad_a, BuiltIn::GMonth, "--99--", "--99--"),
            Some(Ordering::Equal),
        );
        assert_eq!(
            bad_a.compare(&bad_b, BuiltIn::GMonth, "--99--", "--99--Z"),
            None,
        );

        let neg_big_year = CalendarValue::parse(BuiltIn::GYear, "-123456789012345678901234567890");
        assert!(neg_big_year.year.is_some());
        assert!(neg_big_year.month.is_empty());
    }
}
