use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::mem;
use core::ops::{Deref, DerefMut};

pub(super) struct VecScratch<T> {
    pool: Rc<RefCell<Vec<Vec<T>>>>,
    buffer: Vec<T>,
}

impl<T> VecScratch<T> {
    pub(super) fn new(pool: Rc<RefCell<Vec<Vec<T>>>>) -> Self {
        let mut buffer = pool.borrow_mut().pop().unwrap_or_default();
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only VecScratch::drop returns vectors to this private pool, and it always clears every vector before pushing it.")]
        buffer.clear();
        Self { pool, buffer }
    }
}

impl<T> Deref for VecScratch<T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Self::Target {
        &self.buffer
    }
}

impl<T> DerefMut for VecScratch<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buffer
    }
}

impl<T> Drop for VecScratch<T> {
    fn drop(&mut self) {
        self.buffer.clear();
        let mut pool = self.pool.borrow_mut();
        if
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.eq_to_ne, literal.int_increment, tag = "equivalent", reason = "This guard changes only pool reservation timing; push always returns the cleared buffer and grows storage itself. Reserving four entries early adds bounded slack, never an unbounded allocation or a different pooled value.")]
        pool.capacity() == 0 {
            // #[gamma::skip(stmt.delete_call, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "These variants change only the initial pool hint between zero, one, three, four, five or automatic push growth; all cleared buffers are still returned, with bounded initial storage and amortized vector growth.")]
            pool.reserve(4);
        }
        pool.push(mem::take(&mut self.buffer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_buffers_keep_outer_contents_and_return_empty_storage() {
        let pool = Rc::new(RefCell::new(Vec::new()));
        let mut outer = VecScratch::new(Rc::clone(&pool));
        outer.push(7);
        {
            let mut inner = VecScratch::new(Rc::clone(&pool));
            inner.extend([1, 2, 3]);
            assert_eq!(&**outer, &[7]);
        };
        {
            let mut reused = VecScratch::new(Rc::clone(&pool));
            assert!(reused.is_empty());
            reused.resize(3, 0);
            assert_eq!(&**reused, &[0, 0, 0]);
        };
        assert_eq!(&**outer, &[7]);
        drop(outer);
        assert!(pool.borrow().iter().all(Vec::is_empty));
    }
}
