use alloc::collections::BTreeMap;
#[cfg(any(
    feature = "xsd",
    feature = "xslt",
    feature = "schematron",
    all(test, feature = "readwrite-dom")
))]
use alloc::sync::Arc;
use compact_str::CompactString;
use core::ops::Deref;

#[cfg(any(
    feature = "xsd",
    feature = "xslt",
    feature = "schematron",
    all(test, feature = "readwrite-dom")
))]
pub(crate) type SharedNamespaces = Arc<BTreeMap<CompactString, CompactString>>;

#[derive(Clone, Debug)]
pub(super) enum NamespaceMap {
    Local(BTreeMap<CompactString, CompactString>),
    #[cfg(any(
        feature = "xsd",
        feature = "xslt",
        feature = "schematron",
        all(test, feature = "readwrite-dom")
    ))]
    Shared(SharedNamespaces),
}

impl Default for NamespaceMap {
    fn default() -> Self {
        Self::Local(BTreeMap::new())
    }
}

impl Deref for NamespaceMap {
    type Target = BTreeMap<CompactString, CompactString>;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Local(map) => map,
            #[cfg(any(
                feature = "xsd",
                feature = "xslt",
                feature = "schematron",
                all(test, feature = "readwrite-dom")
            ))]
            Self::Shared(map) => map,
        }
    }
}

impl NamespaceMap {
    pub(super) fn insert(&mut self, prefix: &str, uri: &str) {
        let map = match self {
            Self::Local(map) => map,
            #[cfg(any(
                feature = "xsd",
                feature = "xslt",
                feature = "schematron",
                all(test, feature = "readwrite-dom")
            ))]
            Self::Shared(map) => Arc::make_mut(map),
        };
        map.insert(prefix.into(), uri.into());
    }
}
