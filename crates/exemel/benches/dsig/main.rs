//! Metabench benchmarks for XML Digital Signatures (sign + verify), using a deterministic,
//! non-cryptographic FNV-1a provider so the XML-side work (canonicalization, digesting, structure)
//! is measured independently of real cryptography.

#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    reason = "test, example, and benchmark code"
)]

use crate::dsig_crypto::VerifyManifestWithCrypto as _;

use base64::Engine as _;

use base64::engine::general_purpose::STANDARD;

use std::hint::black_box;

use exemel::dom::{Document, NodeHandle};

#[path = "../../tests/dsig/support/crypto.rs"]
mod dsig_crypto;

use crate::dsig_crypto::{DSIG_NS, TRANSFORM_XPATH, sign, verify_first};

use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod, SigningOptions,
    Verification,
};

const C14N_1_0: &str = CanonicalizationMethod::C14n10.as_str();

const DSIG_GROUP: &str = "dsig_group";

#[path = "../../tests/c14n/support/collected.rs"]
mod c14n_collected;

use c14n_collected::CollectCanonicalization as _;

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::{consuming_benchmark, prepared_benchmark};

#[path = "support/stream_caller.rs"]
#[expect(
    dead_code,
    reason = "SignedInfo tracing is used only by the shared SAML fixture"
)]
mod stream_caller;
#[path = "support/stream_inputs.rs"]
mod stream_inputs;

// Keep generated native adapters in the module that calls metabench::main!.
#[path = "support/fnv.rs"]
mod fnv;
use core::str;
use criterion::Criterion;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::ElementHandle;
use exemel::dom::NodeRef;
use exemel::dsig;
use exemel::stream::adapters::StringEventReader;
use fnv::{Fnv, fnv1a};
include!("signing.rs");
include!("base64.rs");
include!("verification.rs");
include!("xpath.rs");
include!("references.rs");
include!("manifests.rs");
include!("canonicalization.rs");
include!("digests.rs");
include!("depth.rs");
include!("streaming.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        BENCH_SIGN,
        BENCH_SIGN_DETACHED,
        BENCH_VERIFY,
        BENCH_VERIFY_BASE64_FORMAT,
        BENCH_VERIFY_XPATH,
        BENCH_VERIFY_REPEATED_XPATH,
        BENCH_VERIFY_UNRELATED_CONTENT_SCALE,
        BENCH_SIGN_REFERENCE_COUNT_SCALE,
        BENCH_VERIFY_REFERENCE_COUNT_SCALE,
        BENCH_VERIFY_MANIFEST_REFERENCE_COUNT_SCALE,
        BENCH_VERIFY_MANIFEST_BASE64_FORMAT,
        BENCH_VERIFY_CANONICALIZATION,
        BENCH_VERIFY_DIGEST_SCALE,
        BENCH_VERIFY_DEEP_NAMESPACED,
        BENCH_SIGN_DEEP_PARENT,
        STREAM_SIGN_EVENTS,
        STREAM_VERIFY_EVENTS,
    ]
);
