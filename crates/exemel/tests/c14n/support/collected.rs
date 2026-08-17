// Test and benchmark adapters, not library API.
#![expect(dead_code, clippy::unwrap_used, reason = "test and benchmark adapters")]
#![allow(
    redundant_imports,
    reason = "several targets compile this module, and not every target triggers the lint"
)]

use bytesbuf::{BytesView, mem::Memory};
use std::io::ErrorKind;
use std::sync::OnceLock;

use exemel::c14n::{CanonicalizationEngine, CanonicalizerError};
use exemel::dom::{Navigator, NodeHandle, NodeRef};
use exemel::stream::adapters::EventReader;
use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::iter;
use std::{string::String, vec::Vec};

pub(crate) fn memory() -> &'static bytesbuf::mem::GlobalPool {
    static MEMORY: OnceLock<bytesbuf::mem::GlobalPool> = OnceLock::new();
    MEMORY.get_or_init(bytesbuf::mem::GlobalPool::new)
}

pub(crate) fn collect_bytes(
    chunks: impl Iterator<Item = Result<BytesView, CanonicalizerError>>,
) -> Result<Vec<u8>, CanonicalizerError> {
    let mut output = Vec::new();
    for chunk in chunks {
        chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    Ok(output)
}

#[cfg(feature = "std")]
pub(crate) fn write_chunks<W: io::Write + ?Sized>(
    chunks: impl Iterator<Item = Result<BytesView, CanonicalizerError>>,
    writer: &mut W,
) -> Result<(), CanonicalizerError> {
    for chunk in chunks {
        let mut chunk = chunk?;
        while !chunk.is_empty() {
            let count = chunk.first_slice().len();
            writer.write_all(chunk.first_slice())?;
            chunk.advance(count);
        }
    }
    Ok(())
}

fn write_io<W: io::Write + ?Sized>(
    chunks: impl Iterator<Item = Result<BytesView, CanonicalizerError>>,
    writer: &mut W,
) -> io::Result<()> {
    for chunk in chunks {
        let mut chunk = chunk.map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
        while !chunk.is_empty() {
            let count = chunk.first_slice().len();
            writer.write_all(chunk.first_slice())?;
            chunk.advance(count);
        }
    }
    Ok(())
}

pub(crate) trait CollectCanonicalization {
    fn collect_document(&self, doc: &(impl Navigator + ?Sized)) -> String;
    fn collect_subtree(&self, node: NodeRef<'_, impl Navigator + ?Sized>) -> String;
    fn collect_subset(&self, doc: &(impl Navigator + ?Sized), set: &BTreeSet<NodeHandle>)
    -> String;
    fn collect_reader<'input>(
        &self,
        reader: &mut (impl EventReader<'input> + ?Sized),
    ) -> Result<String, CanonicalizerError>;
    fn collect_reader_chunks<'a, 'input: 'a>(
        &self,
        reader: &'a mut (impl EventReader<'input> + ?Sized),
        memory: &'a (dyn Memory + Sync),
    ) -> impl Iterator<Item = Result<BytesView, CanonicalizerError>> + 'a;
    fn write_document<W: io::Write + ?Sized>(
        &self,
        doc: &(impl Navigator + ?Sized),
        writer: &mut W,
    ) -> io::Result<()>;
    fn write_subtree<W: io::Write + ?Sized>(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        writer: &mut W,
    ) -> io::Result<()>;
    fn write_subset<W: io::Write + ?Sized>(
        &self,
        doc: &(impl Navigator + ?Sized),
        set: &BTreeSet<NodeHandle>,
        writer: &mut W,
    ) -> io::Result<()>;
    #[cfg(feature = "std")]
    fn write_reader<'input, W: io::Write + ?Sized>(
        &self,
        reader: &mut (impl EventReader<'input> + ?Sized),
        writer: &mut W,
    ) -> Result<(), CanonicalizerError>;
}

impl CollectCanonicalization for CanonicalizationEngine {
    fn collect_document(&self, doc: &(impl Navigator + ?Sized)) -> String {
        String::from_utf8(collect_bytes(self.canonicalize(doc, memory())).unwrap()).unwrap()
    }
    fn collect_subtree(&self, node: NodeRef<'_, impl Navigator + ?Sized>) -> String {
        String::from_utf8(collect_bytes(self.canonicalize_subtree(node, memory())).unwrap())
            .unwrap()
    }
    fn collect_subset(
        &self,
        doc: &(impl Navigator + ?Sized),
        set: &BTreeSet<NodeHandle>,
    ) -> String {
        String::from_utf8(
            collect_bytes(self.canonicalize_subset(doc, set.iter().copied(), memory())).unwrap(),
        )
        .unwrap()
    }
    fn collect_reader<'input>(
        &self,
        reader: &mut (impl EventReader<'input> + ?Sized),
    ) -> Result<String, CanonicalizerError> {
        Ok(String::from_utf8(collect_bytes(
            self.collect_reader_chunks(reader, memory()),
        )?)?)
    }
    fn collect_reader_chunks<'a, 'input: 'a>(
        &self,
        reader: &'a mut (impl EventReader<'input> + ?Sized),
        memory: &'a (dyn Memory + Sync),
    ) -> impl Iterator<Item = Result<BytesView, CanonicalizerError>> + 'a {
        let mut session = Some(self.canonicalize_events(memory));
        let mut pending = VecDeque::new();
        let mut done = false;
        iter::from_fn(move || {
            loop {
                if let Some(chunk) = pending.pop_front() {
                    return Some(chunk);
                }
                if done {
                    return None;
                }
                match reader.next_event() {
                    Some(Ok(event)) => match session.as_mut().expect("active session").push(&event)
                    {
                        Ok(chunks) => {
                            for chunk in chunks {
                                if chunk.is_err() {
                                    done = true;
                                }
                                pending.push_back(chunk);
                            }
                        }
                        Err(error) => {
                            done = true;
                            return Some(Err(error));
                        }
                    },
                    Some(Err(error)) => {
                        done = true;
                        return Some(Err(error.into()));
                    }
                    None => {
                        done = true;
                        return session
                            .take()
                            .expect("active session")
                            .finish()
                            .err()
                            .map(Err);
                    }
                }
            }
        })
    }
    fn write_document<W: io::Write + ?Sized>(
        &self,
        doc: &(impl Navigator + ?Sized),
        writer: &mut W,
    ) -> io::Result<()> {
        write_io(self.canonicalize(doc, memory()), writer)
    }
    fn write_subtree<W: io::Write + ?Sized>(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        writer: &mut W,
    ) -> io::Result<()> {
        write_io(self.canonicalize_subtree(node, memory()), writer)
    }
    fn write_subset<W: io::Write + ?Sized>(
        &self,
        doc: &(impl Navigator + ?Sized),
        set: &BTreeSet<NodeHandle>,
        writer: &mut W,
    ) -> io::Result<()> {
        write_io(
            self.canonicalize_subset(doc, set.iter().copied(), memory()),
            writer,
        )
    }
    #[cfg(feature = "std")]
    fn write_reader<'input, W: io::Write + ?Sized>(
        &self,
        reader: &mut (impl EventReader<'input> + ?Sized),
        writer: &mut W,
    ) -> Result<(), CanonicalizerError> {
        write_chunks(self.collect_reader_chunks(reader, memory()), writer)
    }
}
