//! The customer-facing scenario catalogue.
//!
//! A *scenario* is a unit of work described once and then executed by every crate that can perform
//! it, so a comparison row is genuinely like-for-like. The definition of the work lives here rather
//! than in each benchmark file, because that is the only way the timing table, the memory table,
//! and the competitive table can be guaranteed to describe the same thing.
//!
//! Where a competitor cannot perform a scenario at all, that is recorded as a
//! [`Support::Unsupported`] capability difference rather than by dropping the row: "we are the only
//! crate that can do this" is a result, not a missing measurement.

/// A crate participating in the comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Contender {
    /// This workspace.
    Exemel,
    /// `quick-xml`, the fastest widely-used streaming reader.
    QuickXml,
    /// `roxmltree`, a read-only tree over a borrowed buffer.
    Roxmltree,
    /// `xmltree`, an owned mutable tree.
    Xmltree,
    /// `xml-rs`, the long-established pure-Rust pull parser.
    XmlRs,
}

impl Contender {
    /// Every contender, in report order.
    pub(crate) const ALL: [Self; 5] = [
        Self::Exemel,
        Self::QuickXml,
        Self::Roxmltree,
        Self::Xmltree,
        Self::XmlRs,
    ];

    /// The crate name as published, used as a report column heading.
    #[must_use]
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Exemel => "exemel",
            Self::QuickXml => "quick-xml",
            Self::Roxmltree => "roxmltree",
            Self::Xmltree => "xmltree",
            Self::XmlRs => "xml-rs",
        }
    }
}

/// Whether a contender is measured for a scenario, and if not, why not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Support {
    /// The crate performs equivalent work and is measured.
    Supported,
    /// A capability or scope restriction, printed instead of a measurement.
    Unsupported(&'static str),
}

/// One measurable scenario.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scenario {
    /// Stable identifier, used as the Criterion group name and the report anchor.
    pub(crate) id: &'static str,
    /// One-line description of the work, printed above the comparison table.
    pub(crate) summary: &'static str,
    /// Exactly what each contender is made to do, so a reader can audit the claim of equivalence.
    pub(crate) equivalence: &'static str,
}

/// One allocation/peak-memory acceptance scenario maintained by the central memory harness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AllocationScenario {
    /// Stable scenario identifier emitted by `benches/core/memory.rs`.
    pub(crate) scenario: &'static str,
    /// Stable representative input shape.
    pub(crate) shape: &'static str,
}

/// Allocation scenarios that the central memory harness must measure.
///
/// The memory harness checks that every row is both present in `CEILINGS` and reached, so
/// deleting a measurement and its ceiling together cannot silently remove an acceptance gate.
pub(crate) const CENTRAL_ALLOCATION_SCENARIOS: &[AllocationScenario] = &[
    AllocationScenario {
        scenario: "append_namespaced",
        shape: "sink-wide512",
    },
    AllocationScenario {
        scenario: "append_namespaced",
        shape: "sink-depth64",
    },
    AllocationScenario {
        scenario: "append_namespaced",
        shape: "from-nav-wide512",
    },
    AllocationScenario {
        scenario: "append_namespaced",
        shape: "from-nav-depth64",
    },
    AllocationScenario {
        scenario: "append_namespaced",
        shape: "append-parsed-wide512",
    },
    AllocationScenario {
        scenario: "append_namespaced",
        shape: "append-parsed-depth64",
    },
    AllocationScenario {
        scenario: "xpath_strings",
        shape: "starts-with",
    },
    AllocationScenario {
        scenario: "xpath_strings",
        shape: "contains",
    },
    AllocationScenario {
        scenario: "xpath_strings",
        shape: "ends-with",
    },
    AllocationScenario {
        scenario: "xpath_strings",
        shape: "substring-before",
    },
    AllocationScenario {
        scenario: "xpath_strings",
        shape: "substring-after",
    },
    AllocationScenario {
        scenario: "xpath_strings",
        shape: "substring-2",
    },
    AllocationScenario {
        scenario: "xpath_strings",
        shape: "substring-3",
    },
    AllocationScenario {
        scenario: "xslt_generate_id",
        shape: "records20000",
    },
    AllocationScenario {
        scenario: "xslt_document",
        shape: "external200",
    },
    AllocationScenario {
        scenario: "xslt_document",
        shape: "self-dynamic",
    },
    AllocationScenario {
        scenario: "xslt_whitespace",
        shape: "depth64",
    },
    AllocationScenario {
        scenario: "schematron_workspace",
        shape: "fragments100",
    },
    AllocationScenario {
        scenario: "schematron_workspace",
        shape: "namespaces100",
    },
    AllocationScenario {
        scenario: "schematron_workspace",
        shape: "document-resolver",
    },
    AllocationScenario {
        scenario: "dsig_workspace",
        shape: "unrelated10000",
    },
    AllocationScenario {
        scenario: "dsig_workspace",
        shape: "manifest500",
    },
    AllocationScenario {
        scenario: "xsd_enumeration",
        shape: "atomic1000",
    },
    AllocationScenario {
        scenario: "xsd_enumeration",
        shape: "list1000",
    },
    AllocationScenario {
        scenario: "xsd_enumeration",
        shape: "union1000",
    },
    AllocationScenario {
        scenario: "xsd_open_content",
        shape: "flat1000",
    },
    AllocationScenario {
        scenario: "xsd_open_content",
        shape: "nested1000",
    },
    AllocationScenario {
        scenario: "xsd_union_memo",
        shape: "depth22",
    },
    AllocationScenario {
        scenario: "xsd_simple_assertions",
        shape: "several3000",
    },
    AllocationScenario {
        scenario: "reader_defaults",
        shape: "low1",
    },
    AllocationScenario {
        scenario: "reader_defaults",
        shape: "high64",
    },
    AllocationScenario {
        scenario: "reader_entities",
        shape: "refs256",
    },
    AllocationScenario {
        scenario: "reader_entities",
        shape: "depth64",
    },
];

/// Every published scenario, in report order.
pub(crate) const SCENARIOS: &[Scenario] = &[
    Scenario {
        id: "stream_count",
        summary: "Stream a document and count elements without materializing a tree",
        equivalence: "Each crate pulls events to end of input and counts start-element events. \
                      No attribute values are decoded and no tree is built, so every crate does \
                      the minimum its API allows.",
    },
    Scenario {
        id: "stream_attributes",
        summary: "Stream a document, decoding and reading every attribute value",
        equivalence: "Each crate uses its raw borrowed event reader, pulls events to end of input \
                      and, for every start element, lazily parses every lexical attribute, \
                      excludes namespace declarations, decodes predefined and numeric references, \
                      and accumulates the decoded lengths. The corpus is valid XML without DTD \
                      default attributes or custom entity references.",
    },
    Scenario {
        id: "stream_namespaces",
        summary: "Stream a document with namespace resolution",
        equivalence: "Each crate pulls events to end of input and, for every start element, \
                      resolves the element's namespace URI, accumulating its length. Crates \
                      without namespace support are recorded as unsupported rather than credited \
                      for skipping the work.",
    },
    Scenario {
        id: "build_tree",
        summary: "Parse a document into an in-memory tree",
        equivalence: "Mutable Exemel, read-only Exemel, and roxmltree each build a document tree \
                      over the same input, then walk every child-axis node in document order and \
                      count attached attributes. Exact differential tests compare every node \
                      kind, expanded name, ordered attribute and text value. Tree representations \
                      differ, which is exactly what the memory column is for.",
    },
    Scenario {
        id: "navigate_tree",
        summary: "Traverse a pre-built tree and count attached attributes",
        equivalence: "The tree is built outside the measured region. Each crate then walks every \
                      child-axis node in document order and counts its attached attributes, so the \
                      figure isolates structural navigation from construction and name lookup.",
    },
    Scenario {
        id: "serialize_tree",
        summary: "Serialize a pre-built tree back to XML text",
        equivalence: "The tree is built outside the measured region and written back to a string. \
                      Crates without a serializer are recorded as unsupported.",
    },
    Scenario {
        id: "stream_write",
        summary: "Export an in-memory Contact dataset to XML",
        equivalence: "Each writer exports the same 500 contacts with names, integer ages and phone \
                      numbers to a fresh Vec<u8>. Dataset construction and exact parsed-output \
                      validation are outside measurement. Writer setup, fixed-name preparation \
                      once per export, age formatting, escaping and complete output allocation \
                      are measured. The exemel-derived flavor uses ToXmlElement and Sequence to \
                      write directly to a String, then converts it to bytes without copying. \
                      Names include Unicode and characters that require escaping.",
    },
    Scenario {
        id: "xpath_query",
        summary: "Evaluate an XPath expression over a pre-built tree",
        equivalence: "The tree and, where supported, the compiled expression are built outside the \
                      measured region. Only evaluation is timed.",
    },
    Scenario {
        id: "validate_schema",
        summary: "Validate a document against an XML Schema",
        equivalence: "No other pure-Rust crate in this comparison implements XSD validation, so \
                      this scenario reports a capability difference with a single measured column.",
    },
    Scenario {
        id: "validate_schematron",
        summary: "Validate a read-only document against a Schematron schema",
        equivalence: "No other pure-Rust crate in this comparison implements Schematron, so this \
                      scenario reports a capability difference with a single measured column. \
                      The source is a ReadOnlyDocument, the store that Schematron validation \
                      takes by default, and it has no element-name index.",
    },
    Scenario {
        id: "validate_dtd",
        summary: "Parse and validate a document with an internal DTD subset",
        equivalence: "Parse the complete document and validate its internal subset in one pass. \
                      The same generated corpus is measured with 500 and 5,000 records and with \
                      256 unrelated declarations; a successful validation is required on every \
                      shape. Other customer-suite contenders do not implement DTD validation.",
    },
    Scenario {
        id: "canonicalize",
        summary: "Canonicalize a document to its C14N octet form",
        equivalence: "No other pure-Rust crate in this comparison implements canonicalization, so \
                      this scenario reports a capability difference with a single measured column. \
                      Both C14N 1.0 and exclusive C14N are measured, because only the exclusive \
                      form computes the visibly-utilized namespace set per element and the two \
                      therefore have different scaling.",
    },
    Scenario {
        id: "sign_verify",
        summary: "Sign a document with XML-DSig and verify the result",
        equivalence: "No other pure-Rust crate in this comparison implements XML-DSig, so this \
                      scenario reports a capability difference with a single measured column. The \
                      digest and signature are a deterministic non-cryptographic FNV-1a stand-in, \
                      so the figure is the XML-side cost — dereferencing, transforming, \
                      canonicalizing, encoding — and not the cost of somebody's crypto library.",
    },
    Scenario {
        id: "transform_xslt",
        summary: "Apply an XSLT stylesheet to a document",
        equivalence: "No other pure-Rust crate in this comparison implements XSLT, so this \
                      scenario reports a capability difference with a single measured column.",
    },
];

/// Which contenders can perform `scenario`, and the capability each missing one lacks.
#[must_use]
pub(crate) fn support(scenario: &str, who: Contender) -> Support {
    use Contender::{QuickXml, Roxmltree, XmlRs, Xmltree};

    match (scenario, who) {
        ("build_tree" | "navigate_tree", Xmltree) => Support::Supported,
        (_, Xmltree) => Support::Unsupported("outside the xmltree DOM comparison"),
        // roxmltree has no streaming API at all; it always builds a tree.
        ("stream_count" | "stream_attributes" | "stream_namespaces", Roxmltree) => {
            Support::Unsupported("no streaming API")
        }
        // Neither quick-xml nor xml-rs has a tree model of its own; both are reader/writer pairs.
        ("build_tree" | "navigate_tree" | "serialize_tree" | "xpath_query", QuickXml | XmlRs) => {
            Support::Unsupported("no document tree")
        }
        ("serialize_tree", Roxmltree) => Support::Unsupported("read-only, no serializer"),
        ("stream_write", Roxmltree) => Support::Unsupported("read-only, no writer"),
        ("xpath_query", Roxmltree) => Support::Unsupported("no XPath engine"),
        (
            "validate_schema"
            | "validate_schematron"
            | "validate_dtd"
            | "transform_xslt"
            | "canonicalize"
            | "sign_verify",
            QuickXml | Roxmltree | XmlRs,
        ) => Support::Unsupported("not implemented"),
        _ => Support::Supported,
    }
}

/// The contenders that actually get a measured column for `scenario`.
#[must_use]
pub(crate) fn measured(scenario: &str) -> Vec<Contender> {
    Contender::ALL
        .into_iter()
        .filter(|&c| support(scenario, c) == Support::Supported)
        .collect()
}

/// The `id` of every scenario, for a caller that wants to iterate without matching on the struct.
#[must_use]
pub(crate) fn ids() -> Vec<String> {
    SCENARIOS.iter().map(|s| String::from(s.id)).collect()
}
