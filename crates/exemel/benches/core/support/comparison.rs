//! The measured work, implemented once per contender.
//!
//! Shared by `core/comparisons.rs` (timing) and `core/memory.rs` (heap), so a timing row and a memory row
//! for the same scenario are guaranteed to describe the same operations. The equivalence claim
//! each function honors is spelled out in `crate::support::scenario::SCENARIOS`; if a function here
//! stops matching its scenario's `equivalence` text, the comparison is no longer fair and both
//! must be updated together.

#![expect(
    dead_code,
    unused_imports,
    clippy::panic,
    clippy::unwrap_used,
    reason = "benchmark work uses trusted fixtures, and each binary exercises a subset"
)]

#[path = "comparison/config.rs"]
mod config;
#[path = "../../../tests/dsig/support/crypto.rs"]
pub(crate) mod dsig_crypto;
#[path = "../../dsig/support/fnv.rs"]
mod fnv;
#[path = "comparison/reader.rs"]
mod reader;
#[path = "comparison/schematron.rs"]
mod schematron;
pub(crate) use schematron::schematron_collected;
#[path = "comparison/operations.rs"]
mod workloads;
pub(crate) use workloads::c14n_collected;
pub(crate) use workloads::xslt_collected::CollectTransform;
#[path = "comparison/writer.rs"]
mod writer;

pub(super) use config::EnumerationVariety;
pub(super) use fnv::{Fnv, fnv1a};
pub(super) use reader::*;
pub(super) use schematron::*;
pub(super) use workloads::*;
pub(super) use writer::*;
