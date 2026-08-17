use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use super::function_arguments::FunctionArguments;
use super::{DynCtx, Evaluator};
use crate::dom::Navigator;
use crate::xpath::Value;
use crate::xpath::context::VariableLookup;
use crate::{Error, Position, Result};

pub(super) struct EvaluatedArguments {
    values: Vec<Cell<Option<Value>>>,
}

impl EvaluatedArguments {
    pub(super) fn new(values: Vec<Value>) -> Self {
        Self {
            values: values
                .into_iter()
                .map(|value| Cell::new(Some(value)))
                .collect(),
        }
    }
}

impl FunctionArguments for EvaluatedArguments {
    fn len(&self) -> usize {
        self.values.len()
    }

    fn evaluate<N: Navigator + ?Sized, V: VariableLookup>(
        &self,
        evaluator: &Evaluator<'_, N, V>,
        index: usize,
        _context: &DynCtx,
    ) -> Result<Value> {
        self.values.get(index).map_or_else(
            || Ok(Value::Str(String::new())),
            |value| {
                let value = value.take().ok_or_else(|| {
                    Error::well_formedness(Position::START)
                        .with_context("XPath already consumed this function argument")
                })?;
                value.validate_source(evaluator.doc)?;
                Ok(value)
            },
        )
    }
}
