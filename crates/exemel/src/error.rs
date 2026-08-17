//! The crate error type, its categories, and input positions.

mod error_category;
mod error_kind;
#[path = "error/error.rs"]
mod error_type;
mod position;

pub use error_category::ErrorCategory;
pub(crate) use error_kind::ErrorKind;
#[doc(inline)]
pub use error_type::{Error, Result};
#[doc(inline)]
pub use position::Position;
