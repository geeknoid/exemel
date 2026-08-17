use alloc::string::String;
use alloc::vec::Vec;

/// A namespace constraint for a wildcard (`xs:any` / `xs:anyAttribute`).
#[derive(Clone, Debug)]
pub(crate) enum WildcardNs {
    /// `##any` — any namespace (including none).
    Any,
    /// `##other` — any namespace other than the schema's target namespace and not no-namespace.
    Other,
    /// An explicit list; `##targetNamespace` -> `Some(uri)`, `##local` -> `None`.
    List(Vec<Option<String>>),
    /// XSD 1.1 `notNamespace`: any namespace except the listed namespaces.
    NotList(Vec<Option<String>>),
}

/// A content or attribute wildcard.
#[derive(Clone, Debug)]
pub(crate) struct Wildcard {
    pub(crate) namespace: WildcardNs,
    pub(crate) process: ProcessContents,
    pub(in crate::xsd::validate) not_qnames: Vec<NotQName>,
}

/// XSD 1.1 `notQName` exclusions on a wildcard.
#[derive(Clone, Debug)]
pub(in crate::xsd::validate) enum NotQName {
    QName(String),
    Defined,
    DefinedSibling,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ProcessContents {
    Strict,
    Lax,
    Skip,
}
