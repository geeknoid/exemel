use super::scoped_output::ScopedOutput;

pub(super) struct ScopeGuard<'a, W: ScopedOutput> {
    pub(super) writer: &'a mut W,
    pub(super) armed: bool,
}

impl<W: ScopedOutput> Drop for ScopeGuard<'_, W> {
    fn drop(&mut self) {
        if self.armed {
            self.writer.abort_scope();
        }
    }
}
