use super::super::model::DerivationMethod;

#[derive(Clone, Copy)]
pub(super) enum XsiDerivationVerdict {
    Allowed,
    Blocked(DerivationMethod),
    Unrelated,
}
