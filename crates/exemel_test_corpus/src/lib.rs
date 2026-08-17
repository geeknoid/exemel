//! Lazily unpacks Exemel's vendored conformance test corpora.
//!
//! The large third-party conformance suites are vendored **compressed** (a `<suite>.tar.zst`
//! archive under `crates/exemel_test_corpus/corpus/<suite>/`, stored via Git LFS) rather than as
//! hundreds of thousands of raw files. A test harness calls [`ensure`] with the [`Suite`] it needs;
//! on first use the archive is decompressed into a git-ignored, versioned working directory
//! (`crates/exemel_test_corpus/corpus/<suite>/unpacked-sha256-<digest>/`) and the path to the extracted tree is returned.
//! An inter-process lock serializes extraction. SHA-256 content keys let unchanged archives reuse
//! the same tree after an mtime change. Each caller pins its generation until process exit.
//! Later callers reclaim unused content generations. Older extraction formats stay untouched.
//!
//! This keeps the suites reproducible and offline (no network, no per-run download) while adding
//! only a few megabytes to the repository. Decompression is done at **test runtime**, not in a
//! `build.rs`, so building the library never pays for it and offline/sandboxed builds are
//! unaffected.
//!
//! # Harness usage
//!
//! ```no_run
//! use exemel_test_corpus::{Suite, ensure};
//!
//! if let Some(root) = ensure(Suite::Xmlconf) {
//!     // Run the conformance cases under `root`.
//!     assert!(root.is_dir());
//! } else {
//!     eprintln!("XML conformance corpus unavailable; skipping");
//! }
//! ```
//!
//! # OASIS
//!
//! The OASIS XSLT/XPath Conformance Test Suite is **not** vendored — its contribution licenses grant
//! redistribution rights to OASIS only, without a public redistribution grant (see
//! `crates/exemel_test_corpus/corpus/oasis/README.md`). [`ensure`] returns the
//! fetched tree if present (via `crates/exemel_test_corpus/corpus/oasis/fetch.sh`) and otherwise `None`, so the OASIS
//! harness skips gracefully.
#![forbid(unsafe_code)]

mod extract;
mod fixtures;
mod generation_leases;
mod suite;

pub mod generate;

#[doc(inline)]
pub use extract::ensure;
#[doc(inline)]
pub use fixtures::{C14nCase, c14n_cases, general_documents};
#[doc(inline)]
pub use suite::Suite;
