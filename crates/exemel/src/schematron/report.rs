//! The result of validating a document.
//! Reports contain fired assertions and their referenced diagnostics and properties.

mod validation_message;
mod validation_report;

#[doc(inline)]
pub use validation_message::{Diagnostic, MessageKind, Property, ValidationMessage};
#[doc(inline)]
pub use validation_report::ValidationReport;
