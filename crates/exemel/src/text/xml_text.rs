use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::String;
use core::borrow::Borrow;
use core::fmt::{self, Debug, Display, Formatter};
use core::hash::{Hash, Hasher};
use core::ops::Deref;

/// Text that either borrows the input without a copy or owns its storage.
///
/// A reader borrows text when it can pass the input through unchanged. Decoding, entity
/// expansion, and normalization can produce owned text instead.
///
/// The value dereferences to `str`, so string methods work on it directly. Equality and hashing
/// compare the characters, so `Borrowed` and `Owned` values with the same text are equal.
/// Conversions exist from `&str` (borrowed), `String` (owned), and `Cow<str>`.
///
/// ```
/// use exemel::model::XmlText;
///
/// let borrowed = XmlText::from("hello");
/// let owned = borrowed.clone().into_owned();
///
/// assert!(matches!(owned, XmlText::Owned(_)));
/// assert_eq!(borrowed, owned);
/// assert_eq!(owned.as_str(), "hello");
/// assert_eq!(owned.len(), 5);
/// assert_eq!(owned.into_string(), "hello");
/// ```
#[derive(Clone)]
pub enum XmlText<'a> {
    /// Text borrowed from the input buffer.
    Borrowed(&'a str),
    /// Text that the producer changed, so it owns a copy.
    Owned(Box<str>),
}

impl XmlText<'_> {
    /// Returns the text as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            XmlText::Borrowed(s) => s,
            XmlText::Owned(s) => s,
        }
    }

    /// Returns whether the text is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.as_str().is_empty()
    }

    /// Converts the text into a `String`.
    ///
    /// Borrowed text is copied. Owned text reuses its storage.
    #[must_use]
    pub fn into_string(self) -> String {
        match self {
            XmlText::Borrowed(s) => String::from(s),
            XmlText::Owned(s) => String::from(s),
        }
    }

    /// Converts the text into an owned value that does not borrow the input.
    ///
    /// Use this to keep text after the input or the reader is gone. Borrowed text is copied.
    #[must_use]
    pub fn into_owned(self) -> XmlText<'static> {
        XmlText::Owned(self.into_string().into_boxed_str())
    }
}

impl Deref for XmlText<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for XmlText<'_> {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for XmlText<'_> {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for XmlText<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for XmlText<'_> {}

impl PartialEq<str> for XmlText<'_> {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl Hash for XmlText<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl<'a> From<&'a str> for XmlText<'a> {
    fn from(s: &'a str) -> Self {
        XmlText::Borrowed(s)
    }
}

impl From<String> for XmlText<'_> {
    fn from(s: String) -> Self {
        XmlText::Owned(s.into_boxed_str())
    }
}

impl From<XmlText<'_>> for String {
    fn from(text: XmlText<'_>) -> Self {
        text.into_string()
    }
}

impl<'a> From<Cow<'a, str>> for XmlText<'a> {
    fn from(c: Cow<'a, str>) -> Self {
        match c {
            Cow::Borrowed(s) => XmlText::Borrowed(s),
            Cow::Owned(s) => XmlText::Owned(s.into_boxed_str()),
        }
    }
}

impl Debug for XmlText<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Debug::fmt(self.as_str(), f)
    }
}

impl Display for XmlText<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
