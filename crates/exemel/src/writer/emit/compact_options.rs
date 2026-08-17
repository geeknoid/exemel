use core::num::NonZeroUsize;

use super::output_options::OutputOptions;
use crate::writer::{OutputEncoding, WriterOptions};

#[derive(Debug)]
pub(crate) struct CompactOptions {
    declaration: bool,
    chunk_size: NonZeroUsize,
}

impl CompactOptions {
    pub(crate) fn for_options(options: &WriterOptions) -> Option<Self> {
        if options.encoding() != OutputEncoding::Utf8
            || options.indent().is_some()
            || options.write_bom()
            || options.omit_duplicate_namespaces()
            || options.self_closing_empty_elements()
        {
            return None;
        }
        Some(Self {
            declaration: options.write_declaration(),
            chunk_size: options.output_chunk_size(),
        })
    }
}

impl OutputOptions for CompactOptions {
    const CAN_INDENT: bool = false;
    const CAN_SELF_CLOSE: bool = false;

    #[inline]
    fn encoding(&self) -> OutputEncoding {
        OutputEncoding::Utf8
    }

    #[inline]
    fn indent(&self) -> Option<&str> {
        None
    }

    fn write_declaration(&self) -> bool {
        self.declaration
    }

    #[inline]
    fn omit_duplicate_namespaces(&self) -> bool {
        false
    }

    #[inline]
    fn self_closing_empty_elements(&self) -> bool {
        false
    }

    fn output_chunk_size(&self) -> NonZeroUsize {
        self.chunk_size
    }
}
