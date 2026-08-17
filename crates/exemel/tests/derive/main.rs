//! Integration tests for XML mapping derives.

extern crate alloc;

mod borrowed;
mod conversions;
#[cfg(feature = "readonly-dom")]
mod derive;
mod derive_policy_regressions;
mod enums;
mod expansion_contracts;
mod fixed_values;
mod flatten;
mod input_shapes;
#[path = "../support/io_failure.rs"]
mod io_failure;
mod local_helpers;
mod name_admission;
mod new_shapes;
mod options;
mod policies;
mod remote;
mod routing_regressions;
mod scalar_paths;
mod untagged_resource_regressions;
