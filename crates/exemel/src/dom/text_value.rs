#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextId(u32);

impl TextId {
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("text value overflow"))
    }

    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TextValue {
    pub(crate) start: u32,
    pub(crate) len: u32,
}

impl TextValue {
    pub(crate) fn new(start: usize, len: usize) -> Self {
        Self {
            start: u32::try_from(start).expect("text arena overflow"),
            len: u32::try_from(len).expect("text value overflow"),
        }
    }
}
