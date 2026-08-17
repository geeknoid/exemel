use crate::xpath::XPath;
use compact_str::CompactString;

/// The value form of a `<let>` (§5.4.5).
///
/// This is an `@value` `XPath` expression or, under clause 2, element content that forms a result-tree-fragment node-set.
/// `Fragment(i)` indexes the compiled schema's `fragments` table, which retains its owned source navigators.
/// Validation adds these fragments to the evaluation workspace so `$var/child` navigation and string-value work.
#[derive(Debug)]
pub(crate) enum LetValue {
    Expr(XPath),
    Fragment(u32),
}

/// A compiled `<let>` binding: its variable name and value form.
pub(crate) type SchLet = (CompactString, LetValue);
