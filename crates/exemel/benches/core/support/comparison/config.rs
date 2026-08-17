/// The three XSD simple-type varieties carrying enumeration facets.
#[derive(Clone, Copy)]
pub(in super::super) enum EnumerationVariety {
    /// Atomic integer values.
    Atomic,
    /// Lists of integer values.
    List,
    /// A union of integer and token values.
    Union,
}
