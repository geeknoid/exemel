//! Character mappings for `translate`, shared by the optimizer and evaluator.

#[cfg(feature = "xslt")]
use crate::xpath::MaterializationBudget;
use alloc::vec;
use alloc::vec::Vec;

/// The widest code-point span of a `translate` mapping stored as a directly indexed table.
const DENSE_TRANSLATION_SPAN: u32 = 1024;

/// What `translate` does with one input character.
#[derive(Clone, Copy)]
pub(crate) enum Translation {
    /// The character is not in `from`, so it is copied unchanged.
    Keep,
    /// The character is in `from` and has a replacement in `to`.
    Replace(char),
    /// The character is in `from` past the end of `to`, so it is removed.
    Delete,
}

/// The first occurrence of a repeated `from` character wins.
pub(crate) enum TranslationTable {
    /// Indexed by code-point offset from `low`, for a `from` string over a narrow span.
    Dense { low: u32, entries: Vec<Translation> },
    /// Sorted by character, for a `from` string spread over distant code points.
    Sparse(Vec<(char, Translation)>),
}

impl TranslationTable {
    #[cfg(feature = "xslt")]
    pub(super) fn charge_retained(&self, budget: &MaterializationBudget) -> crate::Result<()> {
        budget.charge(size_of::<Self>() + 2 * size_of::<usize>())?;
        match self {
            Self::Dense { entries, .. } => {
                budget.charge_repeated(size_of::<Translation>(), entries.capacity())
            }
            Self::Sparse(entries) => {
                budget.charge_repeated(size_of::<(char, Translation)>(), entries.capacity())
            }
        }
    }

    /// Bound both preparation work and retained storage, including mappings with just two
    /// characters near opposite ends of the dense span.
    pub(super) fn prepare(from: &str, to: &str) -> Option<Self> {
        if from.is_empty() || from.len() > 256 || to.len() > 256 {
            return None;
        }
        let table = Self::new(from, to);
        if let Self::Dense { entries, .. } = &table
            && entries.len() > 4 * from.len()
        {
            return None;
        }
        Some(table)
    }

    pub(super) fn new(from: &str, to: &str) -> Self {
        let mut replacements = to.chars();
        let pairs = from.chars().map(move |character| {
            let translation = replacements
                .next()
                .map_or(Translation::Delete, Translation::Replace);
            (character, translation)
        });
        let (low, high) = from.chars().fold(
            (
                u32::MAX,
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Raising initial high from zero to one affects only nonempty from strings containing exclusively U+0000. Their dense table gains exactly one Translation::Keep slot for U+0001, which previously also fell outside the table and returned Keep. Other characters/from inputs, replacements, duplicates, deletes and sparse admission are unchanged. Extra memory and initialization are bounded to one fixed-size Translation entry.")]
                0,
            ),
            |(low, high), character| {
                (
                    low.min(u32::from(character)),
                    high.max(
                        // #[gamma::skip(expr.increment, tag="equivalent", reason="A Rust char is at most0x10ffff. Adding one only extends the dense table by one unused Keep entry; sparse lookup ignores these bounds.")]
                        u32::from(character),
                    ),
                )
            },
        );
        let span = (high +
            // #[gamma::skip(literal.int_increment, tag="equivalent", reason="An extra table slot starts as Keep and is never assigned unless its character is actually in from. Sparse lookup ignores span.")]
            1)
        .saturating_sub(low);
        if
        // #[gamma::skip(cond.always_true, cond.always_false, cond.negate, relational.le_to_ge, relational.le_to_lt, tag="equivalent", reason="Dense and stable-sorted sparse tables implement the same first-occurrence translation, deletion and Keep fallback. This threshold only chooses the representation; valid char bounds cap the dense span to0x110000 entries.")]
        span <= DENSE_TRANSLATION_SPAN {
            let mut entries = vec![Translation::Keep; span as usize];
            for (character, translation) in pairs {
                if let Some(entry @ Translation::Keep) =
                    entries.get_mut((u32::from(character) - low) as usize)
                {
                    *entry = translation;
                }
            }
            Self::Dense { low, entries }
        } else {
            let mut entries: Vec<_> = pairs.collect();
            entries.sort_by_key(|&(character, _)| character);
            entries.dedup_by_key(|&mut (character, _)| character);
            Self::Sparse(entries)
        }
    }

    pub(super) fn get(&self, character: char) -> Translation {
        match self {
            Self::Dense { low, entries } => entries
                .get(u32::from(character).wrapping_sub(*low) as usize)
                .copied()
                .unwrap_or(Translation::Keep),
            Self::Sparse(entries) => entries
                .binary_search_by_key(&character, |&(key, _)| key)
                .map_or(Translation::Keep, |index| entries[index].1),
        }
    }
}
