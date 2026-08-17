//! XSLT type `SortValue`.

use crate::Result;
use crate::xpath::MaterializationBudget;
use crate::xslt::helpers::fold_sort_text;
use alloc::string::String;

#[derive(Clone)]
pub(super) enum SortValue {
    /// Text and its lowercase fold from `fold_sort_text`, computed once for each row.
    Text {
        text: String,
        folded: Option<String>,
    },
    Number(f64),
}

impl SortValue {
    pub(super) fn text(text: String, budget: &MaterializationBudget) -> Result<Self> {
        let folded = fold_sort_text(&text);
        if let Some(folded) = &folded {
            budget.charge(folded.len())?;
        }
        Ok(Self::Text { text, folded })
    }
}
