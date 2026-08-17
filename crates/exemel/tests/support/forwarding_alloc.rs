//! Shared `GlobalAlloc` forwarding wrapper for allocation tests and benchmarks.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use std::alloc::System;

/// Policy hooks invoked around forwarding allocation calls to [`System`].
///
/// Implementations must never allocate inside any hook, because they execute inside the global
/// allocator and would re-enter.
pub(crate) trait AllocPolicy {
    /// Returns `true` to reject an allocation or reallocation of `size` bytes by returning null.
    #[inline]
    fn reject(&self, _size: usize) -> bool {
        false
    }

    /// Records a successful allocation of `size` bytes.
    #[inline]
    fn on_alloc(&self, _size: usize) {}

    /// Records a deallocation of `size` bytes.
    #[inline]
    fn on_dealloc(&self, _size: usize) {}

    /// Records a successful reallocation from `old_size` to `new_size` bytes.
    #[inline]
    fn on_realloc(&self, old_size: usize, new_size: usize) {
        self.on_dealloc(old_size);
        self.on_alloc(new_size);
    }
}

/// A `GlobalAlloc` wrapper that forwards every operation unchanged to [`System`] while invoking
/// the policy hooks `P`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ForwardingAllocator<P>(pub(crate) P);

// SAFETY: accepted operations forward the caller's pointer, layout, and new size unchanged to
// `System`, so the allocator contract is `System`'s contract. Rejected allocations return null
// without modifying or consuming any existing allocation. Policy hooks do not allocate.
unsafe impl<P: AllocPolicy> GlobalAlloc for ForwardingAllocator<P> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if self.0.reject(layout.size()) {
            return ptr::null_mut();
        }
        // SAFETY: `layout` is forwarded unchanged from a caller who already satisfied the
        // `GlobalAlloc::alloc` contract.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            self.0.on_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.0.on_dealloc(layout.size());
        // SAFETY: `ptr` and `layout` are forwarded unchanged; `ptr` came from this allocator,
        // which delegates every allocation to `System`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if self.0.reject(layout.size()) {
            return ptr::null_mut();
        }
        // SAFETY: `layout` is forwarded unchanged from a caller who already satisfied the
        // `GlobalAlloc::alloc_zeroed` contract.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            self.0.on_alloc(layout.size());
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if self.0.reject(new_size) {
            return ptr::null_mut();
        }
        // SAFETY: `ptr`, `layout`, and `new_size` are forwarded unchanged; `ptr` came from this
        // allocator, which delegates to `System`, and failed reallocations leave `ptr` intact.
        let ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !ptr.is_null() {
            self.0.on_realloc(layout.size(), new_size);
        }
        ptr
    }
}
