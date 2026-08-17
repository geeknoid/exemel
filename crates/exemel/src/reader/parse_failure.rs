//! Reader type `ParseFailure`.

use crate::Error;
use alloc::boxed::Box;

pub(super) enum ParseFailure {
    // Boxed although `Error` is one pointer wide: storing it unboxed measured up to 3.8% more
    // instructions on successful parses, because it changes how the hot parse loop is inlined.
    Error(Box<Error>),
    NeedMore,
    /// An external resource is needed before the parse can continue.
    ///
    /// Carried in the failure rather than recorded in parser state so that the `&self` resolution
    /// sites can raise it. Handled exactly like [`ParseFailure::NeedMore`]: the parser is rolled
    /// back, and the identical call is retried once the caller has supplied the resource.
    NeedResource {
        public_id: Option<Box<str>>,
        system_id: Box<str>,
    },
}

const _: () = {
    assert!(
        size_of::<ParseFailure>() <= 40,
        "ParseFailure must stay small because every parser step returns it"
    );
    assert!(
        size_of::<Result<(), ParseFailure>>() <= 40,
        "Result<(), ParseFailure> must stay small because every parser step returns it"
    );
};

impl From<Error> for ParseFailure {
    fn from(e: Error) -> Self {
        Self::Error(Box::new(e))
    }
}
