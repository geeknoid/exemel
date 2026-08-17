//! Shared benchmark fixtures, scenarios, and allocation tracking.

#![expect(
    dead_code,
    reason = "each benchmark target uses a different subset of the shared support"
)]

#[path = "corpus.rs"]
pub(crate) mod corpus;
#[path = "scenario.rs"]
pub(crate) mod scenario;
#[path = "xmltree.rs"]
pub(crate) mod xmltree;
