//! Feature-gated read-only compact document store.

mod read_only_document;

pub(crate) use read_only_document::RoBuilder;

#[doc(inline)]
#[cfg_attr(
    not(feature = "readonly-dom"),
    expect(unreachable_pub, reason = "XInclude uses the store privately")
)]
pub use read_only_document::ReadOnlyDocument;
