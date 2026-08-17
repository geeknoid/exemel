//! Identifies each vendored (or fetched) conformance test suite.

/// A vendored (or, for OASIS, fetched) conformance test suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Suite {
    /// W3C XML Conformance Test Suite (`xmlts`). Drives the reader conformance runner.
    Xmlconf,
    /// W3C XML Schema (XSD) Test Suite — `w3c/xsdtests`. Drives the XSD conformance runner.
    Xsdtests,
    /// libxml2's Canonical XML test cases. Drives the c14n libxml2 conformance runner.
    Libxml2C14n,
    /// merlin-xmldsig-twenty-three XML Signature interop vectors. Drives the XML-DSig runner.
    Merlin,
    /// The `SchXslt` ISO Schematron conformance testsuite. Drives the Schematron runner.
    SchXslt,
    /// OASIS XSLT/XPath Conformance Test Suite — **fetched, not vendored** (IPR; see module docs).
    Oasis,
}

impl Suite {
    /// The suite's directory name under `crates/exemel_test_corpus/corpus/`.
    #[must_use]
    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Xmlconf => "xmlconf",
            Self::Xsdtests => "xsdtests",
            Self::Libxml2C14n => "libxml2",
            Self::Merlin => "merlin",
            Self::SchXslt => "schxslt",
            Self::Oasis => "oasis",
        }
    }

    /// Whether the suite is vendored as a `.tar.zst` archive (all but OASIS).
    #[must_use]
    pub fn is_vendored(self) -> bool {
        self != Self::Oasis
    }
}
