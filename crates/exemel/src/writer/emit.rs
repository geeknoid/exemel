//! Shared serialization machinery for synchronous and asynchronous writers.

mod binding_stack;
mod checked_emitter;
mod chunk_buffer;
mod compact_mode;
mod compact_options;
mod configured_mode;
mod configured_state;
mod elem_state;
mod emission_mode;
mod emitter;
mod namespace_binding;
mod output;
mod output_options;
mod staged_escape;

pub(crate) use chunk_buffer::ChunkBuffer;
pub(crate) use compact_mode::CompactMode;
pub(crate) use compact_options::CompactOptions;
pub(crate) use configured_mode::ConfiguredMode;
pub(crate) use emission_mode::EmissionMode;
pub(crate) use emitter::Emitter;
pub(super) use output::Output;
pub(super) use output_options::OutputOptions;
