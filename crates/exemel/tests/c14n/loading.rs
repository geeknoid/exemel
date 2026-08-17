//! Collected canonicalization through XML event readers.
#![cfg(feature = "c14n")]
#![expect(clippy::unwrap_used, reason = "regression assertions")]

use std::num::NonZero;

use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::ErrorCategory;
use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode, CanonicalizerErrorKind};
use exemel::dom::Document;
use exemel::stream::{self, DtdPolicy, ReaderOptions};

const INPUT: &str = "<?before x?><r z='2' a='&quot;'>\r\n<!--keep--><e/>&#233;&amp;</r><?after y?>";
const OUTPUT: &str =
    "<?before x?>\n<r a=\"&quot;\" z=\"2\">\n<!--keep--><e></e>\u{e9}&amp;</r>\n<?after y?>";

fn memory() -> FixedBlockMemory {
    FixedBlockMemory::new(NonZero::new(3).unwrap())
}

#[test]
fn complete_output_owns_segmented_memory_after_inputs_and_engine_are_dropped() {
    for size in [1, 2, 7, 65536] {
        let output = {
            let engine = CanonicalizationEngine::builder()
                .comments(true)
                .output_chunk_size(NonZero::new(size).unwrap())
                .build();
            let input = INPUT.to_string();
            engine
                .canonicalize_reader(
                    stream::adapters::StringEventReader::from_str(&input),
                    &memory(),
                )
                .unwrap()
        };
        assert_eq!(output.to_vec(), OUTPUT.as_bytes());
        assert!(output.slices().count() > 1);
    }
}

#[test]
fn borrowed_trait_objects_and_document_events_produce_the_same_output() {
    let engine = CanonicalizationEngine::builder().comments(true).build();
    let mut reader = stream::adapters::StringEventReader::from_str(INPUT);
    let borrowed: &mut dyn stream::adapters::EventReader<'_> = &mut reader;
    let output = engine.canonicalize_reader(borrowed, &memory()).unwrap();
    assert_eq!(output.to_vec(), OUTPUT.as_bytes());
    assert!(reader.next_event().is_none());
    let doc = Document::parse(stream::adapters::StringEventReader::from_str(INPUT)).unwrap();
    assert_eq!(
        engine.canonicalize_reader(doc.events(), &memory()).unwrap(),
        output
    );
}

#[test]
fn custom_readers_require_finalization_and_preserve_early_and_late_errors() {
    use exemel::{Error, Position};
    use exemel::{
        model::{EventKind, XmlEvent},
        stream::adapters::{EventReader, StringEventReader},
    };

    struct Reader {
        events: StringEventReader<'static>,
        omit_end: bool,
        failure: Option<Error>,
        failed: bool,
    }

    impl EventReader<'static> for Reader {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            assert!(
                !self.failed,
                "canonicalization must stop at the first reader error"
            );
            let event = match self.events.next_event() {
                Some(Ok(event))
                    if self.omit_end && matches!(event.kind(), EventKind::EndDocument) =>
                {
                    self.failure.take().map(Err)
                }
                None => self.failure.take().map(Err),
                event => event,
            };
            self.failed = matches!(event, Some(Err(_)));
            event
        }
    }

    let engine = CanonicalizationEngine::builder().build();
    let expected = Error::cancelled(Position::new(17, 3, 5)).with_context("reader stopped");
    for (omit_end, failure) in [
        (true, None),
        (true, Some(expected.clone())),
        (false, Some(expected.clone())),
    ] {
        let injected = failure.is_some();
        let mut reader = Reader {
            events: stream::adapters::StringEventReader::from_str("<r>already emitted</r>"),
            omit_end,
            failure,
            failed: false,
        };
        let error = engine
            .canonicalize_reader(&mut reader, &memory())
            .unwrap_err();
        if injected {
            assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
            assert_eq!(error.read_error(), Some(&expected));
            assert!(reader.failed);
        } else {
            assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
            assert_eq!(
                error.invalid_event_message(),
                Some("incomplete XML document")
            );
        }
    }
}

#[test]
fn modes_comments_and_inclusive_prefixes_are_honored() {
    let input = "<r xmlns:p='urn:p'><!--keep--><p:e/></r>";
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
    ] {
        let engine = CanonicalizationEngine::builder().mode(mode).build();
        assert_eq!(
            engine
                .canonicalize_reader(
                    stream::adapters::StringEventReader::from_str(input),
                    &memory()
                )
                .unwrap()
                .to_vec(),
            b"<r xmlns:p=\"urn:p\"><p:e></p:e></r>",
        );
    }
    let builder = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .comments(true);
    assert_eq!(
        builder
            .clone()
            .build()
            .canonicalize_reader(
                stream::adapters::StringEventReader::from_str(input),
                &memory()
            )
            .unwrap()
            .to_vec(),
        b"<r><!--keep--><p:e xmlns:p=\"urn:p\"></p:e></r>",
    );
    assert_eq!(
        builder
            .inclusive_prefixes(["p"])
            .build()
            .canonicalize_reader(
                stream::adapters::StringEventReader::from_str(input),
                &memory()
            )
            .unwrap()
            .to_vec(),
        b"<r xmlns:p=\"urn:p\"><!--keep--><p:e></p:e></r>",
    );
}

#[test]
fn malformed_or_incomplete_input_never_returns_partial_output() {
    let engine = CanonicalizationEngine::builder().build();
    for input in [
        "",
        "<r>",
        "<r><e/></wrong>",
        "<r/><extra/>",
        "<r/>trailing",
        "<r>&unknown;</r>",
    ] {
        engine
            .canonicalize_reader(
                stream::adapters::StringEventReader::from_str(input),
                &memory(),
            )
            .unwrap_err();
    }
    assert_eq!(
        engine
            .canonicalize_reader(
                stream::adapters::StringEventReader::from_str("<r/>"),
                &memory()
            )
            .unwrap()
            .to_vec(),
        b"<r></r>"
    );
}

#[test]
fn caller_configured_reader_limits_are_preserved() {
    let engine = CanonicalizationEngine::builder().build();
    for options in [
        ReaderOptions::new().with_max_document_size(3),
        ReaderOptions::new().with_max_depth(1),
        ReaderOptions::new().with_max_text_len(2),
    ] {
        let error = engine
            .canonicalize_reader(
                stream::adapters::StringEventReader::from_str_with_options(
                    "<r><e>long</e></r>",
                    &options,
                ),
                &memory(),
            )
            .unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
        assert!(error.read_error().is_some());
    }
}

#[test]
fn internal_dtds_are_supported_but_external_resources_are_not_loaded() {
    let engine = CanonicalizationEngine::builder().build();
    let input = "<!DOCTYPE r [<!ENTITY value 'ok'><!ATTLIST r a CDATA 'default'>]><r>&value;</r>";
    assert_eq!(
        engine
            .canonicalize_reader(
                stream::adapters::StringEventReader::from_str(input),
                &memory()
            )
            .unwrap()
            .to_vec(),
        b"<r a=\"default\">ok</r>"
    );
    engine
        .canonicalize_reader(
            stream::adapters::StringEventReader::from_str_with_options(
                input,
                &ReaderOptions::new().with_dtd(DtdPolicy::Prohibit),
            ),
            &memory(),
        )
        .unwrap_err();
    engine
        .canonicalize_reader(
            stream::adapters::StringEventReader::from_str(
                "<!DOCTYPE r SYSTEM 'file:///unavailable.dtd'><r/>",
            ),
            &memory(),
        )
        .unwrap_err();
    engine
        .canonicalize_reader(
            stream::adapters::StringEventReader::from_str(
                "<!DOCTYPE r [<!ENTITY ext SYSTEM 'file:///unavailable.txt'>]><r>&ext;</r>",
            ),
            &memory(),
        )
        .unwrap_err();
}

#[cfg(feature = "std")]
mod files {
    use super::*;
    use std::fs;
    use std::io;
    use std::path::PathBuf;

    struct Fixture {
        path: PathBuf,
        _directory: crate::scratch_dir::ScratchDir,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = crate::scratch_dir::ScratchDir::new();
            Self {
                path: directory.path().to_path_buf(),
                _directory: directory,
            }
        }

        fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.path.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    fn utf16(input: &str) -> Vec<u8> {
        [0xff, 0xfe]
            .into_iter()
            .chain(input.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    }

    #[test]
    fn encoded_files_return_utf8_and_apply_engine_configuration() {
        let fixture = Fixture::new();
        let engine = CanonicalizationEngine::builder().comments(true).build();
        for (name, input) in [
            ("utf8.xml", INPUT.as_bytes().to_vec()),
            ("utf16.xml", utf16(INPUT)),
        ] {
            let path = fixture.write(name, &input);
            let output = engine
                .canonicalize_reader(
                    stream::adapters::IoEventReader::from_file(&path).unwrap(),
                    &memory(),
                )
                .unwrap();
            assert_eq!(output.to_vec(), OUTPUT.as_bytes());
            assert_eq!(fs::read(path).unwrap(), input);
        }
    }

    #[test]
    fn files_are_fully_read_and_finalized() {
        let fixture = Fixture::new();
        let engine = CanonicalizationEngine::builder().build();
        let input = format!("<r>{}</r>", "<e>&#233;</e>".repeat(3000));
        let expected = format!("<r>{}</r>", "<e>\u{e9}</e>".repeat(3000));
        let good = fixture.write("good.xml", utf16(&input));
        assert_eq!(
            engine
                .canonicalize_reader(
                    stream::adapters::IoEventReader::from_file(&good).unwrap(),
                    &memory()
                )
                .unwrap()
                .to_vec(),
            expected.as_bytes()
        );
        let trailing = fixture.write("trailing.xml", utf16(&format!("{input}<extra/>")));
        let mut truncated = utf16(&input);
        truncated.push(0);
        let truncated = fixture.write("truncated.xml", truncated);
        let incomplete = fixture.write("incomplete.xml", b"<r>");
        for path in [trailing, truncated, incomplete] {
            engine
                .canonicalize_reader(
                    stream::adapters::IoEventReader::from_file(path).unwrap(),
                    &memory(),
                )
                .unwrap_err();
        }
    }

    #[test]
    fn file_options_and_read_errors_are_preserved() {
        let fixture = Fixture::new();
        let engine = CanonicalizationEngine::builder().build();
        let missing = fixture.path.join("missing.xml");
        let error = stream::adapters::IoEventReader::from_file(&missing).unwrap_err();
        assert_eq!(error.io_error_kind(), Some(io::ErrorKind::NotFound));
        let path = fixture.write("input.xml", b"<r><e>long</e></r>");
        for options in [
            ReaderOptions::new().with_max_document_size(3),
            ReaderOptions::new().with_max_depth(1),
            ReaderOptions::new().with_max_text_len(2),
        ] {
            engine
                .canonicalize_reader(
                    stream::adapters::IoEventReader::from_file_with_options(&path, &options)
                        .unwrap(),
                    &memory(),
                )
                .unwrap_err();
        }
        let dtd = fixture.write(
            "dtd.xml",
            b"<!DOCTYPE r [<!ENTITY value 'ok'>]><r>&value;</r>",
        );
        assert_eq!(
            engine
                .canonicalize_reader(
                    stream::adapters::IoEventReader::from_file(&dtd).unwrap(),
                    &memory()
                )
                .unwrap()
                .to_vec(),
            b"<r>ok</r>"
        );
        engine
            .canonicalize_reader(
                stream::adapters::IoEventReader::from_file_with_options(
                    &dtd,
                    &ReaderOptions::new().with_dtd(DtdPolicy::Prohibit),
                )
                .unwrap(),
                &memory(),
            )
            .unwrap_err();
        let external = fixture.write(
            "external.xml",
            b"<!DOCTYPE r SYSTEM 'file:///unavailable.dtd'><r/>",
        );
        engine
            .canonicalize_reader(
                stream::adapters::IoEventReader::from_file(external).unwrap(),
                &memory(),
            )
            .unwrap_err();
        let entity = fixture.write(
            "entity.xml",
            b"<!DOCTYPE r [<!ENTITY ext SYSTEM 'file:///unavailable.txt'>]><r>&ext;</r>",
        );
        engine
            .canonicalize_reader(
                stream::adapters::IoEventReader::from_file(entity).unwrap(),
                &memory(),
            )
            .unwrap_err();
    }
}

#[cfg(feature = "std")]
#[test]
fn canonicalization_readers_preserve_encoding_limits_and_errors() {
    use crate::io_input::{Input, assert_io_source};
    use exemel::stream::{ReaderOptions, adapters::IoEventReader};

    use bytesbuf::mem::testing::FixedBlockMemory;
    use exemel::c14n::CanonicalizationEngine;
    use exemel::stream;
    use std::num::NonZero;
    let memory = FixedBlockMemory::new(NonZero::new(7).unwrap());
    let engine = CanonicalizationEngine::builder().build();
    let input = "<r b='2' a='1'>caf\u{e9}<e/></r>";
    let expected = "<r a=\"1\" b=\"2\">caf\u{e9}<e></e></r>";
    assert_eq!(
        engine
            .canonicalize_reader(IoEventReader::from_reader(Input::new(input)), &memory)
            .unwrap()
            .to_vec(),
        expected.as_bytes()
    );
    assert_eq!(
        engine
            .canonicalize_reader(
                IoEventReader::from_reader_with_options(
                    Input::new(input),
                    &ReaderOptions::default()
                ),
                &memory
            )
            .unwrap()
            .to_vec(),
        expected.as_bytes()
    );
    engine
        .canonicalize_reader(
            IoEventReader::from_reader_with_options(
                Input::new(input),
                &ReaderOptions::default().with_max_depth(1),
            ),
            &memory,
        )
        .unwrap_err();
    assert_io_source(
        &engine
            .canonicalize_reader(IoEventReader::from_reader(Input::failing(input)), &memory)
            .unwrap_err(),
    );
    for input in [
        "<r>",
        "<r/><!--",
        "<r/><extra/>",
        "<!DOCTYPE r SYSTEM 'external.dtd'><r/>",
    ] {
        engine
            .canonicalize_reader(
                IoEventReader::from_reader_with_options(
                    Input::new(input),
                    &ReaderOptions::default().with_dtd(stream::DtdPolicy::Prohibit),
                ),
                &memory,
            )
            .unwrap_err();
    }
}
