#[derive(Debug, Default)]
pub(crate) struct DrainStats {
    pub(crate) bytes: usize,
    pub(crate) views: usize,
    pub(crate) max_view: usize,
    pub(crate) pushes: usize,
}
