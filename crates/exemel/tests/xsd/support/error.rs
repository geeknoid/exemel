use super::CompilationError;
use super::{TestErrorSource as Error, ValidationErrors};
use core::{error::Error as StdError, fmt};

/// Failure stages in test-only compile/parse/validate pipelines.
#[derive(Debug)]
pub(crate) enum TestXsdError {
    Schema(CompilationError),
    Parse(Error),
    Invalid(ValidationErrors),
}

#[expect(
    clippy::fallible_impl_from,
    reason = "an assessment error that is not Parse or Processing fails the test"
)]
impl From<super::AssessmentError> for TestXsdError {
    fn from(error: super::AssessmentError) -> Self {
        // The library unit tests also compile this file and see every variant, so a wildcard arm
        // is unreachable there.
        match error {
            super::AssessmentError::Parse(error) => Self::Parse(error),
            other => {
                let super::AssessmentError::Processing(errors) = other else {
                    panic!("unexpected assessment error: {other}");
                };
                Self::Invalid(errors)
            }
        }
    }
}

impl fmt::Display for TestXsdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Schema(error) => error.fmt(f),
            Self::Parse(error) => error.fmt(f),
            Self::Invalid(errors) => errors.fmt(f),
        }
    }
}

impl StdError for TestXsdError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Schema(error) => Some(error),
            Self::Parse(error) => Some(error),
            Self::Invalid(errors) => Some(errors),
        }
    }
}
