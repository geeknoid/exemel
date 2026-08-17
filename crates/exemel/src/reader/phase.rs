//! Reader type `Phase`.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    Start,
    Content,
    Done,
}
