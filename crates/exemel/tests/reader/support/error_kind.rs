use exemel::Error;
use exemel::ErrorCategory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrorKind {
    UnexpectedEof,
    MalformedTag,
    MismatchedEndTag,
    UndeclaredPrefix,
    DuplicateAttribute,
    InvalidChar,
    InvalidEncoding,
    #[cfg(feature = "std")]
    Io,
    EntityLimitExceeded,
    InvalidEntityReference,
    InvalidXmlDeclaration,
    InvalidName,
    DepthLimitExceeded,
    NotSingleRoot,
    MalformedDoctype,
    DtdProhibited,
    WellFormedness,
    XInclude,
    CapacityExceeded,
    ResourceLimit,
}

impl From<&Error> for ErrorKind {
    fn from(error: &Error) -> Self {
        #[cfg(feature = "std")]
        if error.is_io_error() {
            return Self::Io;
        }
        if error.is_unexpected_eof() {
            Self::UnexpectedEof
        } else if error.is_malformed_tag() {
            Self::MalformedTag
        } else if error.is_mismatched_end_tag() {
            Self::MismatchedEndTag
        } else if error.is_undeclared_prefix() {
            Self::UndeclaredPrefix
        } else if error.is_duplicate_attribute() {
            Self::DuplicateAttribute
        } else if error.is_invalid_char() {
            Self::InvalidChar
        } else if error.is_invalid_encoding() {
            Self::InvalidEncoding
        } else if error.is_entity_limit_exceeded() {
            Self::EntityLimitExceeded
        } else if error.is_invalid_entity_reference() {
            Self::InvalidEntityReference
        } else if error.is_invalid_xml_declaration() {
            Self::InvalidXmlDeclaration
        } else if error.is_invalid_name() {
            Self::InvalidName
        } else if error.is_depth_limit_exceeded() {
            Self::DepthLimitExceeded
        } else if error.is_not_single_root() {
            Self::NotSingleRoot
        } else if error.is_malformed_doctype() {
            Self::MalformedDoctype
        } else if error.is_dtd_prohibited() {
            Self::DtdProhibited
        } else if error.is_well_formedness() {
            Self::WellFormedness
        } else if error.is_xinclude() {
            Self::XInclude
        } else if error.category() == ErrorCategory::ResourceLimit && !error.is_capacity_exceeded()
        {
            Self::ResourceLimit
        } else {
            debug_assert!(error.is_capacity_exceeded());
            Self::CapacityExceeded
        }
    }
}

impl From<Error> for ErrorKind {
    fn from(error: Error) -> Self {
        Self::from(&error)
    }
}
