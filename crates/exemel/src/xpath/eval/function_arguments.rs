use alloc::string::String;

use super::{DynCtx, Evaluator};
use crate::Result;
use crate::dom::Navigator;
use crate::xpath::Value;
use crate::xpath::ast::Expr;
use crate::xpath::context::VariableLookup;

pub(super) trait FunctionArguments {
    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn expression(&self, _index: usize) -> Option<&Expr> {
        None
    }

    /// Evaluate or take one argument. Each argument must be read at most once.
    fn evaluate<N: Navigator + ?Sized, V: VariableLookup>(
        &self,
        evaluator: &Evaluator<'_, N, V>,
        index: usize,
        context: &DynCtx,
    ) -> Result<Value>;

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "FunctionArguments::evaluate_boolean is internal. Its sole production caller is Evaluator::arg_boolean, and the only invocations of arg_boolean are the Not and Boolean core-function arms, both passing literal index zero. Shadowing that index with usize::default()==0 therefore selects exactly the same expression/value and performs exactly the same evaluation, charges, errors and callbacks; there is no added variable-size work.")]
    fn evaluate_boolean<N: Navigator + ?Sized, V: VariableLookup>(
        &self,
        evaluator: &Evaluator<'_, N, V>,
        index: usize,
        context: &DynCtx,
    ) -> Result<bool> {
        self.evaluate(evaluator, index, context)
            .map(|value| value.to_boolean())
    }
}

impl FunctionArguments for [Expr] {
    fn len(&self) -> usize {
        self.len()
    }

    fn expression(&self, index: usize) -> Option<&Expr> {
        self.get(index)
    }

    fn evaluate<N: Navigator + ?Sized, V: VariableLookup>(
        &self,
        evaluator: &Evaluator<'_, N, V>,
        index: usize,
        context: &DynCtx,
    ) -> Result<Value> {
        self.get(index).map_or_else(
            || Ok(Value::Str(String::new())),
            |expr| evaluator.eval(expr, context),
        )
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "FunctionArguments::evaluate_boolean is internal. Its sole production caller is Evaluator::arg_boolean, and the only invocations of arg_boolean are the Not and Boolean core-function arms, both passing literal index zero. Shadowing that index with usize::default()==0 therefore selects exactly the same expression/value and performs exactly the same evaluation, charges, errors and callbacks; there is no added variable-size work.")]
    fn evaluate_boolean<N: Navigator + ?Sized, V: VariableLookup>(
        &self,
        evaluator: &Evaluator<'_, N, V>,
        index: usize,
        context: &DynCtx,
    ) -> Result<bool> {
        self.get(index).map_or(
            Ok(
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The [Expr] boolean accessor is called only by Evaluator::arg_boolean at literal index zero, from Not/Boolean. eval_core_function rejects nonmatching function.accepts(args.len()) before dispatch, and both functions require exactly one argument. self.get(0) is therefore Some on every admitted call; the mutated missing-index fallback is unreachable. The same expression and charges execute.")]
                false,
            ),
            |expr| evaluator.eval_boolean(expr, context),
        )
    }
}
