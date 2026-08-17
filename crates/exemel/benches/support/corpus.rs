//! The pinned corpus shared by every customer-facing measurement.
//!
//! The timing benchmarks, the memory benchmarks, and the differential comparisons against other
//! crates all draw their inputs from here, so the columns of the generated report always describe
//! the same bytes. Changing a generator changes every published number, which is the point: a
//! corpus that drifts between sections makes the sections incomparable.

use std::fmt::Write;

/// A named document shape, chosen to span the structural axes that dominate XML parsing cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Shape {
    /// Flat, attribute- and text-heavy records: the data-file shape most services actually parse.
    Wide,
    /// Deep element nesting, exercising the depth stack rather than the element scanner.
    Deep,
    /// One element with a very large text body, mixed with entity references.
    Text,
    /// Many namespace declarations and prefixed names, exercising prefix resolution and scoping.
    Namespaces,
    /// The `Namespaces` records with eight declared URIs that repeat, so the namespace path is
    /// measured without interning a new URI for every record.
    NamespacesRepeated,
}

impl Shape {
    /// Every shape, in report order.
    pub(crate) const ALL: [Self; 4] = [Self::Wide, Self::Deep, Self::Text, Self::Namespaces];

    /// The shape's stable identifier, used as a benchmark id and a report column.
    #[must_use]
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Wide => "wide",
            Self::Deep => "deep",
            Self::Text => "text",
            Self::Namespaces => "namespaces",
            Self::NamespacesRepeated => "namespaces_repeated",
        }
    }

    /// A one-line description of what the shape stresses, carried into the report so a reader can
    /// tell which row resembles their own workload.
    #[must_use]
    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::Wide => "flat attribute- and text-heavy records (data-file shape)",
            Self::Deep => "deeply nested elements (depth stack)",
            Self::Text => "one large text body with entity references",
            Self::Namespaces => "many namespace declarations and prefixed names",
            Self::NamespacesRepeated => "many namespace declarations that reuse eight URIs",
        }
    }
}

/// The document size, in bytes, that every published scenario uses unless it is explicitly scaled.
///
/// Large enough that per-call overhead is negligible and the working set leaves L2, small enough
/// that a full Criterion run stays in the low minutes.
pub(crate) const DEFAULT_SIZE: usize = 1 << 20;

/// Build a document of roughly `target` bytes in the given shape.
///
/// The generators are deterministic, so a report regenerated on another machine describes byte-
/// identical inputs.
#[must_use]
pub(crate) fn document(shape: Shape, target: usize) -> String {
    let mut s = String::with_capacity(target + 64);
    match shape {
        Shape::Wide => {
            s.push_str("<catalog>");
            let mut i = 0u64;
            while s.len() < target {
                let _ = write!(
                    s,
                    "<item id=\"i{i}\" n=\"{i}\" flag=\"true\"><name>Item number {i}</name>\
                     <price>{}.99</price></item>",
                    i % 1000
                );
                i += 1;
            }
            s.push_str("</catalog>");
        }
        Shape::Deep => {
            // Leave one of the 64 element levels for leaf records.
            let depth = (target / 8).clamp(1, 63);
            for _ in 0..depth {
                s.push_str("<a>");
            }
            let mut i = 0u64;
            while s.len() + depth * 4 < target {
                let _ = write!(s, "<leaf n=\"{i}\">x</leaf>");
                i += 1;
            }
            for _ in 0..depth {
                s.push_str("</a>");
            }
        }
        Shape::Text => {
            s.push_str("<doc>");
            while s.len() < target {
                s.push_str("The quick brown fox &amp; the lazy dog &lt;jumped&gt; over. ");
            }
            s.push_str("</doc>");
        }
        Shape::Namespaces | Shape::NamespacesRepeated => {
            let uris = if shape == Shape::Namespaces {
                u64::MAX
            } else {
                8
            };
            s.push_str("<root xmlns=\"urn:d\" xmlns:a=\"urn:a\" xmlns:b=\"urn:b\">");
            let mut i = 0u64;
            while s.len() < target {
                let _ = write!(
                    s,
                    "<a:node xmlns:c=\"urn:c{}\"><b:leaf c:x=\"{i}\">v{i}</b:leaf></a:node>",
                    i % uris
                );
                i += 1;
            }
            s.push_str("</root>");
        }
    }
    s
}

/// A document of [`DEFAULT_SIZE`] in the given shape.
#[must_use]
pub(crate) fn default_document(shape: Shape) -> String {
    // Each generator appends a complete fixed-shape record before checking the target again. At
    // this published boundary, +/- one byte therefore selects the same final records for every
    // shape; the mutation changes neither corpus bytes nor any public report.
    document(shape, DEFAULT_SIZE)
}

/// A document with `n` `<item>` records for query and validation scenarios.
#[must_use]
pub(crate) fn records(n: usize) -> String {
    let mut s = String::from("<items>");
    for i in 0..n {
        let _ = write!(
            s,
            "<item id=\"{i}\" sku=\"SKU-{i:06}\" qty=\"{}\"><name>Item number {i}</name>\
             <desc>A description of item {i} that nobody reads.</desc></item>",
            i % 97
        );
    }
    s.push_str("</items>");
    s
}

/// The number of records in the published projection scenario.
pub(crate) const RECORD_COUNT: usize = 5_000;
