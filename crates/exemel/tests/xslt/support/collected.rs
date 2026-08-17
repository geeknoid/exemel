//! Collection helpers for tests and benchmarks, not part of the library API.

#![expect(
    dead_code,
    clippy::expect_used,
    reason = "each test or benchmark uses a subset of the collection helpers"
)]
#![allow(
    redundant_imports,
    reason = "several targets compile this module, and not every target triggers the lint"
)]

extern crate std;

use exemel::dom::{Document, Navigator};
use std::sync::OnceLock;

use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{DocTransformer, Stylesheet, TransformationItem, TransformationOptions};
use exemel::{Error, Position, Result};
use std::string::String;
use std::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CollectedResult {
    pub(crate) output: String,
    pub(crate) messages: Vec<String>,
}

impl CollectedResult {
    pub(crate) fn output(&self) -> &str {
        &self.output
    }

    pub(crate) fn messages(&self) -> &[String] {
        &self.messages
    }

    pub(crate) fn into_output(self) -> String {
        self.output
    }

    pub(crate) fn into_parts(self) -> (String, Vec<String>) {
        (self.output, self.messages)
    }
}

pub(crate) fn memory() -> &'static bytesbuf::mem::GlobalPool {
    static MEMORY: OnceLock<bytesbuf::mem::GlobalPool> = OnceLock::new();
    MEMORY.get_or_init(bytesbuf::mem::GlobalPool::new)
}

pub(crate) fn collect<S: Navigator + ?Sized>(
    mut transform: DocTransformer<'_, S>,
    load: &dyn Fn(&str) -> Result<Option<Document>>,
) -> Result<CollectedResult> {
    let mut output = Vec::new();
    let mut messages = Vec::new();
    for item in transform.by_ref() {
        match item? {
            TransformationItem::Message(message) => messages.push(message),
            TransformationItem::Document(request) => match load(request.location())? {
                Some(document) => request.provide(document)?,
                None => request.unavailable()?,
            },
            TransformationItem::Output(mut bytes) => {
                bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
        }
    }
    Ok(CollectedResult {
        output: String::from_utf8(output).expect("XSLT serializes UTF-8"),
        messages,
    })
}

pub(crate) trait CollectTransform {
    fn collect_transform_with_documents<'a, S: Navigator + ?Sized>(
        &'a self,
        source: &'a S,
        options: &TransformationOptions<'a>,
        load: &dyn Fn(&str) -> Option<String>,
    ) -> Result<CollectedResult>;

    fn collect_transform<S: Navigator + ?Sized>(&self, source: &S) -> Result<CollectedResult>;

    fn collect_transform_with_options<'a, S: Navigator + ?Sized>(
        &'a self,
        source: &'a S,
        options: &TransformationOptions<'a>,
    ) -> Result<CollectedResult>;
}

impl CollectTransform for Stylesheet {
    fn collect_transform_with_documents<'a, S: Navigator + ?Sized>(
        &'a self,
        source: &'a S,
        options: &TransformationOptions<'a>,
        load: &dyn Fn(&str) -> Option<String>,
    ) -> Result<CollectedResult> {
        collect(
            self.transform_with_options(source, options.clone(), memory()),
            &|location| {
                load(location)
                    .map(|xml| Document::parse(StringEventReader::from_str(xml.as_ref())))
                    .transpose()
            },
        )
    }

    fn collect_transform<S: Navigator + ?Sized>(&self, source: &S) -> Result<CollectedResult> {
        self.collect_transform_with_options(source, &TransformationOptions::new())
    }

    fn collect_transform_with_options<'a, S: Navigator + ?Sized>(
        &'a self,
        source: &'a S,
        options: &TransformationOptions<'a>,
    ) -> Result<CollectedResult> {
        collect(
            self.transform_with_options(source, options.clone(), memory()),
            &|location| {
                Err(
                    Error::well_formedness(Position::START).with_context(std::format!(
                        "XSLT secondary document needs an answer: {location}"
                    )),
                )
            },
        )
    }
}
