//! A small tag-stack writer that serializes XSLT results, supporting
//! attributes added after the start tag is opened (as `xsl:attribute` requires).

mod elem_state;
mod output_buffer;
mod output_method;
mod output_settings;
mod pending;
mod pending_slot;
mod prolog_op;
mod result_writer;
mod rtf_op;
mod stack_elem;
mod stream_drain;
mod wide_tag;

pub(super) use output_method::OutputMethod;
pub(super) use output_settings::OutputSettings;
pub(super) use result_writer::ResultWriter;
pub(super) use rtf_op::RtfOp;
pub(super) use stream_drain::StreamDrain;
