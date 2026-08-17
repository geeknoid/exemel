//! Large `XPath` budget, headroom, and stack-safety workloads.

#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
mod stress_support;
#[expect(dead_code, reason = "stress tests only need the shared parsing helper")]
mod support;

mod stress;
