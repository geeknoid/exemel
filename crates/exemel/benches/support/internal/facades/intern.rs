use crate::Interner;
use alloc::string::String;
use core::hint::black_box;

/// Benchmark interning with each input and resulting atom individually observable.
#[must_use]
#[inline]
pub fn intern_many(names: &[String]) -> usize {
    let mut interner = Interner::new();
    for name in names {
        black_box(interner.intern(black_box(name)));
    }
    interner.len()
}

/// Benchmark name-table growth for a prebuilt input corpus.
#[must_use]
#[inline]
pub fn intern_scale(names: &[String]) -> usize {
    let mut interner = Interner::new();
    for name in black_box(names) {
        interner.intern(name);
    }
    interner.len()
}
