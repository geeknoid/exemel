use core::cell::Cell;

use super::schema::Schema;

pub(super) const DEFAULT_TUPLE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const DEFAULT_TUPLE_ENTRIES: usize = 100_000;

/// Cumulative allocation allowance, including temporary tuples and membership indexes.
/// Not refunding released storage also bounds repeated allocation across sibling scopes.
pub(super) struct IdentityBudget {
    bytes: Cell<usize>,
    entries: Cell<usize>,
}

impl Default for IdentityBudget {
    fn default() -> Self {
        Self {
            bytes: Cell::new(DEFAULT_TUPLE_BYTES),
            entries: Cell::new(DEFAULT_TUPLE_ENTRIES),
        }
    }
}

impl IdentityBudget {
    pub(super) fn new(schema: &Schema) -> Self {
        Self {
            bytes: Cell::new(schema.identity_tuple_bytes),
            entries: Cell::new(schema.identity_tuple_entries),
        }
    }

    pub(super) fn reserve(&self, bytes: usize, entries: usize) -> Result<(), crate::Error> {
        let remaining_bytes = self.bytes.get().checked_sub(bytes).ok_or_else(|| {
            crate::Error::resource_limit(crate::Position::START)
                .with_context("XSD identity tuple byte limit exceeded")
        })?;
        let remaining_entries = self.entries.get().checked_sub(entries).ok_or_else(|| {
            crate::Error::resource_limit(crate::Position::START)
                .with_context("XSD identity tuple entry limit exceeded")
        })?;
        self.bytes.set(remaining_bytes);
        self.entries.set(remaining_entries);
        Ok(())
    }
}

pub(super) fn charge(work: &mut u64, cost: usize) -> Result<(), crate::Error> {
    *work = work
        .checked_sub(u64::try_from(cost).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "u64::try_from(usize) never fails on targets with <= 64-bit pointers.")]
            u64::MAX,
        ))
        .ok_or_else(|| {
            crate::Error::resource_limit(crate::Position::START)
                .with_context(super::check::VALIDATION_WORK_LIMIT)
        })?;
    Ok(())
}

pub(super) fn comparison_cost(bytes: usize, entries: usize) -> usize {
    bytes
        .saturating_add(1)
        .saturating_mul(entries.checked_ilog2().unwrap_or(0) as usize + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn default_budget_exact_reserves_error_messages_and_comparison_cost() {
        let def = IdentityBudget::default();
        assert_eq!(def.bytes.get(), DEFAULT_TUPLE_BYTES);
        assert_eq!(def.entries.get(), DEFAULT_TUPLE_ENTRIES);

        let mut schema = Schema::new();
        schema.identity_tuple_bytes = 10;
        schema.identity_tuple_entries = 1;
        let budget = IdentityBudget::new(&schema);
        budget.reserve(10, 0).expect("exact byte limit succeeds");

        let byte_err = budget
            .reserve(1, 0)
            .expect_err("exceeding byte limit fails")
            .to_string();
        assert!(
            byte_err.contains("XSD identity tuple byte limit exceeded"),
            "{byte_err}"
        );

        budget.reserve(0, 1).expect("exact entry limit succeeds");
        let entry_err = budget
            .reserve(0, 1)
            .expect_err("exceeding entry limit fails")
            .to_string();
        assert!(
            entry_err.contains("XSD identity tuple entry limit exceeded"),
            "{entry_err}"
        );

        assert_eq!(comparison_cost(0, 1), 1);
        assert_eq!(comparison_cost(3, 4), 12);
    }
}
