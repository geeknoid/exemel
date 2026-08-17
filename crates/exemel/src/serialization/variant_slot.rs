use super::Error;

/// A slot that accepts exactly one enum variant in a manual mapping.
///
/// Insert the variant when you read it, and call [`Self::finish`] at the end.
/// A second insert returns an error and keeps the first variant.
/// [`Self::finish`] returns an error if you inserted no variant.
///
/// # Examples
///
/// ```
/// use exemel::serialization::VariantSlot;
///
/// let mut shape = VariantSlot::new();
/// assert!(!shape.is_present());
/// shape.insert("circle", 2_u32)?;
/// assert!(shape.insert("square", 3).is_err());
/// assert_eq!(shape.finish()?, 2);
/// assert!(VariantSlot::<u32>::new().finish().is_err());
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Debug)]
pub struct VariantSlot<T> {
    value: Option<T>,
}

impl<T> Default for VariantSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> VariantSlot<T> {
    /// Creates an empty slot.
    #[must_use]
    pub const fn new() -> Self {
        Self { value: None }
    }
    /// Returns `true` if you inserted a variant.
    #[must_use]
    pub const fn is_present(&self) -> bool {
        self.value.is_some()
    }
    /// Stores the value of the variant called `variant`.
    ///
    /// # Errors
    ///
    /// Returns a mapping error with the variant in the path if the slot already has a variant.
    /// The slot keeps the first variant.
    pub fn insert(&mut self, variant: impl AsRef<str>, value: T) -> Result<(), Error> {
        if self.value.is_some() {
            return Err(Error::mapping("expected exactly one variant child").at_variant(variant));
        }
        self.value = Some(value);
        Ok(())
    }
    /// Returns the value of the variant.
    ///
    /// # Errors
    ///
    /// Returns a mapping error if the slot has no variant.
    pub fn finish(self) -> Result<T, Error> {
        self.value
            .ok_or_else(|| Error::mapping("missing variant child"))
    }
}
