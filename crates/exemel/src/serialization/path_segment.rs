use alloc::string::String;
use core::fmt;

/// One step in the path of an [`Error`](super::Error), which shows where in a Rust value the error occurred.
///
/// [`Error::path`](super::Error::path) returns the steps from the outermost value to the value that failed.
///
/// # Examples
///
/// The second row has a bad first entry:
///
/// ```
/// use exemel::serialization::{FromXmlEvents, PathSegment};
///
/// let xml = "<rows><item><item>1</item></item><item><item>x</item></item></rows>";
/// let error = Vec::<Vec<u32>>::from_xml_str(xml).err().ok_or("expected an error")?;
/// let path: Vec<_> = error.path().cloned().collect();
/// assert_eq!(path, [PathSegment::Index(1), PathSegment::Index(0)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum PathSegment {
    /// A Rust field, by its Rust name.
    Field(String),
    /// An enum variant, by its Rust name.
    Variant(String),
    /// The position of an entry in a collection or a tuple, starting at 0.
    Index(usize),
}

impl fmt::Display for PathSegment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) => write!(f, ".{name}"),
            Self::Variant(name) => write!(f, "::{name}"),
            Self::Index(index) => write!(f, "[{index}]"),
        }
    }
}
