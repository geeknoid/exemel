//! Signing and verification read from `std::io` sources and files.
#![expect(
    clippy::assertions_on_result_states,
    clippy::unwrap_used,
    reason = "test assertions"
)]

use crate::scratch_dir::ScratchDir;
use crate::support::loading::{
    Crypto, KEY, PAYLOAD, document, document_options, events, memory, options, signed_xml,
};
use std::fs;

use crate::support::reader_options;
use exemel::Error;
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dsig::{self, SignatureForStreaming};
use exemel::stream;
use exemel::stream::adapters::IoEventReader;
use std::io::{self, Read};
use std::path::PathBuf;

struct ShortReader<'a> {
    remaining: &'a [u8],
    interrupt: bool,
    fail_at_eof: bool,
}

impl<'a> ShortReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            remaining: bytes,
            interrupt: true,
            fail_at_eof: false,
        }
    }

    fn failing(bytes: &'a [u8]) -> Self {
        Self {
            fail_at_eof: true,
            ..Self::new(bytes)
        }
    }
}

impl Read for ShortReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if !self.interrupt {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.remaining.is_empty() && self.fail_at_eof {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "late DSig source error",
            ));
        }
        let count = buf.len().min(self.remaining.len()).min(3);
        buf[..count].copy_from_slice(&self.remaining[..count]);
        self.remaining = &self.remaining[count..];
        Ok(count)
    }
}

fn utf16(xml: &str) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

fn assert_io(error: &Error) {
    assert_eq!(error.io_error_kind(), Some(io::ErrorKind::ConnectionReset));
    assert!(error.to_string().contains("late DSig source error"));
}

struct Input {
    _directory: ScratchDir,
    path: PathBuf,
    bytes: Vec<u8>,
}

impl Input {
    fn new(bytes: Vec<u8>) -> Self {
        let directory =
            ScratchDir::new_in(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
        let path = directory.path().join("input.xml");
        fs::write(&path, &bytes).unwrap();
        Self {
            _directory: directory,
            path,
            bytes,
        }
    }

    fn unchanged(&self) {
        assert_eq!(fs::read(&self.path).unwrap(), self.bytes);
    }
}

#[test]
fn short_interrupted_utf16_and_borrowed_sources_roundtrip() {
    let mut crypto = Crypto::new(KEY);
    let payload = PAYLOAD.replace("hello", "hé😀");
    let encoded = utf16(&format!("<?xml version='1.0' encoding='UTF-16'?>{payload}"));
    let mut source = ShortReader::new(&encoded);
    let doc = {
        let load_options: &DocumentLoadOptions = &document_options();
        Document::parse_with_options(
            stream::adapters::IoEventReader::from_reader_with_options(
                &mut source,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    assert_eq!(source.remaining, [] as [u8; 0]);
    let expected = crypto.drive(dsig::sign(&doc, options()).unwrap()).unwrap();
    let mut source = ShortReader::new(&encoded);
    let streamed = dsig::sign_reader(
        stream::adapters::IoEventReader::from_reader_with_options(&mut source, &reader_options()),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    assert_eq!(source.remaining, [] as [u8; 0]);
    assert_eq!(streamed.to_xml(), expected.to_xml());
    let metadata = utf16(&streamed.to_xml());
    let compiled = SignatureForStreaming::compile(
        {
            let load_options: &DocumentLoadOptions = &document_options();
            Document::parse_with_options(
                stream::adapters::IoEventReader::from_reader_with_options(
                    ShortReader::new(&metadata),
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap(),
    )
    .unwrap();
    let mut source = ShortReader::new(&encoded);
    let verdict = compiled
        .verify_reader(
            stream::adapters::IoEventReader::from_reader_with_options(
                &mut source,
                &reader_options(),
            ),
            &mut |r| crypto.answer(r),
            &memory(),
        )
        .unwrap();
    assert_eq!(source.remaining, [] as [u8; 0]);
    assert!(verdict.is_valid());
    assert_eq!(verdict.references().len(), 1);
    let signed = utf16(&payload.replace(
        "</root>",
        &format!("{}</root>", expected.to_xml().repeat(2)),
    ));
    let doc = {
        let load_options: &DocumentLoadOptions = &document_options();
        Document::parse_with_options(
            stream::adapters::IoEventReader::from_reader_with_options(
                ShortReader::new(&signed),
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    let first = crypto.drive(dsig::verify_first(&doc).unwrap()).unwrap();
    assert!(first.is_valid());
    let claim = doc.element_by_id("claim").unwrap().handle();
    assert!(first.covers(claim.into()));
    let all = crypto.drive(dsig::verify_all(&doc).unwrap()).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(dsig::Verification::is_valid));
    assert!(crypto.hashes.is_empty());
}

#[test]
fn late_source_errors_are_not_successful_eof() {
    let mut crypto = Crypto::new(KEY);
    let doc = document(PAYLOAD).unwrap();
    let signature = crypto.drive(dsig::sign(&doc, options()).unwrap()).unwrap();
    let metadata = signature.to_xml();
    let compiled = SignatureForStreaming::compile(document(&metadata).unwrap()).unwrap();
    let signed = signed_xml(&mut crypto, 2);
    let before = crypto.calls.get();
    for xml in [PAYLOAD, &metadata, &signed] {
        assert_io(
            &{
                let load_options: &DocumentLoadOptions = &document_options();
                Document::parse_with_options(
                    stream::adapters::IoEventReader::from_reader_with_options(
                        ShortReader::failing(xml.as_bytes()),
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .unwrap_err(),
        );
    }
    assert_eq!(crypto.calls.get(), before);
    assert_io(
        &dsig::sign_reader(
            stream::adapters::IoEventReader::from_reader_with_options(
                ShortReader::failing(PAYLOAD.as_bytes()),
                &reader_options(),
            ),
            &options(),
            &mut |r| crypto.answer(r),
            &memory(),
        )
        .unwrap_err(),
    );
    assert!(crypto.starts > 0);
    assert_eq!(crypto.finishes, 0);
    crypto.hashes.clear();
    assert_io(
        &compiled
            .verify_reader(
                stream::adapters::IoEventReader::from_reader_with_options(
                    ShortReader::failing(PAYLOAD.as_bytes()),
                    &reader_options(),
                ),
                &mut |r| crypto.answer(r),
                &memory(),
            )
            .unwrap_err(),
    );
    crypto.hashes.clear();
}

#[test]
fn malformed_trailing_encoding_and_dtd_errors_never_return_coverage() {
    let mut crypto = Crypto::new(KEY);
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    let mut truncated = utf16(PAYLOAD);
    truncated.pop();
    for bytes in [
        b"<root><claim xml:id='claim'>unfinished".to_vec(),
        format!("{PAYLOAD}<extra/>").into_bytes(),
        [PAYLOAD.as_bytes(), &[0xf0]].concat(),
        format!("<!DOCTYPE root SYSTEM 'file:///unavailable-dsig-reader.dtd'>{PAYLOAD}")
            .into_bytes(),
        truncated,
    ] {
        assert!(
            {
                let load_options: &DocumentLoadOptions = &document_options();
                Document::parse_with_options(
                    IoEventReader::from_reader_with_options(
                        ShortReader::new(&bytes),
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .is_err()
        );
        assert!(
            dsig::sign_reader(
                stream::adapters::IoEventReader::from_reader_with_options(
                    ShortReader::new(&bytes),
                    &reader_options()
                ),
                &options(),
                &mut |r| crypto.answer(r),
                &memory(),
            )
            .is_err()
        );
        crypto.hashes.clear();
        assert!(
            compiled
                .verify_reader(
                    stream::adapters::IoEventReader::from_reader_with_options(
                        ShortReader::new(&bytes),
                        &reader_options()
                    ),
                    &mut |r| crypto.answer(r),
                    &memory(),
                )
                .is_err()
        );
        crypto.hashes.clear();
    }
    for xml in [signed_xml(&mut crypto, 1), signature.to_xml()] {
        let malformed = format!("{xml}<extra/>");
        assert!(
            {
                let load_options: &DocumentLoadOptions = &document_options();
                Document::parse_with_options(
                    IoEventReader::from_reader_with_options(
                        ShortReader::new(malformed.as_bytes()),
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .is_err()
        );
    }
}

#[test]
fn configured_limits_and_tampering_are_enforced() {
    let mut crypto = Crypto::new(KEY);
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    let reader = reader_options().with_max_document_size(8);
    assert!(
        compiled
            .verify_reader(
                stream::adapters::IoEventReader::from_reader_with_options(
                    PAYLOAD.as_bytes(),
                    &reader
                ),
                &mut |r| crypto.answer(r),
                &memory(),
            )
            .is_err()
    );
    crypto.hashes.clear();
    assert!(
        dsig::sign_reader(
            stream::adapters::IoEventReader::from_reader_with_options(PAYLOAD.as_bytes(), &reader),
            &options(),
            &mut |r| crypto.answer(r),
            &memory(),
        )
        .is_err()
    );
    crypto.hashes.clear();
    let changed = PAYLOAD.replace("hello", "tampered");
    let verdict = compiled
        .verify_reader(
            stream::adapters::IoEventReader::from_reader_with_options(
                changed.as_bytes(),
                &reader_options(),
            ),
            &mut |r| crypto.answer(r),
            &memory(),
        )
        .unwrap();
    assert!(!verdict.is_valid());
    assert!(verdict.signature_valid());
    assert_eq!(verdict.references(), []);
}

#[test]
fn utf16_files_sign_verify_compile_and_never_change_input() {
    let mut crypto = Crypto::new(KEY);
    let payload = PAYLOAD.replace("hello", &"hé😀".repeat(5000));
    let file = Input::new(utf16(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>{payload}"
    )));
    let doc = {
        let load_options: &DocumentLoadOptions = &document_options();
        stream::adapters::IoEventReader::from_file_with_options(
            &file.path,
            load_options.document_options().reader_options(),
        )
        .and_then(|reader| Document::parse_with_options(reader, load_options, None))
    }
    .unwrap();
    let signature = crypto.drive(dsig::sign(&doc, options()).unwrap()).unwrap();
    let streaming = dsig::sign_reader(
        stream::adapters::IoEventReader::from_file_with_options(&file.path, &reader_options())
            .unwrap(),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    assert_eq!(signature.to_xml(), streaming.to_xml());
    let signature_file = Input::new(utf16(&signature.to_xml()));
    let compiled = SignatureForStreaming::compile(
        {
            let load_options: &DocumentLoadOptions = &document_options();
            stream::adapters::IoEventReader::from_file_with_options(
                &signature_file.path,
                load_options.document_options().reader_options(),
            )
            .and_then(|reader| Document::parse_with_options(reader, load_options, None))
        }
        .unwrap(),
    )
    .unwrap();
    assert!(
        compiled
            .verify_reader(
                stream::adapters::IoEventReader::from_file_with_options(
                    &file.path,
                    &reader_options()
                )
                .unwrap(),
                &mut |r| crypto.answer(r),
                &memory(),
            )
            .unwrap()
            .is_valid()
    );
    assert!(
        compiled
            .verify_reader(events(&payload), &mut |r| crypto.answer(r), &memory())
            .unwrap()
            .is_valid()
    );
    let signed = Input::new(utf16(
        &payload.replace("</root>", &format!("{}</root>", signature.to_xml())),
    ));
    let doc = {
        let load_options: &DocumentLoadOptions = &document_options();
        stream::adapters::IoEventReader::from_file_with_options(
            &signed.path,
            load_options.document_options().reader_options(),
        )
        .and_then(|reader| Document::parse_with_options(reader, load_options, None))
    }
    .unwrap();
    let first = crypto.drive(dsig::verify_first(&doc).unwrap()).unwrap();
    let claim = doc.element_by_id("claim").unwrap().handle();
    assert!(first.covers(claim.into()));
    let all = crypto.drive(dsig::verify_all(&doc).unwrap()).unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].is_valid());
    let reader = reader_options().with_max_document_size(file.bytes.len() - 1);
    assert!(
        compiled
            .verify_reader(
                stream::adapters::IoEventReader::from_file_with_options(&file.path, &reader)
                    .unwrap(),
                &mut |r| crypto.answer(r),
                &memory(),
            )
            .is_err()
    );
    crypto.hashes.clear();
    for file in [&file, &signature_file, &signed] {
        file.unchanged();
    }
    assert!(crypto.hashes.is_empty());
}

#[test]
fn byte_chunk_boundaries_and_truncated_encodings_remain_errors() {
    let mut crypto = Crypto::new(KEY);
    let payload = PAYLOAD.replace("hello", "hé😀");
    let encoded = utf16(&payload);
    let mem = memory();
    let mut signer = dsig::sign_bytes(options(), &mem).unwrap();
    for byte in &encoded {
        crypto.drive(signer.push([*byte]).unwrap()).unwrap();
    }
    let signature = crypto.drive(signer.finish().unwrap()).unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    let mut verifier = crypto.drive(compiled.verify_bytes(&mem).unwrap()).unwrap();
    for bytes in encoded.chunks(3) {
        crypto.drive(verifier.push(bytes).unwrap()).unwrap();
    }
    assert!(crypto.drive(verifier.finish().unwrap()).unwrap().is_valid());
    let mut trailing = encoded.clone();
    trailing.extend_from_slice(&[b'<', 0]);
    let mut bad_utf8 = PAYLOAD.as_bytes().to_vec();
    bad_utf8.push(0xf0);
    for bytes in [
        encoded[..encoded.len() - 1].to_vec(),
        trailing,
        bad_utf8,
        format!("{PAYLOAD}<extra/>").into_bytes(),
    ] {
        let file = Input::new(bytes);
        assert!(
            compiled
                .verify_reader(
                    stream::adapters::IoEventReader::from_file_with_options(
                        &file.path,
                        &reader_options()
                    )
                    .unwrap(),
                    &mut |r| crypto.answer(r),
                    &mem,
                )
                .is_err()
        );
        crypto.hashes.clear();
        assert!(
            dsig::sign_reader(
                stream::adapters::IoEventReader::from_file_with_options(
                    &file.path,
                    &reader_options()
                )
                .unwrap(),
                &options(),
                &mut |r| crypto.answer(r),
                &mem,
            )
            .is_err()
        );
        crypto.hashes.clear();
        file.unchanged();
    }
    assert!(crypto.hashes.is_empty());
}
