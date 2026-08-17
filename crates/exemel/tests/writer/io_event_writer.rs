//! `IoEventWriter` delivery to `std::io::Write` destinations and files: partial writes, retries,
//! and failures.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use crate::owned_events::event_fixture;
use core::mem;
use std::fs;

use crate::support::{
    INPUT, OUTPUT, TrackingMemory, chunks, destination, fragments, memory, options, same_error,
    utf16,
};
use bytesbuf::mem::GlobalPool;
use core::ptr;
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::{BytesWriter, IoEventReader, IoEventWriter, StringEventReader};
use exemel::stream::{OutputEncoding, WriterOptions};
use exemel::{Error, ErrorCategory};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::error::Error as _;
use std::io::{self, Write};
use std::iter;
use std::num::{NonZero, NonZeroUsize};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;

#[derive(Debug, Default)]
struct CountingDestination {
    bytes: Vec<u8>,
    writes: usize,
    flushes: usize,
    interrupt: bool,
    fail_after: Option<usize>,
    zero: bool,
    flush_failure: bool,
    written: Rc<Cell<usize>>,
}

impl Write for CountingDestination {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writes += 1;
        if mem::take(&mut self.interrupt) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if let Some(limit) = self.fail_after
            && self.bytes.len() >= limit
        {
            return if self.zero {
                Ok(0)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "destination write failed",
                ))
            };
        }
        let count = buf.len().min(2);
        self.bytes.extend_from_slice(&buf[..count]);
        self.written.set(self.bytes.len());
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        if self.flush_failure {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "destination flush failed",
            ))
        } else {
            Ok(())
        }
    }
}

fn assert_io(error: &Error, kind: io::ErrorKind, phase: &str) {
    assert_eq!(error.io_error_kind(), Some(kind));
    let native = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(native.kind(), kind);
    assert!(error.context().unwrap().contains(phase));
}

#[test]
fn reportable_recovery_keeps_unfinished_and_failed_writers() {
    let memory = GlobalPool::new();
    let writer = IoEventWriter::new(Vec::new(), &memory);
    let error = writer.into_inner_reportable().unwrap_err();
    assert!(error.source().is_none());
    assert!(error.to_string().contains("did not finish"));
    let mut writer = error.into_writer();
    writer.document(XmlName::new("r"), |_| Ok(())).unwrap();
    writer.finish().unwrap();
    assert_eq!(
        writer.into_inner_reportable().unwrap(),
        b"<?xml version=\"1.0\"?><r></r>"
    );

    let failed = Rc::new(Cell::new(true));
    let destination = RetryDestination {
        fail_flush: Rc::clone(&failed),
        ..RetryDestination::default()
    };
    let mut writer = IoEventWriter::new(destination, &memory);
    writer.document(XmlName::new("r"), |_| Ok(())).unwrap();
    let original = writer.finish().unwrap_err();
    let error = writer.into_inner_reportable().unwrap_err();
    assert_eq!(error.error(), &original);
    assert_eq!(error.to_string(), original.to_string());
    let cause = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(cause.kind(), io::ErrorKind::TimedOut);
    assert_eq!(cause.to_string(), "retry flush");
    assert!(cause.source().is_none());
    failed.set(false);
    let mut writer = error.into_writer();
    writer.finish().unwrap();
    assert_eq!(
        writer.into_inner_reportable().unwrap().bytes,
        b"<?xml version=\"1.0\"?><r></r>",
    );
}

#[test]
fn pushes_write_full_chunks_and_flush_or_finish_writes_each_tail_once() {
    let memory = memory();
    let destination = CountingDestination::default();
    let written = Rc::clone(&destination.written);
    let options = chunks(8).with_fragments(true).with_write_declaration(false);
    let mut writer = IoEventWriter::with_options(destination, options, &memory);
    writer.push(&XmlEvent::text("abc")).unwrap();
    assert_eq!(written.get(), 0);
    writer.push(&XmlEvent::text("defgh")).unwrap();
    assert_eq!(written.get(), 8);
    writer.push(&XmlEvent::text("ij")).unwrap();
    assert_eq!(written.get(), 8);
    writer.flush().unwrap();
    assert_eq!(written.get(), 10);
    writer.push(&XmlEvent::text("k")).unwrap();
    assert_eq!(written.get(), 10);
    writer.finish().unwrap();
    writer.finish().unwrap();
    let destination = writer.into_inner().unwrap();
    assert_eq!(destination.bytes, b"abcdefghijk");
    assert_eq!(destination.flushes, 2);
}

#[test]
fn overreported_write_lengths_fail_once_and_keep_the_original_io_cause() {
    struct OverreportingDestination;

    impl Write for OverreportingDestination {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len() + 1)
        }

        fn flush(&mut self) -> io::Result<()> {
            panic!("a failed destination must not be flushed")
        }
    }

    let memory = memory();
    let mut writer = IoEventWriter::with_options(OverreportingDestination, fragments(), &memory);
    writer.push(&XmlEvent::text("value")).unwrap();
    let error = writer.flush().unwrap_err();
    assert_io(&error, io::ErrorKind::InvalidData, "writing");
    assert!(
        error
            .source()
            .unwrap()
            .to_string()
            .contains("acknowledged more bytes than supplied")
    );
    assert_eq!(writer.failure(), Some(&error));
    assert_eq!(writer.push(&XmlEvent::text("later")).unwrap_err(), error);
    assert_eq!(writer.finish().unwrap_err(), error);
}

#[test]
fn io_retries_write_directly_from_supplied_segmented_memory() {
    #[derive(Debug)]
    struct Inspect<'a> {
        memory: &'a TrackingMemory,
        bytes: Vec<u8>,
        failed: bool,
    }
    impl Write for Inspect<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let start = buf.as_ptr() as usize;
            let ranges = self.memory.ranges.lock().unwrap();
            let (_, end) = ranges.range(..=start).next_back().unwrap();
            assert!(start + buf.len() <= *end);
            if !self.failed && self.bytes.len() >= 4 {
                self.failed = true;
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let count = buf.len().min(2);
            self.bytes.extend_from_slice(&buf[..count]);
            Ok(count)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let memory = TrackingMemory {
        inner: memory(),
        ranges: Mutex::new(BTreeMap::new()),
    };
    let destination = Inspect {
        memory: &memory,
        bytes: Vec::new(),
        failed: false,
    };
    event_fixture!(events, INPUT);
    let mut writer = IoEventWriter::with_options(destination, chunks(7), &memory);
    for event in &events {
        if let Err(error) = writer.push(event) {
            assert_eq!(error.io_error_kind(), Some(io::ErrorKind::WouldBlock));
            writer.flush().unwrap();
        }
    }
    writer.finish().unwrap();
    let destination = writer.into_inner().unwrap();
    assert!(destination.failed);
    assert_eq!(destination.bytes, OUTPUT.as_bytes());
}

#[test]
fn short_interrupted_writes_drain_all_segments_and_return_owned_or_borrowed_writer() {
    let memory = memory();
    event_fixture!(events, INPUT);
    let destination = CountingDestination {
        interrupt: true,
        ..CountingDestination::default()
    };
    let mut writer: IoEventWriter<'_, CountingDestination> =
        IoEventWriter::new(destination, &memory);
    writer.push_many(&events).unwrap();
    assert!(writer.failure().is_none());
    writer.finish().unwrap();
    let mut destination = writer.into_inner().unwrap();
    assert_eq!(destination.bytes, OUTPUT.as_bytes());
    assert_eq!(destination.flushes, 1);
    assert!(destination.writes > 2);

    let mut writer = IoEventWriter::with_options(&mut destination, chunks(1), &memory);
    writer.push_many(events).unwrap();
    writer.finish().unwrap();
    let returned: &mut CountingDestination = writer.into_inner().unwrap();
    assert_eq!(returned.bytes, OUTPUT.repeat(2).as_bytes());
    assert_eq!(returned.flushes, 2);
}

#[test]
fn sink_failure_blocks_new_events_and_batches_stop_immediately() {
    let memory = memory();
    event_fixture!(events, INPUT);
    for zero in [false, true] {
        let mut destination = CountingDestination {
            fail_after: Some(2),
            zero,
            ..CountingDestination::default()
        };
        let calls = Cell::new(0);
        let expected = {
            let mut writer = IoEventWriter::with_options(&mut destination, chunks(7), &memory);
            let error = writer
                .push_many(events.iter().inspect(|_| calls.set(calls.get() + 1)))
                .unwrap_err();
            let kind = if zero {
                io::ErrorKind::WriteZero
            } else {
                io::ErrorKind::BrokenPipe
            };
            assert_io(&error, kind, "writing");
            assert_eq!(calls.get(), 1);
            same_error(writer.failure().unwrap(), &error);
            assert!(ptr::eq(
                writer.failure().unwrap().source().unwrap(),
                error.source().unwrap()
            ));
            same_error(
                &writer
                    .push(&XmlEvent::new(EventKind::EndDocument))
                    .unwrap_err(),
                &error,
            );
            same_error(
                &writer
                    .push_many(events.iter().inspect(|_| calls.set(calls.get() + 1)))
                    .unwrap_err(),
                &error,
            );
            assert_eq!(
                writer.finish().unwrap_err().category(),
                ErrorCategory::InvalidInput
            );
            error
        };
        assert_eq!(calls.get(), 1);
        assert_eq!(destination.bytes, b"<?");
        assert_eq!(destination.writes, 2);
        assert_eq!(destination.flushes, 0);
        assert_io(
            &expected,
            if zero {
                io::ErrorKind::WriteZero
            } else {
                io::ErrorKind::BrokenPipe
            },
            "writing",
        );
    }
}

#[test]
fn incomplete_xml_failure_and_drop_never_flush_or_complete() {
    let memory = memory();
    event_fixture!(events, "<r>text</r>");
    for end in 0..events.len() {
        let mut destination = CountingDestination::default();
        let mut writer = IoEventWriter::new(&mut destination, &memory);
        writer.push_many(&events[..end]).unwrap();
        writer.finish().unwrap_err();
        assert_eq!(destination.flushes, 0);
    }
    let mut destination = CountingDestination::default();
    let mut writer = IoEventWriter::new(&mut destination, &memory);
    writer.push_many(&events[..3]).unwrap();
    drop(writer);
    assert_eq!(destination.bytes, [] as [u8; 0]);
    assert_eq!(destination.flushes, 0);

    let mut writer = IoEventWriter::new(&mut destination, &memory);
    let error = writer
        .push(&XmlEvent::new(EventKind::EndDocument))
        .unwrap_err();
    same_error(writer.failure().unwrap(), &error);
    same_error(&writer.finish().unwrap_err(), &error);
    assert_eq!(destination.bytes, [] as [u8; 0]);
    assert_eq!(destination.flushes, 0);
}

#[test]
fn flush_failure_preserves_phase_kind_and_source() {
    let memory = memory();
    event_fixture!(events, "<r/>");
    let mut destination = CountingDestination {
        flush_failure: true,
        ..CountingDestination::default()
    };
    let mut writer = IoEventWriter::new(&mut destination, &memory);
    writer.push_many(events).unwrap();
    let error = writer.finish().unwrap_err();
    assert_io(&error, io::ErrorKind::PermissionDenied, "flushing");
    assert_eq!(
        error.source().unwrap().to_string(),
        "destination flush failed"
    );
    assert_eq!(destination.flushes, 1);
    assert_eq!(destination.bytes, b"<?xml version=\"1.0\"?><r></r>");
}

#[test]
fn full_chunks_are_written_before_the_next_batch_event_is_requested() {
    let memory = memory();
    event_fixture!(events, INPUT);
    let destination = CountingDestination::default();
    let written = Rc::clone(&destination.written);
    let mut writer = IoEventWriter::with_options(destination, chunks(1), &memory);
    let mut previous = 0;
    writer
        .push_many(events.iter().enumerate().map(|(index, event)| {
            if index > 0 {
                assert!(written.get() > previous);
            }
            previous = written.get();
            event
        }))
        .unwrap();
    assert_eq!(
        {
            writer.finish().unwrap();
            writer.into_inner().unwrap()
        }
        .bytes,
        OUTPUT.as_bytes()
    );
}

#[test]
fn invalid_event_is_validated_before_any_of_its_bytes_are_written() {
    let memory = memory();
    event_fixture!(events, "<r/>");
    let mut destination = CountingDestination::default();
    let written = Rc::clone(&destination.written);
    let mut writer = IoEventWriter::with_options(&mut destination, chunks(1), &memory);
    writer.push_many(&events[..2]).unwrap();
    let before = written.get();
    let invalid_text = format!("{}\0", "valid".repeat(100));
    let invalid = XmlEvent::text(&invalid_text);
    let error = writer.push(&invalid).unwrap_err();
    assert_eq!(written.get(), before);
    same_error(&writer.finish().unwrap_err(), &error);
    assert_eq!(destination.flushes, 0);
}

#[test]
fn shared_pool_supports_simultaneous_operations() {
    let output = {
        let memory = bytesbuf::mem::GlobalPool::new();
        event_fixture!(events, INPUT);
        let mut bytes = BytesWriter::new(&memory);
        let mut string = BytesWriter::new(&memory);
        let mut io = IoEventWriter::new(Vec::new(), &memory);
        for event in &events {
            bytes.push(event).unwrap();
            string.push(event).unwrap();
            io.push(event).unwrap();
        }
        (
            bytes.finish_bytes().unwrap(),
            string.finish_string().unwrap(),
            {
                io.finish().unwrap();
                io.into_inner().unwrap()
            },
        )
    };
    assert_eq!(output.0.to_vec(), OUTPUT.as_bytes());
    assert_eq!(output.1, OUTPUT);
    assert_eq!(output.2, OUTPUT.as_bytes());
}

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
}

#[test]
fn files_create_truncate_copy_utf16_and_check_completion() {
    let memory = memory();
    let fixture = Fixture::new();
    let input = fixture.path.join("input.xml");
    let output = fixture.path.join("output.xml");
    fs::write(&input, "<r>é😀</r>").unwrap();
    for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
        fs::write(
            &output,
            "old output longer than the new document".repeat(20),
        )
        .unwrap();
        let options = chunks(1).with_encoding(encoding).with_write_bom(true);
        let mut writer =
            IoEventWriter::create_file_with_options(&output, options, &memory).unwrap();
        assert_eq!(fs::read(&output).unwrap(), [] as [u8; 0]);
        let mut reader = IoEventReader::from_file(&input).unwrap();
        while let Some(event) = reader.next_event() {
            writer.push(&event.unwrap()).unwrap();
        }
        assert!(writer.failure().is_none());
        writer.finish().unwrap();
        let file: fs::File = writer.into_inner().unwrap();
        assert_eq!(
            file.metadata().unwrap().len(),
            u64::try_from(utf16("<?xml version=\"1.0\"?><r>é😀</r>", encoding).len()).unwrap()
        );
        drop(file);
        assert_eq!(
            fs::read(&output).unwrap(),
            utf16("<?xml version=\"1.0\"?><r>é😀</r>", encoding)
        );
        let mut reader = IoEventReader::from_file(&output).unwrap();
        let mut text = BytesWriter::new(&memory);
        while let Some(event) = reader.next_event() {
            text.push(&event.unwrap()).unwrap();
        }
        assert_eq!(
            text.finish_string().unwrap(),
            "<?xml version=\"1.0\"?><r>é😀</r>"
        );
    }
    event_fixture!(events, "<r>text</r>");
    let mut writer = IoEventWriter::create_file(&output, &memory).unwrap();
    writer.push_many(&events[..3]).unwrap();
    assert_eq!(fs::read(&output).unwrap(), [] as [u8; 0]);
    writer.finish().unwrap_err();
    assert_eq!(fs::read(&output).unwrap(), [] as [u8; 0]);

    let new_file = fixture.path.join("created.xml");
    let mut writer = IoEventWriter::create_file(&new_file, &memory).unwrap();
    writer.push_many(events).unwrap();
    writer.finish().unwrap();
    assert_eq!(
        fs::read(&new_file).unwrap(),
        b"<?xml version=\"1.0\"?><r>text</r>"
    );

    let error =
        IoEventWriter::create_file(fixture.path.join("missing/child.xml"), &memory).unwrap_err();
    assert_io(&error, io::ErrorKind::NotFound, "creating");
}

#[test]
fn xml_errors_are_sticky_and_never_accept_corrected_input() {
    let memory = GlobalPool::new();
    let mut writer = IoEventWriter::with_options(Vec::new(), fragments(), &memory);
    let error = writer.push(&XmlEvent::text("\0")).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(writer.failure(), Some(&error));
    assert_eq!(
        writer.push(&XmlEvent::text("corrected")).unwrap_err(),
        error
    );
    assert_eq!(writer.flush().unwrap_err(), error);
    assert_eq!(writer.finish().unwrap_err(), error);
    let reportable = writer.into_inner_reportable().unwrap_err();
    let debug = format!("{reportable:?}");
    assert!(debug.contains("IoEventWriterIntoInnerError"), "{debug}");
    assert!(debug.contains("error:"), "{debug}");
    assert_eq!(reportable.error(), &error);
    assert_eq!(
        reportable.into_writer().into_inner().unwrap_err().failure(),
        Some(&error)
    );
}

#[derive(Debug, Default)]
struct RetryDestination {
    bytes: Vec<u8>,
    fail_at: Option<usize>,
    repeat_failure: bool,
    zero: bool,
    interrupt: bool,
    fail_flush: Rc<Cell<bool>>,
    flushes: usize,
}

impl Write for RetryDestination {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.fail_at == Some(self.bytes.len()) {
            if self.repeat_failure {
                self.repeat_failure = false;
            } else {
                self.fail_at = None;
            }
            return if self.zero {
                Ok(0)
            } else {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "retry event"))
            };
        }
        let count = buf
            .len()
            .min(7)
            .min(self.fail_at.map_or(usize::MAX, |at| at - self.bytes.len()));
        self.bytes.extend_from_slice(&buf[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        if self.fail_flush.get() {
            Err(io::Error::new(io::ErrorKind::TimedOut, "retry flush"))
        } else {
            Ok(())
        }
    }
}

#[test]
fn partial_writes_resume_exactly_once_across_chunks_slices_encodings_and_bom() {
    let memory = GlobalPool::new();
    for encoding in [
        OutputEncoding::Utf8,
        OutputEncoding::Utf16Le,
        OutputEncoding::Utf16Be,
    ] {
        for limit in [1, 13, 65_536] {
            let (repetitions, offsets): (usize, &[usize]) = if limit == 65_536 {
                (12_000, &[4097, 70_001])
            } else {
                (20, &[0, 1, 3, 17])
            };
            for zero in [false, true] {
                for &fail_at in offsets {
                    let options = fragments()
                        .with_encoding(encoding)
                        .with_write_bom(true)
                        .with_output_chunk_size(NonZeroUsize::new(limit).unwrap());
                    let value = "é😀<&>".repeat(repetitions);
                    let text = XmlEvent::text(&value);
                    let tail = XmlEvent::text("tail");
                    let mut reference = BytesWriter::with_options(options.clone(), &memory);
                    reference.push(&text).unwrap();
                    reference.push(&tail).unwrap();
                    let expected = reference.finish_bytes().unwrap().to_vec();
                    let destination = RetryDestination {
                        fail_at: Some(fail_at),
                        zero,
                        ..RetryDestination::default()
                    };
                    let mut writer = IoEventWriter::with_options(destination, options, &memory);
                    let error = writer.push(&text).unwrap_err();
                    let kind = if zero {
                        io::ErrorKind::WriteZero
                    } else {
                        io::ErrorKind::BrokenPipe
                    };
                    assert_eq!(error.io_error_kind(), Some(kind));
                    assert_eq!(
                        error
                            .source()
                            .unwrap()
                            .downcast_ref::<io::Error>()
                            .unwrap()
                            .kind(),
                        kind
                    );
                    // The failed push accepted the event, but must not accept another.
                    assert_eq!(writer.push(&tail).unwrap_err(), error);
                    let inspected = Cell::new(0);
                    assert!(
                        writer
                            .push_many(iter::once(&tail).inspect(|_| inspected.set(1)))
                            .is_err()
                    );
                    assert_eq!(inspected.get(), 0);
                    writer.flush().unwrap();
                    assert!(writer.failure().is_none());
                    writer.push(&tail).unwrap();
                    writer.finish().unwrap();
                    assert_eq!(writer.into_inner().unwrap().bytes, expected);
                }
            }
        }
    }
}

#[test]
fn finish_and_flush_failures_leave_destination_and_output_available_for_retry() {
    let memory = GlobalPool::new();
    let fail = Rc::new(Cell::new(true));
    let destination = RetryDestination {
        fail_flush: Rc::clone(&fail),
        ..RetryDestination::default()
    };
    let mut writer = IoEventWriter::new(destination, &memory);
    let mut reader = StringEventReader::from_str("<r>é😀</r>");
    while let Some(event) = reader.next_event() {
        writer.push(&event.unwrap()).unwrap();
    }
    let error = writer.finish().unwrap_err();
    assert_eq!(error.io_error_kind(), Some(io::ErrorKind::TimedOut));
    // Checked extraction must return the entire writer, not discard it.
    let mut writer = writer.into_inner().unwrap_err();
    assert_eq!(writer.failure(), Some(&error));
    fail.set(false);
    writer.finish().unwrap();
    writer.finish().unwrap();
    let destination = writer.into_inner().unwrap();
    assert_eq!(
        destination.bytes,
        "<?xml version=\"1.0\"?><r>é😀</r>".as_bytes()
    );
    assert_eq!(destination.flushes, 2);

    let destination = RetryDestination {
        fail_at: Some(1),
        repeat_failure: true,
        ..RetryDestination::default()
    };
    let mut writer = IoEventWriter::with_options(destination, fragments(), &memory);
    writer.push(&XmlEvent::text("pending")).unwrap();
    writer.flush().unwrap_err();
    // Both failed finalization and failed extraction retain the event's suffix.
    assert_eq!(
        writer.finish().unwrap_err().io_error_kind(),
        Some(io::ErrorKind::BrokenPipe)
    );
    let mut writer = writer.into_inner().unwrap_err();
    writer.finish().unwrap();
    assert_eq!(writer.into_inner().unwrap().bytes, b"pending");

    let fail = Rc::new(Cell::new(true));
    let destination = RetryDestination {
        fail_flush: Rc::clone(&fail),
        ..RetryDestination::default()
    };
    let mut writer = IoEventWriter::with_options(destination, fragments(), &memory);
    let event = XmlEvent::text("not yet accepted");
    writer.flush().unwrap_err();
    writer.push(&event).unwrap_err();
    fail.set(false);
    writer.flush().unwrap();
    writer.push(&event).unwrap();
    writer.finish().unwrap();
    assert_eq!(writer.into_inner().unwrap().bytes, b"not yet accepted");
}

#[test]
fn failed_flush_after_completion_requires_a_successful_retry() {
    let memory = GlobalPool::new();
    let fail = Rc::new(Cell::new(false));
    let destination = RetryDestination {
        fail_flush: Rc::clone(&fail),
        ..RetryDestination::default()
    };
    let mut writer = IoEventWriter::with_options(destination, fragments(), &memory);
    writer.finish().unwrap();
    fail.set(true);
    writer.flush().unwrap_err();
    assert!(writer.finish().is_err());
    fail.set(false);
    writer.finish().unwrap();
    let destination = writer.into_inner().unwrap();
    assert_eq!(destination.bytes, [] as [u8; 0]);
    assert_eq!(destination.flushes, 4);
}

#[cfg(feature = "std")]
#[test]
fn completion_validation_is_not_replaced_by_a_pending_write_failure() {
    use exemel::stream::adapters::IoEventWriter;
    use std::cell::Cell;
    use std::io::{self, Write};
    use std::rc::Rc;

    #[derive(Debug)]
    struct Reject(Rc<Cell<usize>>);
    impl Write for Reject {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            self.0.set(self.0.get() + 1);
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            panic!("invalid output must not be flushed")
        }
    }

    let calls = Rc::new(Cell::new(0));
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = IoEventWriter::with_options(
        Reject(Rc::clone(&calls)),
        WriterOptions::default()
            .with_fragments(true)
            .with_output_chunk_size(NonZero::new(1).unwrap()),
        &memory,
    );
    let event = XmlEvent::start_element(XmlName::new("open"));
    assert_eq!(
        writer.push(&event).unwrap_err().io_error_kind(),
        Some(io::ErrorKind::BrokenPipe)
    );
    let error = writer.finish().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(calls.get(), 1);
}

#[test]
fn compact_flat_io_retries_only_the_unwritten_suffix() {
    let memory = memory();
    let destination = destination(2);
    let bytes = Rc::clone(&destination.bytes);
    let fail_at = Rc::clone(&destination.fail_at);
    let mut writer =
        IoEventWriter::with_options(destination, options(1).with_fragments(true), &memory);
    let first = writer
        .push(&XmlEvent::start_element(XmlName::new("r")))
        .unwrap_err();
    assert_eq!(*bytes.borrow(), b"<r");
    assert_eq!(writer.push(&XmlEvent::text("lost")).unwrap_err(), first);
    fail_at.set(usize::MAX);
    writer.flush().unwrap();
    assert!(writer.failure().is_none());
    writer.push(&XmlEvent::text("ok")).unwrap();
    writer
        .push(&XmlEvent::end_element(XmlName::new("r")))
        .unwrap();
    writer.finish().unwrap();
    assert_eq!(
        writer.into_inner().unwrap().bytes.borrow().as_slice(),
        b"<r>ok</r>"
    );
}

/// A synchronous writer that fails its first write, then succeeds.
struct FailFirstSink {
    fail_next: bool,
    data: Vec<u8>,
}

impl Write for FailFirstSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.fail_next {
            self.fail_next = false;
            return Err(io::Error::other("simulated sink failure"));
        }
        self.data.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn flush_retries_drain_of_bytes_pending_after_failed_write() {
    let memory = GlobalPool::new();
    let mut w = IoEventWriter::with_options(
        FailFirstSink {
            fail_next: true,
            data: Vec::new(),
        },
        WriterOptions::default()
            .with_fragments(true)
            .with_indent(None)
            .with_write_declaration(false),
        &memory,
    );
    w.push(&XmlEvent::text("hello")).unwrap();
    assert!(w.flush().is_err());
    w.flush().unwrap();
    w.finish().unwrap();
    assert_eq!(w.into_inner().ok().unwrap().data, b"hello");
}

#[test]
fn writer_preserves_native_write_and_flush_errors() {
    let failing_writer = || {
        crate::io_failure::FailingWrite::new(io::ErrorKind::BrokenPipe, "write failed")
            .with_flush_error(io::ErrorKind::TimedOut, "flush failed")
    };

    let memory = GlobalPool::new();
    let mut writer = IoEventWriter::with_options(
        failing_writer(),
        WriterOptions::default().with_fragments(true),
        &memory,
    );
    writer.push(&XmlEvent::text("hello")).unwrap();
    let error = writer.flush().unwrap_err();
    assert_eq!(error.io_error_kind(), Some(io::ErrorKind::BrokenPipe));

    let mut writer = IoEventWriter::new(failing_writer(), &memory);
    let error = writer.flush().unwrap_err();
    assert_eq!(error.io_error_kind(), Some(io::ErrorKind::TimedOut));
}

#[test]
fn the_sink_facade_also_rejects_unclosed_elements() {
    let memory = GlobalPool::new();
    let mut w = IoEventWriter::new(Vec::new(), &memory);
    let mut events = StringEventReader::from_str("<a><b/></a>");
    for _ in 0..3 {
        let event = events.next_event().unwrap().unwrap();
        w.push(&event).unwrap();
    }
    assert!(w.finish().is_err());
}
