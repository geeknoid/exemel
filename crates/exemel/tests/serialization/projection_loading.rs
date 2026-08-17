//! Collected projection contracts.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "contract assertions and local fixtures"
)]

use std::borrow::Cow;

use exemel::ErrorCategory;
use exemel::model::EventKind;
use exemel::model::XmlName;
use exemel::serialization::projection::{LoadOptions, Options, Projection};
use exemel::serialization::{Error, FromXmlSeed, Limit, Limits};
use exemel::stream::adapters::{EventReader, StringEventReader};
use exemel::stream::{ByteReader, ReaderOptions};
#[cfg(feature = "std")]
use std::io;

const PATH: [XmlName<'static>; 2] = [XmlName::new("root"), XmlName::new("take")];

const XML: &str = "<root><skip>ignored</skip><take>7</take><take>9</take></root>";

#[test]
fn collected_sources_share_results_and_projection_is_reusable() {
    let projection = Projection::<u32>::new(&PATH);
    let options = LoadOptions::new();
    let owned_text = String::from(XML);
    let owned_bytes = Vec::from(XML.as_bytes());
    assert_eq!(projection.project_str(owned_text).unwrap(), [7, 9]);
    assert_eq!(
        projection.project_str_with_options(XML, &options).unwrap(),
        [7, 9]
    );
    assert_eq!(projection.project_bytes(owned_bytes).unwrap(), [7, 9]);
    assert_eq!(
        projection
            .project_bytes_with_options(XML.as_bytes(), &options)
            .unwrap(),
        [7, 9]
    );
    let mut reader = StringEventReader::from_str(XML);
    let source: &mut dyn EventReader<'_> = &mut reader;
    assert_eq!(projection.project_events(source).unwrap(), [7, 9]);
    assert_eq!(
        projection
            .project_events_with_options(
                &mut StringEventReader::from_str(XML),
                options.projection_options()
            )
            .unwrap(),
        [7, 9]
    );
    assert_eq!(
        Projection::<u32>::new(&[XmlName::new("absent")])
            .project_str(XML)
            .unwrap(),
        [] as [u32; 0]
    );
    assert!(Projection::<u32>::new(&[]).project_str(XML).is_err());
}

#[test]
fn borrowed_results_outlive_projection_path_and_reader_but_borrow_input() {
    let input = String::from("<root><take>stable</take><take>a&amp;b</take></root>");
    let values = {
        let name = String::from("take");
        let path = [XmlName::new("root"), XmlName::new(&name)];
        let projection = Projection::<Cow<'_, str>>::new(&path);
        let options = LoadOptions::default();
        let expected = [Cow::Borrowed("stable"), Cow::Owned(String::from("a&b"))];
        assert_eq!(projection.project_str_borrowed(&input).unwrap(), expected);
        assert_eq!(
            projection
                .project_str_borrowed_with_options(&input, &options)
                .unwrap(),
            expected
        );
        assert_eq!(
            projection
                .project_events_borrowed_with_options(
                    &mut StringEventReader::from_str(&input),
                    options.projection_options()
                )
                .unwrap(),
            expected
        );
        projection
            .project_events_borrowed(&mut StringEventReader::from_str(&input))
            .unwrap()
    };
    assert!(matches!(values[0], Cow::Borrowed("stable")));
    assert!(matches!(&values[1], Cow::Owned(value) if value == "a&b"));
    assert_eq!(values[0].as_ptr(), input[12..].as_ptr());
    assert!(
        Projection::<&str>::new(&PATH)
            .project_str_borrowed(&input)
            .is_err()
    );
    assert_eq!(
        Projection::<&str>::new(&PATH)
            .project_str_borrowed("<root><take>plain</take></root>")
            .unwrap(),
        ["plain"]
    );
}

#[test]
fn complete_input_helpers_reject_skipped_trailing_and_mapping_errors() {
    let projection = Projection::<String>::new(&PATH);
    for xml in [
        "",
        "<root><take>7</take>",
        "<root><take>7</take><skip><x></skip></root>",
        "<root><take>7</take><skip>&unknown;</skip></root>",
        "<root><take>7</take><skip><unbound:x/></skip></root>",
        "<root><take>7</take></root><extra/>",
        "<root><take>7</take></root><!--",
    ] {
        assert!(projection.project_str(xml).is_err(), "{xml}");
        assert!(projection.project_bytes(xml.as_bytes()).is_err(), "{xml}");
        assert!(
            projection
                .project_events(&mut StringEventReader::from_str(xml))
                .is_err(),
            "{xml}"
        );
        assert!(
            Projection::<Cow<'_, str>>::new(&PATH)
                .project_str_borrowed(xml)
                .is_err(),
            "{xml}"
        );
        assert!(
            Projection::<Cow<'_, str>>::new(&PATH)
                .project_events_borrowed(&mut StringEventReader::from_str(xml))
                .is_err(),
            "{xml}"
        );
        #[cfg(feature = "std")]
        assert!(projection.project_reader(xml.as_bytes()).is_err(), "{xml}");
    }
    let projection = Projection::<u32>::new(&PATH);
    let invalid = "<root><take>7</take><take>bad</take></root>";
    assert!(matches!(
        projection.project_str(invalid).unwrap_err(),
        Error::InvalidValue { .. }
    ));
    assert!(projection.project_bytes(invalid.as_bytes()).is_err());
    assert_eq!(projection.project_str(XML).unwrap(), [7, 9]);
    assert!(
        projection
            .project_bytes(b"<root><take>7</take></root>\xf0")
            .is_err()
    );
}

#[test]
fn mapping_budgets_are_independent_and_match_limits_are_exact() {
    let xml = "<root><take><item>1</item><item>2</item></take><take><item>3</item><item>4</item></take></root>";
    let projection = Projection::<Vec<u32>>::new(&PATH);
    let options = LoadOptions::new().with_projection_options(
        Options::default()
            .with_document_limits(Limits::default().with_collection_entries(2))
            .with_value_limits(Limits::default().with_depth(2).with_collection_entries(2)),
    );
    assert_eq!(options.projection_options().value_limits().depth(), 2);
    assert_eq!(
        projection.project_str_with_options(xml, &options).unwrap(),
        [vec![1, 2], vec![3, 4]]
    );
    assert_eq!(
        projection
            .project_bytes_with_options(xml.as_bytes(), &options)
            .unwrap(),
        [vec![1, 2], vec![3, 4]]
    );
    for mapping in [
        options
            .projection_options()
            .with_document_limits(Limits::default().with_collection_entries(1)),
        options
            .projection_options()
            .with_value_limits(Limits::default().with_collection_entries(1)),
    ] {
        let options = LoadOptions::new().with_projection_options(mapping);
        assert_eq!(
            projection
                .project_str_with_options(xml, &options)
                .unwrap_err()
                .category(),
            ErrorCategory::ResourceLimit
        );
        assert_eq!(
            projection
                .project_bytes_with_options(xml.as_bytes(), &options)
                .unwrap_err()
                .category(),
            ErrorCategory::ResourceLimit
        );
    }
    let zero = LoadOptions::new().with_projection_options(
        Options::default().with_document_limits(Limits::default().with_collection_entries(0)),
    );
    assert_eq!(
        projection
            .project_str_with_options("<root/>", &zero)
            .unwrap(),
        Vec::<Vec<u32>>::new()
    );
    assert!(matches!(
        projection.project_str_with_options(xml, &zero).unwrap_err(),
        Error::LimitExceeded {
            limit: Limit::CollectionEntries,
            maximum: 0
        }
    ));
}

#[test]
fn reader_document_and_value_limits_reach_every_collected_adapter() {
    let projection = Projection::<String>::new(&PATH);
    for options in [
        LoadOptions::new().with_reader_options(ReaderOptions::default().with_max_depth(1)),
        LoadOptions::new()
            .with_reader_options(ReaderOptions::default().with_max_document_size(XML.len() - 1)),
        LoadOptions::new().with_projection_options(
            Options::default().with_document_limits(Limits::default().with_scalar_bytes(3)),
        ),
        LoadOptions::new().with_projection_options(
            Options::default().with_value_limits(Limits::default().with_scalar_bytes(0)),
        ),
    ] {
        assert_eq!(
            projection
                .project_str_with_options(XML, &options)
                .unwrap_err()
                .category(),
            ErrorCategory::ResourceLimit
        );
        assert_eq!(
            projection
                .project_bytes_with_options(XML.as_bytes(), &options)
                .unwrap_err()
                .category(),
            ErrorCategory::ResourceLimit
        );
        assert_eq!(
            Projection::<Cow<'_, str>>::new(&PATH)
                .project_str_borrowed_with_options(XML, &options)
                .unwrap_err()
                .category(),
            ErrorCategory::ResourceLimit
        );
        #[cfg(feature = "std")]
        assert_eq!(
            projection
                .project_reader_with_options(XML.as_bytes(), &options)
                .unwrap_err()
                .category(),
            ErrorCategory::ResourceLimit
        );
    }
    let options =
        Options::default().with_document_limits(Limits::default().with_collection_entries(1));
    assert!(
        Projection::<Cow<'_, str>>::new(&PATH)
            .project_events_borrowed_with_options(&mut StringEventReader::from_str(XML), &options)
            .is_err()
    );
}

#[test]
fn unsupported_parser_modes_fail_before_processing() {
    for reader in [
        ReaderOptions::default().with_namespaces(false),
        ReaderOptions::default().with_entity_references_as_events(true),
        ReaderOptions::default().with_recover(true),
    ] {
        let options = LoadOptions::new().with_reader_options(reader);
        let projection = Projection::<u32>::new(&PATH);
        let error = projection
            .project_str_with_options("", &options)
            .unwrap_err();
        assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
        assert_eq!(
            projection
                .project_bytes_with_options(b"", &options)
                .unwrap_err()
                .category(),
            error.category()
        );
        assert_eq!(
            Projection::<&str>::new(&PATH)
                .project_str_borrowed_with_options("", &options)
                .unwrap_err()
                .category(),
            error.category()
        );
        #[cfg(feature = "std")]
        {
            assert_eq!(
                projection
                    .project_reader_with_options(PanicReader, &options)
                    .unwrap_err()
                    .category(),
                error.category()
            );
            assert_eq!(
                projection
                    .project_file_with_options("", &options)
                    .unwrap_err()
                    .category(),
                error.category()
            );
        }
    }
}

#[test]
fn requested_external_resources_fail_instead_of_being_skipped() {
    let projection = Projection::<u32>::new(&PATH);
    for xml in [
        "<!DOCTYPE root SYSTEM 'never-load.dtd'><root><take>7</take></root>",
        "<!DOCTYPE root [<!ENTITY x SYSTEM 'never-load.txt'>]><root><take>7</take><skip>&x;</skip></root>",
    ] {
        assert!(projection.project_str(xml).is_err());
        assert!(projection.project_bytes(xml.as_bytes()).is_err());
        assert!(
            Projection::<&str>::new(&PATH)
                .project_str_borrowed(xml)
                .is_err()
        );
        #[cfg(feature = "std")]
        assert!(projection.project_reader(xml.as_bytes()).is_err());
    }
    let internal = "<!DOCTYPE root [<!ENTITY x '7'>]><root><take>&x;</take></root>";
    assert_eq!(projection.project_str(internal).unwrap(), [7]);
    assert_eq!(projection.project_bytes(internal.as_bytes()).unwrap(), [7]);
}

#[cfg(feature = "std")]
struct PanicReader;

#[cfg(feature = "std")]
impl io::Read for PanicReader {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("invalid configuration must fail before reading")
    }
}

#[cfg(feature = "std")]
mod blocking {
    use super::*;
    use std::fs;
    use std::{
        error::Error as _,
        io::{self, Read},
        path::PathBuf,
    };

    struct ShortReads<'a> {
        remaining: &'a [u8],
        width: usize,
        interrupt: bool,
        fail_at_end: bool,
    }

    impl Read for ShortReads<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.interrupt {
                self.interrupt = false;
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.remaining.is_empty() && self.fail_at_end {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "projection read failed",
                ));
            }
            let count = buf.len().min(self.width).min(self.remaining.len());
            buf[..count].copy_from_slice(&self.remaining[..count]);
            self.remaining = &self.remaining[count..];
            self.interrupt = true;
            Ok(count)
        }
    }

    struct FileFixture {
        path: PathBuf,
        _directory: crate::scratch_dir::ScratchDir,
    }

    impl FileFixture {
        fn new(bytes: &[u8]) -> Self {
            use std::io::Write;
            let directory = crate::scratch_dir::ScratchDir::new();
            let path = directory.path().join("input.xml");
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            file.write_all(bytes).unwrap();
            Self {
                path,
                _directory: directory,
            }
        }
    }

    #[test]
    fn encoded_files_and_short_interrupted_reads_preserve_values() {
        let xml = "<root><take>α😀</take><take>last</take></root>";
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let projection = Projection::<String>::new(&PATH);
        let options = LoadOptions::new();
        for bytes in [xml.as_bytes(), utf16.as_slice()] {
            assert_eq!(projection.project_bytes(bytes).unwrap(), ["α😀", "last"]);
            for width in [1, 2, 7] {
                let mut source = ShortReads {
                    remaining: bytes,
                    width,
                    interrupt: true,
                    fail_at_end: false,
                };
                assert_eq!(
                    projection
                        .project_reader_with_options(&mut source, &options)
                        .unwrap(),
                    ["α😀", "last"]
                );
                assert_eq!(source.remaining, [] as [u8; 0]);
            }
            assert_eq!(projection.project_reader(bytes).unwrap(), ["α😀", "last"]);
            let file = FileFixture::new(bytes);
            assert_eq!(
                projection.project_file(&file.path).unwrap(),
                ["α😀", "last"]
            );
            assert_eq!(
                projection
                    .project_file_with_options(&file.path, &options)
                    .unwrap(),
                ["α😀", "last"]
            );
            let limited = LoadOptions::new().with_projection_options(
                Options::default()
                    .with_document_limits(Limits::default().with_collection_entries(1)),
            );
            assert_eq!(
                projection
                    .project_file_with_options(&file.path, &limited)
                    .unwrap_err()
                    .category(),
                ErrorCategory::ResourceLimit
            );
        }
    }

    #[test]
    fn io_and_finalization_errors_do_not_return_partial_collections() {
        let projection = Projection::<u32>::new(&PATH);
        let error = projection
            .project_reader(ShortReads {
                remaining: XML.as_bytes(),
                width: 7,
                interrupt: false,
                fail_at_end: true,
            })
            .unwrap_err();
        let Error::Parse(error) = error else {
            panic!("expected reader failure")
        };
        assert_eq!(error.io_error_kind(), Some(io::ErrorKind::BrokenPipe));
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<io::Error>()
                .unwrap()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        let missing = FileFixture::new(b"");
        let missing_path = missing.path.clone();
        drop(missing);
        let Error::Parse(error) = projection.project_file(missing_path).unwrap_err() else {
            panic!("expected file-open failure")
        };
        assert_eq!(error.io_error_kind(), Some(io::ErrorKind::NotFound));
        assert!(error.source().unwrap().is::<io::Error>());
        for bytes in [
            b"<root><take>7</take></root><!--".as_slice(),
            b"<root><take>7</take></root>\xf0",
            b"<root><take>7</take>",
            b"<!DOCTYPE root SYSTEM 'never-load.dtd'><root><take>7</take></root>",
        ] {
            let file = FileFixture::new(bytes);
            assert!(projection.project_file(&file.path).is_err());
        }
    }
}

#[test]
fn skips_large_unmapped_content_and_selects_exact_paths() {
    let mut xml = String::from("<root><unused>");
    for _ in 0..10_000 {
        xml.push_str("<value><not-a-number>ignored</not-a-number></value>");
    }
    xml.push_str(
        "</unused><value>4</value><nested><value>8</value></nested><value>9</value></root>",
    );
    let path = [XmlName::new("root"), XmlName::new("value")];
    assert_eq!(
        Projection::<u32>::new(&path).project_str(&xml).unwrap(),
        [4, 9]
    );
    assert_eq!(
        Projection::<u32>::new(&[XmlName::new("absent")])
            .project_str(&xml)
            .unwrap(),
        [0_u32; 0]
    );
    assert!(Projection::<u32>::new(&[]).project_str(&xml).is_err());
    let mut reader = StringEventReader::from_str(&xml);
    assert!(
        Projection::<u32>::new(&path)
            .project_events_with_options(
                &mut reader,
                &Options::default()
                    .with_document_limits(Limits::default().with_collection_entries(1))
            )
            .is_err()
    );
}

#[test]
fn checks_namespaces_skipped_xml_and_the_trailing_document() {
    let path = [
        XmlName::new("root"),
        XmlName {
            local: "value",
            namespace: Some("urn:v"),
            prefix: Some("ignored"),
        },
    ];
    let xml = "<root xmlns:a='urn:v'><value>0</value><a:value>7</a:value></root>";
    assert_eq!(Projection::<u32>::new(&path).project_str(xml).unwrap(), [7]);
    for xml in [
        "<root xmlns:a='urn:v'><a:value>7</a:value><skip><x></skip></root>",
        "<root xmlns:a='urn:v'><a:value>7</a:value><skip>&unknown;</skip></root>",
        "<root xmlns:a='urn:v'><a:value>7</a:value><skip><unbound:x/></skip></root>",
        "<root xmlns:a='urn:v'><a:value>7</a:value></root><later/>",
        "<root xmlns:a='urn:v'><a:value>7</a:value></root><!--",
    ] {
        assert!(
            Projection::<u32>::new(&path).project_str(xml).is_err(),
            "{xml}"
        );
    }
    let xml = "<root xmlns:a='urn:v'><a:value>7</a:value><skip><nested/></skip></root>";
    let mut reader =
        StringEventReader::from_str_with_options(xml, &ReaderOptions::default().with_max_depth(2));
    assert!(
        Projection::<u32>::new(&path)
            .project_events(&mut reader)
            .is_err()
    );
}

#[test]
fn handles_arbitrary_shapes_and_stable_borrows() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    let xml = "<root><skip><bad/></skip><take><item>1</item><item>2</item></take></root>";
    assert_eq!(
        Projection::<[u32; 2]>::new(&path).project_str(xml).unwrap(),
        [[1, 2]]
    );
    let xml = "<root><take>plain</take><skip>not selected</skip><take>a&amp;b</take></root>";
    let values: Vec<Cow<'_, str>> = Projection::new(&path).project_str_borrowed(xml).unwrap();
    assert!(matches!(values[0], Cow::Borrowed("plain")));
    assert!(matches!(values[1], Cow::Owned(ref s) if s == "a&b"));
    assert_eq!(values[0].as_ptr(), xml[12..].as_ptr());
    assert!(
        Projection::<&str>::new(&path)
            .project_str_borrowed(xml)
            .is_err()
    );
    assert!(
        Projection::<Cow<'_, str>>::new(&path)
            .project_str_borrowed("<root><take>plain</take></root><!--",)
            .is_err()
    );
}

#[test]
fn collected_decoder_is_incomplete_until_the_document_ends() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    let limits = Limits::default();
    let mut decoder = Projection::<u32>::new(&path).collect().decoder(limits);
    let mut reader = StringEventReader::from_str("<root><take>7</take><skip/></root>");
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(event.kind(), EventKind::EndDocument) {
            assert!(!decoder.is_complete());
        }
        decoder.push(&event).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), [7]);
    let mut decoder = Projection::<u32>::new(&path).collect().decoder(limits);
    let mut reader = StringEventReader::from_str("<root><take>7</take><take>bad</take></root>");
    while let Some(event) = reader.next_event() {
        if decoder.push(&event.unwrap()).is_err() {
            break;
        }
    }
    let expected = <u32 as exemel::serialization::FromXmlEvents>::from_xml_str("<take>bad</take>")
        .unwrap_err();
    assert_eq!(
        decoder.finish().unwrap_err().to_string(),
        expected.to_string()
    );
}

#[test]
fn byte_helpers_validate_chunked_skipped_and_trailing_input() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    let xml = b"<root><skip><unused/></skip><take>7</take></root>";
    assert_eq!(
        Projection::<u32>::new(&path).project_bytes(xml,).unwrap(),
        [7]
    );
    for split in 0..=xml.len() {
        let value = Projection::<u32>::new(&path)
            .collect()
            .read_byte_chunks(
                ByteReader::new(),
                [&xml[..split], &[], &xml[split..]],
                Limits::default(),
                |_| panic!("unexpected resource"),
            )
            .unwrap();
        assert_eq!(value, [7]);
    }
    assert!(
        Projection::<u32>::new(&path)
            .project_bytes(b"<root><take>7</take><skip><bad></skip></root>",)
            .is_err()
    );
}
