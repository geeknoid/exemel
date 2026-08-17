use super::facets::{duration_components_cmp, duration_value, signed_duration_seconds};
use compact_str::CompactString;
use core::cmp::Ordering;
use ibig::IBig;

#[derive(Clone, Debug)]
pub(super) struct DurationValue {
    months: IBig,
    seconds: IBig,
    fraction: CompactString,
}

impl DurationValue {
    pub(super) fn parse(value: &str) -> Option<Self> {
        let (months, seconds, fraction, negative) = duration_value(value)?;
        let (seconds, fraction) = signed_duration_seconds(seconds, fraction, negative);
        Some(Self {
            months,
            seconds,
            fraction: CompactString::from(fraction.as_ref()),
        })
    }

    pub(super) fn compare(&self, other: &Self) -> Option<Ordering> {
        duration_components_cmp(
            &self.months,
            &self.seconds,
            &self.fraction,
            &other.months,
            &other.seconds,
            &other.fraction,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dec10_duration_parse_rejects_malformed_values_without_panicking() {
        for invalid in ["", "P", "PT", "P1", "P1Yjunk", "P-1D"] {
            assert!(DurationValue::parse(invalid).is_none(), "{invalid}");
        }
        let a = DurationValue::parse("-PT1.25S").expect("duration");
        let b = DurationValue::parse("-PT1.250S").expect("duration");
        assert_eq!(a.compare(&b), Some(Ordering::Equal));
    }
}
