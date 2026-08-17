use super::super::built_in::BuiltIn;
use super::facets::is_decimal_family;
use super::ordered_value::OrderedValue;
use compact_str::CompactString;

#[derive(Clone, Debug)]
pub(in crate::xsd::validate) struct PreparedOrderedRange {
    pub(super) base: BuiltIn,
    values: [Option<OrderedValue>; 4],
}

impl PreparedOrderedRange {
    pub(in crate::xsd::validate) fn new(
        base: BuiltIn,
        bounds: [Option<&CompactString>; 4],
    ) -> Option<Self> {
        if
        // #[gamma::skip(logical.or_remove_left, logical.or_remove_right, logical.or_to_and, cond.always_false, tag="equivalent", reason="This admission only avoids work: OrderedValue::parse returns None for every decimal primitive, and mapping an absent bound also yields None. Either excluded case therefore still reaches then_some(false) and returns None.")]
        is_decimal_family(base) || bounds.iter().all(Option::is_none) {
            return None;
        }

        let values = bounds.map(|bound| bound.and_then(|bound| OrderedValue::parse(base, bound)));
        values
            .iter()
            .any(Option::is_some)
            .then_some(Self { base, values })
    }

    // #[gamma::skip(fn_value.none, tag="equivalent", reason="check_range reparses the original bound whenever this optional parsed-bound cache misses; both paths use the same OrderedValue parser and comparator.")]
    pub(super) fn bound(&self, index: usize) -> Option<&OrderedValue> {
        self.values[index].as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::model::Facets;
    use super::super::facets::check_range;
    use super::*;

    #[test]
    fn prepared_range_errors_match_unprepared_inclusive_and_exclusive_bounds() {
        for (base, minimum, maximum, values) in [
            (BuiltIn::Float, "-10", "10", ["-11", "0", "10", "NaN"]),
            (BuiltIn::Double, "-10", "10", ["-11", "0", "10", "INF"]),
            (
                BuiltIn::DateTime,
                "2000-01-01T00:00:00Z",
                "2030-01-01T00:00:00Z",
                [
                    "1999-01-01T00:00:00Z",
                    "2010-01-01T00:00:00Z",
                    "2030-01-01T00:00:00Z",
                    "2000-01-01T00:00:00",
                ],
            ),
            (
                BuiltIn::Duration,
                "P1M",
                "P1Y",
                ["P1D", "P3M", "P1Y", "P30D"],
            ),
            (
                BuiltIn::GYear,
                "2000",
                "2030",
                ["1999", "2020", "2030", "2000Z"],
            ),
        ] {
            let mut prepared = Facets {
                min_inclusive: Some(minimum.into()),
                max_exclusive: Some(maximum.into()),
                ..Facets::default()
            };
            prepared.prepare_bounds();
            prepared.prepare_ordered_range(base);
            let mut unprepared = prepared.clone();
            unprepared.prepared_ordered_range = None;
            for value in values {
                assert_eq!(
                    check_range(base, value, &prepared),
                    check_range(base, value, &unprepared),
                    "{base:?}: {value}"
                );
            }
        }
    }
}
