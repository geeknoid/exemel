//! Metabench benchmarks for DOM parse + traversal, mutation, read-only projection, XInclude and
//! namespace resolution.

#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    clippy::doc_markdown,
    reason = "test, example, and benchmark code"
)]

use std::hint::black_box;

use core::cmp::Ordering;

use exemel::dom::Navigator;

#[cfg(feature = "xinclude")]
use exemel::dom::XIncludeOptions;

use exemel::dom::{Document, NodeHandle, NodeRef, ReadOnlyDocument};

#[path = "support/copy_fixtures.rs"]
mod copy_fixtures;

#[path = "support/shape_inputs.rs"]
mod shape_inputs;

#[path = "../serialization/support/events.rs"]
mod event_fixture;

#[path = "../serialization/support/event_sequence.rs"]
mod event_sequence;

use event_fixture::{element, qualified, reborrow};

use event_sequence::EventSequence;

use exemel::model::XmlName;

use exemel::{stream::ReaderOptions, stream::adapters::StringEventReader};

const DOM_GROUP: &str = "dom_group";

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::{consuming_benchmark, prepared_benchmark};

#[expect(dead_code, reason = "shared pinned corpus has unrelated generators")]
#[path = "../support/corpus.rs"]
mod corpus;
use corpus::{Shape, default_document};

#[path = "../support/xinclude_load.rs"]
mod xinclude_load;
use criterion::Criterion;
use exemel::bench_core;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
use exemel::dom::EventParser;
use exemel::dom::ParserItem;
use exemel::stream::WriterOptions;
use exemel::xpath::XPath;
use std::iter;
use xinclude_load::IncludeLoad;

// Keep generated native adapters in the module that calls metabench::main!.
include!("navigation.rs");
include!("shapes.rs");
include!("loading.rs");
include!("attributes.rs");
include!("namespaces.rs");
include!("identifiers.rs");
include!("mutation.rs");
include!("serialization.rs");
include!("inclusion.rs");
include!("comparison.rs");
include!("edited_traversal.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        PARSE_AND_WALK,
        READONLY_BYTES_SHAPES,
        READONLY_STRING_SHAPES,
        MUTABLE_GENERIC_SHAPES,
        READONLY_GENERIC_SHAPES,
        FOLLOWING_FIRST_SHAPES,
        FOLLOWING_COUNT_SHAPES,
        PRECEDING_COUNT_SHAPES,
        ATTRIBUTE_LOOKUPS,
        SERIALIZE,
        BUILDER_NAMESPACE_SCOPE_WIDTH,
        APPEND_SINK_NAMESPACE_SCOPE_WIDTH,
        SERIALIZE_NAMESPACE_SCOPE_WIDTH,
        MUTATE_TREE,
        UNLINK_CHILDREN,
        READ_ONLY_BUILD_AND_WALK,
        MUTABLE_WALK,
        READ_ONLY_PARSE_AND_WALK,
        READ_ONLY_CONVERT_AND_WALK,
        XINCLUDE_EXPAND,
        XINCLUDE_LOAD_BYTES,
        XINCLUDE_LOAD_BYTES_READ_ONLY,
        XINCLUDE_LOAD_READER,
        XINCLUDE_LOAD_READER_READ_ONLY,
        NAMESPACES_IN_SCOPE,
        APPEND_SINK_NAMESPACES_WIDTH,
        APPEND_SINK_NAMESPACES_DEPTH,
        FROM_NAV_NAMESPACES_WIDTH,
        FROM_NAV_NAMESPACES_DEPTH,
        APPEND_PARSED_NAMESPACES_WIDTH,
        APPEND_PARSED_NAMESPACES_DEPTH,
        WALK_SHAPES,
        EDITED_DESCENDANTS,
        EDITED_ATTRIBUTE_COUNT_WALK,
        EDITED_XPATH_NAME,
        ANCESTORS_WALK,
        SIBLING_AXES,
        CLONE_DEEP,
        DEEP_EQUALS,
        COMPARE_DOCUMENT_ORDER,
        APPEND_DOCUMENT,
        DOCUMENT_ORDER_PAIR,
        DOCUMENT_ORDER_SORT,
        DOCUMENT_ORDER_PAIR_NO_STD,
        DOCUMENT_ORDER_SORT_NO_STD,
        DOCUMENT_ORDER_EDIT_LOOP,
        DOCUMENT_ORDER_EDIT_MATERIALIZE_LOOP,
        SCOPED_ID_DECLARATIONS_PARSE,
        SCOPED_ID_DECLARATIONS_SCAN,
        ELEMENT_BY_ID,
        REPEATED_GET_ELEMENT_BY_ID,
        MUTATED_ELEMENT_BY_ID_EARLY,
        MUTATED_ELEMENT_BY_ID_LATE,
        MUTATED_ELEMENT_BY_ID_MISS,
        REPEATED_MUTATED_ELEMENT_BY_ID,
        VARIED_MUTATED_ELEMENT_BY_ID,
        INTERLEAVED_MUTATION_AND_ELEMENT_BY_ID,
        MATERIALIZE_NAMESPACE_AXIS,
        MATERIALIZE_NAMESPACE_FOREST,
        NAMESPACE_AXIS_VIEW,
        REPEATED_RO_STORE_GET_ELEMENT_BY_ID,
        RO_STORE_GET_ELEMENT_BY_ID,
        REPLACE_CHILDREN,
        SET_ATTRIBUTE_MUTATION,
        SET_ATTRIBUTE_SCALE,
        SERIALIZE_PRETTY,
        PARSE_SCALE,
        WALK_DEPTH_SCALE,
        ATTRIBUTE_COUNT_SCALE,
        NAMESPACE_DECL_COUNT_SCALE,
    ]
);
