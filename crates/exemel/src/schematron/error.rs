//! Internal error construction shared across the schema-compilation modules.

use crate::{Error, Position};
use alloc::string::ToString;

/// Build a well-formedness [`Error`] carrying `message` as context.
pub(super) fn err(message: &str) -> Error {
    Error::well_formedness(Position::START).with_context(message.to_string())
}
