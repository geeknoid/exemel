use super::Arity;
use alloc::string::String;

#[derive(Clone, Debug)]
pub(crate) struct FunctionDeclaration {
    pub(crate) name: String,
    pub(crate) arity: Arity,
    pub(crate) effect: Option<&'static str>,
}
