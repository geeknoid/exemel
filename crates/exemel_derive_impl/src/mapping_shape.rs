//! The XML representation selected after Rust shape analysis.

use syn::{Field, Member, punctuated::Punctuated, token::Comma};

pub(super) enum MappingShape<'a> {
    Named,
    Unit,
    Tuple(&'a Punctuated<Field, Comma>),
    Transparent { field: &'a Field, member: Member },
}
