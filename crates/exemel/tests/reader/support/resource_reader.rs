#![allow(
    redundant_imports,
    reason = "several targets compile this module, and not every target triggers the lint"
)]

use exemel::stream::ReaderOptions;
use exemel::stream::adapters::{EventReader, StringEventReader};
use exemel::stream::{ByteReader, ReaderItem};
use exemel::{Result, model::XmlEvent};
extern crate alloc;
use alloc::string::String;

/// Drive fixture resource requests while retaining the native lending contract.
pub(super) struct ResourceReader<'input, F> {
    reader: StringEventReader<'input>,
    load: F,
}

impl<'input, F> ResourceReader<'input, F>
where
    F: FnMut(Option<&str>, &str) -> Option<String>,
{
    pub(super) fn new(input: &'input str, options: &ReaderOptions, load: F) -> Self {
        Self {
            reader: StringEventReader::from_str_with_options(input, options),
            load,
        }
    }

    pub(super) fn next_event(&mut self) -> Option<Result<XmlEvent<'_, 'input>>> {
        let load = &mut self.load;
        self.reader.next_event_with_resources(None, &mut |request| {
            match load(request.public_id(), request.system_id()) {
                Some(text) => request.provide(text),
                None => request.unavailable(),
            }
            Ok(())
        })
    }

    pub(super) fn validate_bytes(input: &[u8], options: &ReaderOptions, mut load: F) -> Result<()> {
        let mut reader = ByteReader::with_resource_requests(options);
        {
            let mut operation = reader.push(input)?;
            while let Some(item) = operation.next_item() {
                if let ReaderItem::Resource(request) = item? {
                    match load(request.public_id(), request.system_id()) {
                        Some(text) => request.provide(text),
                        None => request.unavailable(),
                    }
                }
            }
        }
        let mut operation = reader.finish()?;
        while let Some(item) = operation.next_item() {
            if let ReaderItem::Resource(request) = item? {
                match load(request.public_id(), request.system_id()) {
                    Some(text) => request.provide(text),
                    None => request.unavailable(),
                }
            }
        }
        Ok(())
    }
}
