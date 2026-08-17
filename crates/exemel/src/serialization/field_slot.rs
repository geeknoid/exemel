use alloc::string::String;

use super::Error;

/// A holder for one field value in a manual mapping, which detects duplicate and missing values.
///
/// Create one slot for each field, insert the value when you read it, and call [`Self::finish`] at the end.
/// A second insert returns [`Error::DuplicateField`]. A missing required value returns [`Error::MissingField`].
/// A null value that is present still fills its slot.
/// A default applies only when you inserted no value, not when a decoder returned an error.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{Error, FieldSlot};
///
/// let mut port = FieldSlot::new("port");
/// assert!(!port.is_present());
/// port.insert(8080_u16)?;
/// let duplicate = port.insert(9090).err().ok_or("expected an error")?;
/// assert!(matches!(duplicate.cause(), Error::DuplicateField(_)));
/// assert_eq!(port.finish()?, 8080);
///
/// assert_eq!(FieldSlot::<u16>::new("timeout").finish_or_else(|| 30), 30);
/// let missing = FieldSlot::<u16>::new("host").finish().err().ok_or("expected an error")?;
/// assert!(matches!(missing.cause(), Error::MissingField(name) if name == "host"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct FieldSlot<T> {
    name: &'static str,
    value: Option<T>,
}

impl<T> FieldSlot<T> {
    /// Creates an empty slot for the field called `name`.
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self { name, value: None }
    }
    /// Returns `true` if you inserted a value, including an explicit null value.
    #[must_use]
    pub const fn is_present(&self) -> bool {
        self.value.is_some()
    }
    /// Stores a value, but does not replace an earlier value.
    ///
    /// # Errors
    ///
    /// Returns [`Error::DuplicateField`] with the field in the path if the slot already has a value.
    pub fn insert(&mut self, value: T) -> Result<(), Error> {
        if self.value.is_some() {
            return Err(Error::DuplicateField(String::from(self.name)).at_field(self.name));
        }
        self.value = Some(value);
        Ok(())
    }
    /// Returns the value of a required field.
    ///
    /// # Errors
    ///
    /// Returns [`Error::MissingField`] with the field in the path if the slot has no value.
    pub fn finish(self) -> Result<T, Error> {
        self.value
            .ok_or_else(|| Error::MissingField(String::from(self.name)).at_field(self.name))
    }
    /// Returns the value, or the result of `default` if the slot has no value.
    #[must_use]
    pub fn finish_or_else(self, default: impl FnOnce() -> T) -> T {
        self.value.unwrap_or_else(default)
    }
}
