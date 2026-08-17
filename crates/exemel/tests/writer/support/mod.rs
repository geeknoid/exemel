//! Helpers shared by the writer integration tests.
#![expect(clippy::unwrap_used, reason = "test helpers")]

use bytesbuf::BytesBuf;
use core::iter;

use bytesbuf::BytesView;
use bytesbuf::mem::Memory;
use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::Error;
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::stream::{OutputEncoding, WriterOptions};
use std::collections::BTreeMap;
use std::num::{NonZero, NonZeroUsize};
use std::sync::Mutex;
#[cfg(feature = "std")]
use std::{
    cell::{Cell, RefCell},
    io,
    io::Write,
    rc::Rc,
};

pub(crate) const INPUT: &str = "<?xml version='1.0'?><p:r xmlns:p='urn:p' a='&quot;&amp;&lt;'>é😀&amp;&lt;<![CDATA[x<y]]><!--ok--><?pi data?><p:c/></p:r>";
pub(crate) const OUTPUT: &str = "<?xml version=\"1.0\"?><p:r xmlns:p=\"urn:p\" a=\"&quot;&amp;&lt;\">é😀&amp;&lt;<![CDATA[x<y]]><!--ok--><?pi data?><p:c></p:c></p:r>";

pub(crate) fn memory() -> FixedBlockMemory {
    FixedBlockMemory::new(NonZero::new(3).unwrap())
}

pub(crate) fn chunks(size: usize) -> WriterOptions {
    WriterOptions::new().with_output_chunk_size(NonZeroUsize::new(size).unwrap())
}

pub(crate) fn options(size: usize) -> WriterOptions {
    WriterOptions::new()
        .with_write_declaration(false)
        .with_output_chunk_size(NonZeroUsize::new(size).unwrap())
}

pub(crate) fn events() -> Vec<XmlEvent<'static, 'static>> {
    let name = XmlName::new("r");
    vec![
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::start_element(name),
        XmlEvent::text("hello & é"),
        XmlEvent::end_element(name),
        XmlEvent::new(EventKind::EndDocument),
    ]
}

pub(crate) fn append(bytes: &mut Vec<u8>, mut chunk: BytesView) {
    chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
}

pub(crate) fn same_error(actual: &Error, expected: &Error) {
    assert_eq!(actual, expected);
    assert_eq!(actual.to_string(), expected.to_string());
}

pub(crate) fn utf16(text: &str, encoding: OutputEncoding) -> Vec<u8> {
    let encode = if encoding == OutputEncoding::Utf16Le {
        u16::to_le_bytes
    } else {
        u16::to_be_bytes
    };
    iter::once(0xfeff)
        .chain(text.encode_utf16())
        .flat_map(encode)
        .collect()
}

#[derive(Debug)]
pub(crate) struct TrackingMemory {
    pub(crate) inner: FixedBlockMemory,
    pub(crate) ranges: Mutex<BTreeMap<usize, usize>>,
}

impl Memory for TrackingMemory {
    fn reserve(&self, min_bytes: usize) -> BytesBuf {
        let mut result = self.inner.reserve(min_bytes);
        {
            let mut write = result.begin_vectored_write(None);
            for (slice, _) in write.slices_mut() {
                let start = slice.as_ptr() as usize;
                self.ranges
                    .lock()
                    .unwrap()
                    .insert(start, start + slice.len());
            }
        }
        result
    }
}

#[cfg(feature = "std")]
pub(crate) fn fragments() -> WriterOptions {
    WriterOptions::default().with_fragments(true)
}

#[cfg(feature = "std")]
#[derive(Debug, Clone)]
pub(crate) struct LimitedDestination {
    pub(crate) bytes: Rc<RefCell<Vec<u8>>>,
    pub(crate) fail_at: Rc<Cell<usize>>,
    pub(crate) panic_at: usize,
}

#[cfg(feature = "std")]
impl Write for LimitedDestination {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        assert_ne!(self.bytes.borrow().len(), self.panic_at, "output panicked");
        let available = self.fail_at.get().saturating_sub(self.bytes.borrow().len());
        if available == 0 {
            return Err(io::Error::other("destination failed"));
        }
        let count = available.min(buf.len()).min(2);
        self.bytes.borrow_mut().extend_from_slice(&buf[..count]);
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "std")]
pub(crate) fn destination(fail_at: usize) -> LimitedDestination {
    LimitedDestination {
        bytes: Rc::new(RefCell::new(Vec::new())),
        fail_at: Rc::new(Cell::new(fail_at)),
        panic_at: usize::MAX,
    }
}
