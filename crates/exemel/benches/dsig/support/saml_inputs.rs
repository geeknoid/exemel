#[path = "saml_fixture.rs"]
mod saml_fixture;

use super::stream_caller::{self, Caller, Trace};
use bytesbuf::mem::GlobalPool;
use exemel::dom::{Document, Navigator, ReadOnlyDocument};
use exemel::dsig::{self, Verification};
use exemel::stream::adapters::StringEventReader;

enum Source {
    Mutable(Box<Document>),
    ReadOnly(Box<ReadOnlyDocument>),
}

pub(crate) struct SamlInputs {
    source: Source,
    canonical: Vec<Vec<u8>>,
    info: Vec<u8>,
    incremental: bool,
}

impl SamlInputs {
    pub(crate) fn new(rows: usize, detail: &str) -> Self {
        let (representation, path) = detail.split_once('-').unwrap();
        let (xml, reference, info) = saml_fixture::fixture(
            rows,
            "urn:exemel:benchmark:digest",
            "urn:exemel:benchmark:signature",
            stream_caller::digest,
        );
        let source = match representation {
            "mutable" => Source::Mutable(Box::new(
                Document::parse(StringEventReader::from_str(&xml)).unwrap(),
            )),
            "readonly" => Source::ReadOnly(Box::new(
                ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap(),
            )),
            _ => panic!("unknown navigator representation"),
        };
        assert!(matches!(path, "collected" | "incremental"));
        Self {
            source,
            canonical: vec![reference.into_bytes()],
            info: info.into_bytes(),
            incremental: path == "incremental",
        }
    }

    fn verify(&self, source: &(impl Navigator + ?Sized), exact: bool) -> (Verification, Trace) {
        let memory = GlobalPool::new();
        let mut caller = Caller::new(exact.then_some(&self.canonical), 1);
        if exact {
            caller = caller.with_signed_info(&self.info);
        }
        let result = caller.drive(if self.incremental {
            dsig::verify_first_incremental(source, &memory).unwrap()
        } else {
            dsig::verify_first(source).unwrap()
        });
        (result, caller.trace)
    }

    pub(crate) fn preflight(&self) {
        self.check(match &self.source {
            Source::Mutable(source) => self.verify(source.as_ref(), true),
            Source::ReadOnly(source) => self.verify(source.as_ref(), true),
        });
    }

    pub(crate) fn run(&self) -> (Verification, Trace) {
        match &self.source {
            Source::Mutable(source) => self.verify(source.as_ref(), false),
            Source::ReadOnly(source) => self.verify(source.as_ref(), false),
        }
    }

    pub(crate) fn check(&self, (result, trace): (Verification, Trace)) {
        assert!(result.is_valid());
        assert_eq!(result.references().len(), 1);
        assert_eq!(trace.bytes[0], self.canonical[0].len());
    }
}
