use super::TransformBudget;
use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
use core::num::NonZeroUsize;

/// The limits and settings for the navigator verification functions and manifest checks.
///
/// The functions take the options by reference and copy them at the start.
/// The options do not configure XML parsing, key trust, or your cryptography.
/// The defaults are:
///
/// - A transform budget of 268,435,456 steps for each signature or manifest.
/// - An operation budget of 268,435,456 steps for all signatures of one `verify_all*` call.
/// - At most 64 signatures for one `verify_all*` call.
/// - At most 65,536 bytes in one incremental digest update.
/// - No XSLT transforms.
///
/// # Examples
///
/// ```
/// use core::num::NonZeroUsize;
/// use exemel::dsig::{TransformBudget, VerificationOptions};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let defaults = VerificationOptions::new();
/// assert_eq!(defaults.max_signatures(), 64);
/// assert_eq!(defaults.output_chunk_size().get(), 65_536);
/// assert!(!defaults.xslt_transforms());
///
/// let strict = defaults
///     .with_max_signatures(1)
///     .with_transform_budget(TransformBudget::new(100_000))
///     .with_operation_budget(TransformBudget::new(1_000_000))
///     .with_output_chunk_size(NonZeroUsize::new(4096).ok_or("zero")?);
/// assert_eq!(strict.max_signatures(), 1);
/// assert_eq!(strict.transform_budget().steps(), Some(100_000));
/// assert_eq!(strict.operation_budget().steps(), Some(1_000_000));
/// assert_eq!(strict.output_chunk_size().get(), 4096);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VerificationOptions {
    transform_budget: TransformBudget,
    output_chunk_size: NonZeroUsize,
    operation_budget: TransformBudget,
    max_signatures: usize,
    xslt_transforms: bool,
}

impl Default for VerificationOptions {
    fn default() -> Self {
        Self {
            transform_budget: TransformBudget::default(),
            output_chunk_size: DEFAULT_OUTPUT_CHUNK_SIZE,
            operation_budget: TransformBudget::default(),
            max_signatures: 64,
            xslt_transforms: false,
        }
    }
}

impl VerificationOptions {
    /// Returns the largest number of signatures that a `verify_all*` call accepts.
    ///
    /// The default is 64, and zero rejects every signature.
    /// The call checks this limit before it sends the first request.
    /// The single-signature functions and the `verify_first*` functions do not look at other signatures,
    /// so this limit does not apply to them.
    #[must_use]
    pub const fn max_signatures(&self) -> usize {
        self.max_signatures
    }

    /// Sets the largest number of signatures that a `verify_all*` call accepts.
    ///
    /// This method does not change the two budgets.
    #[must_use]
    pub const fn with_max_signatures(mut self, limit: usize) -> Self {
        self.max_signatures = limit;
        self
    }

    /// Returns `true` if this operation allows XSLT reference transforms.
    ///
    /// The default is `false`.
    /// XSLT transforms also need the `dsig-xslt` feature.
    #[must_use]
    pub const fn xslt_transforms(&self) -> bool {
        self.xslt_transforms
    }

    /// Allows or refuses XSLT reference transforms for this operation.
    ///
    /// An XSLT transform runs a stylesheet that the signer selects.
    /// Allow it only for signers that you trust.
    /// Without this permission, a signature with an XSLT transform gives an error, with or without the
    /// `dsig-xslt` feature.
    /// With this permission but without the feature, the error says that the feature is necessary.
    #[must_use]
    pub const fn with_xslt_transforms(mut self, enabled: bool) -> Self {
        self.xslt_transforms = enabled;
        self
    }

    /// Returns the total work limit for one `verify_all*` call.
    ///
    /// The limit counts the canonical `SignedInfo` bytes and the reference work of all signatures.
    /// The default is 268,435,456 steps.
    /// It is separate from the limit for each signature.
    #[must_use]
    pub const fn operation_budget(&self) -> TransformBudget {
        self.operation_budget
    }

    /// Sets the total work limit for one `verify_all*` call.
    ///
    /// Each signature keeps its own limit as well.
    #[must_use]
    pub const fn with_operation_budget(mut self, budget: TransformBudget) -> Self {
        self.operation_budget = budget;
        self
    }

    /// Returns the largest number of bytes in one incremental digest update.
    ///
    /// The default is 65,536.
    #[must_use]
    pub const fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }

    /// Sets the largest number of bytes in one incremental digest update.
    ///
    /// Only the incremental verification functions use this value.
    #[must_use]
    pub const fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        self
    }

    /// Creates the default options.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the work limit that the references of one signature or one manifest share.
    #[must_use]
    pub const fn transform_budget(&self) -> TransformBudget {
        self.transform_budget
    }

    /// Sets the work limit for each signature or manifest.
    ///
    /// A `verify_all*` call also applies the [`operation_budget`](Self::operation_budget).
    #[must_use]
    pub const fn with_transform_budget(mut self, budget: TransformBudget) -> Self {
        self.transform_budget = budget;
        self
    }
}
