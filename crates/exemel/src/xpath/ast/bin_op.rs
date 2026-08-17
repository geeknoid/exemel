//! Binary operators.

/// A binary operator.
///
/// [`Expr`](super::Expr) uses this to represent binary expressions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BinOp {
    /// `or`
    Or,
    /// `and`
    And,
    /// `=`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `div`
    Div,
    /// `mod`
    Mod,
    /// `XPath` 2.0 value comparison `eq` (single-item, typed).
    ValueEq,
    /// `XPath` 2.0 value comparison `ne`.
    ValueNe,
    /// `XPath` 2.0 value comparison `lt`.
    ValueLt,
    /// `XPath` 2.0 value comparison `le`.
    ValueLe,
    /// `XPath` 2.0 value comparison `gt`.
    ValueGt,
    /// `XPath` 2.0 value comparison `ge`.
    ValueGe,
}

impl BinOp {
    pub(in crate::xpath) const fn is_comparison(self) -> bool {
        !matches!(
            self,
            Self::Or | Self::And | Self::Add | Self::Sub | Self::Mul | Self::Div | Self::Mod
        )
    }
}
