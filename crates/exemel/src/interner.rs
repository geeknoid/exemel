//! String interning: [`Atom`] and [`Interner`].
//!
//! Dense `u32` atoms make equality and hashing integer operations while storing each string once.

mod atom;
#[cfg(all(
    exemel_seeded_hash,
    any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    )
))]
mod imported_names;
#[path = "interner/interner.rs"]
mod store;

#[doc(inline)]
pub(crate) use atom::Atom;
pub(crate) use atom::{XML_NS_URI, XMLNS_NS_URI};
#[doc(inline)]
pub(crate) use store::Interner;
pub(crate) use store::pack_short;
pub(crate) use store::{DISTINCT_NAME_BYTE_LIMIT, DISTINCT_NAME_LIMIT};

#[cfg(test)]
mod thread_safety_tests {
    //! Internal name storage remains shareable across threads.

    use super::Interner;

    #[test]
    fn interner_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Interner>();
    }
}
