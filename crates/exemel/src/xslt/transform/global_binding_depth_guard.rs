use super::MAX_GLOBAL_DEPENDENCY_DEPTH;
use crate::UsizeCell;
use crate::{Error, Position, Result};
use alloc::format;
use alloc::sync::Arc;

pub(super) struct GlobalBindingDepthGuard {
    depth: Arc<UsizeCell>,
}

impl GlobalBindingDepthGuard {
    pub(super) fn enter(depth: &Arc<UsizeCell>, name: &str) -> Result<Self> {
        if !depth.try_increment_below(MAX_GLOBAL_DEPENDENCY_DEPTH as usize + 1) {
            return Err(
                Error::depth_limit_exceeded(Position::START).with_context(format!(
                    "maximum global variable dependency depth exceeded at: {name}"
                )),
            );
        }
        Ok(Self {
            depth: Arc::clone(depth),
        })
    }
}

impl Drop for GlobalBindingDepthGuard {
    fn drop(&mut self) {
        self.depth.decrement_saturating();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    #[expect(
        clippy::panic,
        reason = "test requires rejecting excess dependency depth"
    )]
    fn dependency_boundary_and_failed_admission_restore_depth() {
        let depth = Arc::new(UsizeCell::new(0));
        let guards: Vec<_> = (0..=MAX_GLOBAL_DEPENDENCY_DEPTH)
            .map(|_| GlobalBindingDepthGuard::enter(&depth, "g").expect("permitted depth"))
            .collect();
        assert_eq!(depth.get(), MAX_GLOBAL_DEPENDENCY_DEPTH as usize + 1);
        let Err(error) = GlobalBindingDepthGuard::enter(&depth, "blocked") else {
            panic!("excess depth must fail");
        };
        assert!(error.is_depth_limit_exceeded());
        assert_eq!(depth.get(), guards.len());
        drop(guards);
        assert_eq!(depth.get(), 0);
        let guard = GlobalBindingDepthGuard::enter(&depth, "retry").expect("depth released");
        drop(guard);
        assert_eq!(depth.get(), 0);

        let guard = GlobalBindingDepthGuard::enter(&depth, "saturating").expect("entered");
        depth.decrement_saturating();
        assert_eq!(depth.get(), 0);
        drop(guard);
        assert_eq!(depth.get(), 0);
    }
}
