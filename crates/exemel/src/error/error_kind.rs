use core::fmt;

/// A classification of what went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ErrorKind {
    UnsupportedFeature,
    ResourceLimit,
    Cancelled,
    InvalidState,
    /// Input ended in the middle of a construct.
    UnexpectedEof,
    /// A tag was malformed, for example because of an invalid `<`, `>`, or `/`.
    MalformedTag,
    /// An end tag did not match the open element.
    MismatchedEndTag,
    /// A namespace prefix was used without a declaration.
    UndeclaredPrefix,
    /// The same attribute appeared twice on one element.
    DuplicateAttribute,
    /// A character outside the legal XML character range was seen.
    InvalidChar,
    /// The declared or detected encoding is not supported.
    InvalidEncoding,
    /// Reading or opening the XML source failed.
    Io,
    /// Entity expansion exceeded a configured limit (billion-laughs guard).
    EntityLimitExceeded,
    /// An entity or character reference was malformed or undefined.
    InvalidEntityReference,
    /// The XML declaration was malformed.
    InvalidXmlDeclaration,
    /// A name was not a legal XML name.
    InvalidName,
    /// Nesting depth exceeded the configured maximum.
    DepthLimitExceeded,
    /// More than one root element, or content outside the root.
    NotSingleRoot,
    /// A `<!DOCTYPE>` / internal subset construct was malformed.
    MalformedDoctype,
    /// A document contains `<!DOCTYPE>` but `DtdPolicy::Prohibit` forbids DTD processing.
    DtdProhibited,
    /// A general structural constraint was violated.
    WellFormedness,
    /// An `XInclude` processing error (unresolvable resource, inclusion loop, or invalid include).
    XInclude,
    /// A document exceeds the storage capacity.
    /// Node indices and text offsets use 32-bit integers.
    /// A document cannot hold more than about 4.29 billion nodes or 4 GiB of combined character data.
    CapacityExceeded,
}

impl ErrorKind {
    /// A short human-readable description.
    #[must_use]
    pub(crate) const fn message(self) -> &'static str {
        match self {
            Self::UnsupportedFeature => "unsupported feature",
            Self::ResourceLimit => "resource limit exceeded",
            Self::Cancelled => "operation cancelled",
            Self::InvalidState => "invalid operation state",
            Self::UnexpectedEof => "unexpected end of input",
            Self::MalformedTag => "malformed tag",
            Self::MismatchedEndTag => "mismatched end tag",
            Self::UndeclaredPrefix => "undeclared namespace prefix",
            Self::DuplicateAttribute => "duplicate attribute",
            Self::InvalidChar => "invalid XML character",
            Self::InvalidEncoding => "invalid or unsupported encoding",
            Self::Io => "XML source I/O error",
            Self::EntityLimitExceeded => "entity expansion limit exceeded",
            Self::InvalidEntityReference => "invalid entity reference",
            Self::InvalidXmlDeclaration => "invalid XML declaration",
            Self::InvalidName => "invalid XML name",
            Self::DepthLimitExceeded => "maximum nesting depth exceeded",
            Self::NotSingleRoot => "document does not have a single root element",
            Self::MalformedDoctype => "malformed DOCTYPE",
            Self::DtdProhibited => "DTD processing is prohibited",
            Self::WellFormedness => "well-formedness constraint violated",
            Self::XInclude => "XInclude processing error",
            Self::CapacityExceeded => "document representation capacity exceeded",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}
