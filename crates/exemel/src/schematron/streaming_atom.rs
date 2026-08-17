use crate::Atom;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum StreamingAtom {
    Schema(Atom),
    Instance(Atom),
}
