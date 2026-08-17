use core::fmt::Debug;
use core::num::NonZeroUsize;

use crate::writer::{OutputEncoding, WriterOptions};

pub(crate) trait OutputOptions: Debug {
    /// `false` if the options never write an empty-element tag, so the checks for one compile
    /// away.
    const CAN_SELF_CLOSE: bool;
    const CAN_INDENT: bool;

    fn encoding(&self) -> OutputEncoding;
    fn indent(&self) -> Option<&str>;
    fn write_declaration(&self) -> bool;
    fn write_bom_on_empty(&self) -> bool {
        false
    }
    fn omit_duplicate_namespaces(&self) -> bool;
    fn self_closing_empty_elements(&self) -> bool;
    fn output_chunk_size(&self) -> NonZeroUsize;
}

impl OutputOptions for WriterOptions {
    const CAN_SELF_CLOSE: bool = true;
    const CAN_INDENT: bool = true;

    fn encoding(&self) -> OutputEncoding {
        self.encoding()
    }

    fn indent(&self) -> Option<&str> {
        self.indent()
    }

    fn write_declaration(&self) -> bool {
        self.write_declaration()
    }

    fn write_bom_on_empty(&self) -> bool {
        self.write_bom() && !self.fragments()
    }

    fn omit_duplicate_namespaces(&self) -> bool {
        self.omit_duplicate_namespaces()
    }

    fn self_closing_empty_elements(&self) -> bool {
        self.self_closing_empty_elements()
    }

    fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size()
    }
}
