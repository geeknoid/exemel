use alloc::boxed::Box;
use alloc::string::String;

#[derive(Clone, Debug)]
pub(crate) struct VariableUse {
    pub(crate) references: Box<[String]>,
    pub(crate) read_all: bool,
}
