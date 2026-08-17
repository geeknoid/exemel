use super::super::built_in::BuiltIn;
use super::calendar_value::CalendarValue;
use super::duration_value::DurationValue;
use super::facets::{compare_ordered, f32_of, parse_xsd_float};
#[cfg(test)]
use core::cell::Cell;
use core::cmp::Ordering;

#[cfg(test)]
std::thread_local! {
    static LEXICAL_COMPARISONS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Debug)]
pub(super) enum OrderedValue {
    Float(f32),
    Double(f64),
    Calendar(CalendarValue),
    Duration(DurationValue),
}

impl OrderedValue {
    pub(super) fn parse(base: BuiltIn, value: &str) -> Option<Self> {
        match base {
            BuiltIn::Float => f32_of(value).map(Self::Float),
            BuiltIn::Double => parse_xsd_float(value).map(Self::Double),
            BuiltIn::Date
            | BuiltIn::DateTime
            | BuiltIn::DateTimeStamp
            | BuiltIn::Time
            | BuiltIn::GYear
            | BuiltIn::GYearMonth
            | BuiltIn::GMonth
            | BuiltIn::GDay
            | BuiltIn::GMonthDay => Some(Self::Calendar(CalendarValue::parse(base, value))),
            BuiltIn::Duration | BuiltIn::YearMonthDuration | BuiltIn::DayTimeDuration => {
                DurationValue::parse(value).map(Self::Duration)
            }

            _ => None,
        }
    }

    pub(super) fn compare(
        &self,
        other: &Self,
        base: BuiltIn,
        left: &str,
        right: &str,
    ) -> Option<Ordering> {
        match (self, other) {
            (Self::Float(a), Self::Float(b)) => a.partial_cmp(b),
            (Self::Double(a), Self::Double(b)) => a.partial_cmp(b),
            (Self::Calendar(a), Self::Calendar(b)) => a.compare(b, base, left, right),
            (Self::Duration(a), Self::Duration(b)) => a.compare(b),
            _ => {
                #[cfg(test)]
                LEXICAL_COMPARISONS.with(|count| count.set(count.get() + 1));
                compare_ordered(base, left, right)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn campaign_repeated_prepared_comparisons_do_not_reparse_the_lexical_operands() {
        for (base, left, right) in [
            (BuiltIn::Float, "1.25", "2.5"),
            (BuiltIn::Double, "1.25", "2.5"),
            (BuiltIn::Date, "2000-01-01Z", "2000-01-02Z"),
            (BuiltIn::Duration, "PT1S", "PT2S"),
        ] {
            let a = OrderedValue::parse(base, left).expect("left");
            let b = OrderedValue::parse(base, right).expect("right");
            LEXICAL_COMPARISONS.with(|count| count.set(0));
            for _ in 0..3 {
                assert_eq!(a.compare(&b, base, left, right), Some(Ordering::Less));
            }
            assert_eq!(LEXICAL_COMPARISONS.with(Cell::get), 0, "{base:?}");
        }
    }

    #[test]
    fn parsed_ordered_values_match_existing_partial_orders() {
        for (base, left, right) in [
            (BuiltIn::Float, "16777217", "16777216"),
            (BuiltIn::Float, "NaN", "1"),
            (BuiltIn::Double, "-INF", "INF"),
            (
                BuiltIn::DateTime,
                "2001-01-01T00:00:00Z",
                "2001-01-01T01:00:00+01:00",
            ),
            (
                BuiltIn::DateTime,
                "2001-01-01T00:00:00",
                "2001-01-01T00:00:00Z",
            ),
            (
                BuiltIn::DateTime,
                "2001-01-01T00:00:00",
                "2001-02-01T00:00:00Z",
            ),
            (BuiltIn::Date, "2001-01-01Z", "2001-02-01Z"),
            (
                BuiltIn::Date,
                "123456789012345678901-01-01",
                "123456789012345678902-01-01",
            ),
            (BuiltIn::Date, "2001-01-01", "123456789012345678901-01-01"),
            (BuiltIn::Date, "2001-01-01Z", "123456789012345678901-01-01"),
            (BuiltIn::Time, "12:00:00.100Z", "12:00:00.1Z"),
            (BuiltIn::GYear, "2000+14:00", "2000-14:00"),
            (BuiltIn::GYear, "2000", "1999Z"),
            (
                BuiltIn::GYear,
                "123456789012345678901234567890",
                "123456789012345678901234567891Z",
            ),
            (
                BuiltIn::GYear,
                "123456789012345678901234567890",
                "123456789012345678901234567891",
            ),
            (BuiltIn::GYearMonth, "-0001-01", "-0001-02"),
            (
                BuiltIn::GYearMonth,
                "123456789012345678901234567890-01",
                "123456789012345678901234567890-02",
            ),
            (
                BuiltIn::GYearMonth,
                "123456789012345678901234567890-01Z",
                "123456789012345678901234567890-01+01:00",
            ),
            (BuiltIn::GYearMonth, "2000-01", "2000-01Z"),
            (BuiltIn::GMonth, "--05", "--06"),
            (BuiltIn::GMonth, "--05Z", "--06Z"),
            (BuiltIn::GDay, "---01", "---02Z"),
            (BuiltIn::GMonthDay, "--02-29Z", "--03-01Z"),
            (BuiltIn::Duration, "P1M", "P30D"),
            (BuiltIn::Duration, "-PT0.1S", "PT0S"),
            (BuiltIn::Duration, "P1DT5H", "PT29H"),
            (BuiltIn::Duration, "P400Y", "P146097D"),
        ] {
            let a = OrderedValue::parse(base, left).expect("valid left ordered value");
            let b = OrderedValue::parse(base, right).expect("valid right ordered value");
            assert_eq!(
                a.compare(&b, base, left, right),
                compare_ordered(base, left, right),
                "{base:?}: {left} vs {right}"
            );
        }
    }

    #[test]
    fn values_of_different_kinds_compare_lexically() {
        assert_eq!(
            OrderedValue::Float(1.0).compare(&OrderedValue::Double(2.0), BuiltIn::Double, "1", "2"),
            compare_ordered(BuiltIn::Double, "1", "2")
        );
    }
}
