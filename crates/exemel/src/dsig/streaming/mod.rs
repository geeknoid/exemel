//! Checked detached XML signatures over caller-fed normalized XML events.
//!
//! Metadata and payload are separate inputs. Compile a standalone `ds:Signature`
//! navigator, authenticate its `SignedInfo`, then feed the complete payload document.
//! Signing requires explicit detached placement. Empty and bare `#id` references
//! support zero or one canonicalization transform; comments are excluded by these
//! URI forms. `XPath`, XSLT, enveloped transforms, `XPointer`, external URIs, `KeyInfo`,
//! method parameters other than `HMACOutputLength`, and embedded signature discovery are rejected
//! before input.
//!
//! Events must be lexically valid, normalized XML with expanded entities and use
//! the correct paired interner for each event. Names are copied into a bounded
//! session-local table; source interners may differ. Start/end ordering, namespace
//! context, matching names, duplicate IDs, and missing targets are checked.
//! Subtrees inherit namespaces and applicable `xml:*` attributes, including the
//! shared Canonical XML 1.1 base-URI correction.
//!
//! Answer every request before pushing again. Dropping a pending request cancels the session.
//! Caller-reported crypto failures end the session and recur on later calls.
//! Digest context IDs are local to one session. Callers own and must clean up abandoned digest contexts.
//! No coverage is released until the complete document and every digest validate.
//! Coverage uses one-based, inclusive event positions, not navigator node IDs.
//! A span identifies the reference selection, not every lexical event within it:
//! comments, declarations, DTDs, and outer document whitespace are not signed.
//! Canonicalization authenticates normalized content, not its original spelling.
//!
//! Limits: 64 references, 1 MiB signature metadata, 256 open elements, 4096
//! attributes/namespaces per element, 4 MiB open-element metadata and ID bytes,
//! 65,536 distinct IDs, 65,536 names/4 MiB interned-name bytes, and 64 GiB aggregate
//! canonicalization work. Text values
//! are borrowed, not accumulated; each digest update contains at most 65,536 bytes by default.
//! Each reference holds up to 4 KiB of smaller canonical output and sends it as one update.
//! The validator charges up to six bytes per byte in text, attributes, and namespace URIs.
//! Each reference also charges its actual emitted bytes.
//! Retention depends on these bounded metadata sets and the pending updates, not payload text length.
//! With `std`, byte adapters decode caller-fed XML into this same event path.
//! They prohibit DTDs and perform no I/O. Reader calls made by the caller may block.

#[cfg(feature = "std")]
mod byte_input;
#[cfg(feature = "std")]
mod byte_signer;
#[cfg(feature = "std")]
mod byte_verifier;
mod context;
mod context_scratch;
mod event_name_cache;
mod event_names;
mod event_signer;
mod event_verifier;
mod loading;
mod operation;
mod profile;
mod session;
mod signature_for_streaming;
mod stream_reference;
mod stream_verification;

#[cfg(feature = "std")]
pub use byte_signer::{ByteSigner, sign_bytes, sign_bytes_with_options};
#[cfg(feature = "std")]
pub use byte_verifier::ByteVerifier;
pub use event_signer::{EventSigner, sign_events};
pub use event_verifier::EventVerifier;
pub use loading::sign_reader;
pub use signature_for_streaming::SignatureForStreaming;
pub use stream_reference::StreamReference;
pub use stream_verification::StreamVerification;
