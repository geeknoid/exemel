use crate::xpath::SharedNamespaces;
use alloc::string::String;
use compact_str::CompactString;
use core::fmt;
use core::ops::Deref;

/// A namespace-bound schema literal, used for enumeration and fixed/default constraints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xsd::validate) struct EnumerationValue {
    pub(in crate::xsd::validate) lexical: CompactString,
    pub(in crate::xsd::validate) namespaces: SharedNamespaces,
}

impl fmt::Display for EnumerationValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.lexical, f)
    }
}

impl Deref for EnumerationValue {
    type Target = str;

    fn deref(&self) -> &str {
        &self.lexical
    }
}

impl From<CompactString> for EnumerationValue {
    fn from(lexical: CompactString) -> Self {
        Self {
            lexical,
            namespaces: SharedNamespaces::default(),
        }
    }
}

impl From<&str> for EnumerationValue {
    fn from(value: &str) -> Self {
        Self::from(CompactString::from(value))
    }
}

impl From<String> for EnumerationValue {
    fn from(value: String) -> Self {
        Self::from(CompactString::from(value))
    }
}
