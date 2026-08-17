//! Whole-stream assertions for the reader's two under-asserted execution modes.
//!
//! Both halves of this file exist because a test that checks a stream *contains* something can only
//! fail when an event goes missing. It cannot fail when an event is invented, duplicated, reordered,
//! or nested wrongly — which is exactly the failure mode both of these modes have.
//!
//! **Recovery.** `recover` is a user-selectable mode over the whole parser, and it is the mode that
//! runs on input nobody vouches for. Strict mode is pinned by the W3C xmlconf corpus and a libxml2
//! differential; recovery had a property test asserting only that it terminates, and one unit test
//! using `contains` on the event vector. Neither can see a salvaged document come out mis-nested.
//! [`malformed_input_recovers_to_exactly_this_event_stream`] asserts the complete ordered sequence.
//!
//! **Chunk-size independence.** A document delivered in one buffer and the same document delivered
//! one byte at a time must produce the same events; anything else is a parser-state bug at a buffer
//! boundary. That relation was tested well, but only over hard-coded documents and only over the
//! concatenated *text*. [`generated_documents_parse_identically_at_every_chunk_size`] runs it over
//! generated documents and over the whole event stream.

#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "integration tests for reader execution modes"
)]

use crate::support::events::{Ev, read_all};
#[cfg(feature = "std")]
use crate::support::recording::{byte_events, io_events, string_events};
#[cfg(feature = "std")]
use std::io::{self, Read};

use exemel::model::XmlName;
use exemel::model::{EventKind as XmlEvent, QName, XmlEvent as Event};
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::{stream::ReaderOptions, stream::adapters::StringEventReader};

/// One event, rendered so that ordering, nesting and content are all visible in the comparison.
///
/// Names are rendered with their prefix as written rather than resolved, because in recovery mode
/// the prefix may have no binding and the point is to see what the parser actually emitted.
fn render(ev: &Event<'_, '_>) -> String {
    let display = |name: XmlName<'_>| {
        QName {
            prefix: name.prefix,
            local: name.local,
        }
        .to_string()
    };
    match ev.kind() {
        XmlEvent::StartDocument { .. } => "start-doc".to_owned(),
        XmlEvent::EndDocument => "end-doc".to_owned(),
        XmlEvent::StartElement {
            name,
            attributes,
            empty,
            ..
        } => {
            let mut attrs: Vec<String> = attributes
                .iter()
                .map(|a| format!("{}={:?}", display(a.name), a.value))
                .collect();
            attrs.sort();
            format!(
                "{}<{}{}{}>",
                if empty { "empty " } else { "" },
                display(name),
                if attrs.is_empty() { "" } else { " " },
                attrs.join(" ")
            )
        }
        XmlEvent::EndElement { name, .. } => {
            format!("</{}>", display(name))
        }
        XmlEvent::Text(t) => format!("text {t:?}"),
        XmlEvent::CData(t) => format!("cdata {t:?}"),
        XmlEvent::Comment(t) => format!("comment {t:?}"),
        XmlEvent::ProcessingInstruction { target, data } => {
            format!("pi {target:?} {data:?}")
        }
        XmlEvent::Doctype(d) => format!("doctype {:?}", d.name.as_str()),
        XmlEvent::EntityReference(name) => format!("entity {name:?}"),
    }
}

fn events(xml: &str, options: ReaderOptions) -> Result<Vec<String>, String> {
    let mut reader = StringEventReader::from_str_with_options(xml, &options);
    let mut out = Vec::new();
    while let Some(ev) = reader.next_event() {
        match ev {
            Ok(ev) => out.push(render(&ev)),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(out)
}

/// The complete event stream recovery produces for a set of specific malformed documents.
///
/// Each case is a distinct recovery decision, and the expectation states the decision in full: not
/// merely that something was salvaged, but which elements were closed, in what order, with what
/// content, and with nothing invented in between. Written as `assert_eq!` on the whole sequence, so
/// a recovery change that drops a well-formed element, synthesizes an end tag at the wrong depth,
/// or emits text out of order fails here rather than passing a `contains` check.
#[test]
fn coalesced_recovery_flushes_text_before_closing_unfinished_elements() {
    let options = ReaderOptions::default()
        .with_recover(true)
        .with_coalesce_character_data(true);
    for (body, text) in [
        ("text", "text"),
        ("<![CDATA[text]]>", "text"),
        ("<![CDATA[]]>", ""),
    ] {
        let xml = format!("<r><a>{body}");
        assert_eq!(
            events(&xml, options).unwrap(),
            [
                "start-doc".to_string(),
                "<r>".into(),
                "<a>".into(),
                format!("text {text:?}"),
                "</a>".into(),
                "</r>".into(),
                "end-doc".into(),
            ]
        );
        assert!(events(&xml, options.with_recover(false)).is_err());
    }
    let error = events("<r>long", options.with_max_text_len(2)).unwrap_err();
    assert!(error.contains("text length limit exceeded"), "{error}");
}

#[test]
fn malformed_input_recovers_to_exactly_this_event_stream() {
    let opts = ReaderOptions::default().with_recover(true);

    // Empty input: a document with no element at all, rather than an error.
    assert_eq!(events("", opts).unwrap(), vec!["start-doc", "end-doc"]);

    // Unclosed elements at EOF are closed innermost-first, and nothing else is added.
    assert_eq!(
        events("<r><a>", opts).unwrap(),
        vec!["start-doc", "<r>", "<a>", "</a>", "</r>", "end-doc"]
    );

    // Text inside unclosed elements survives, in position, before the synthesized end tags.
    assert_eq!(
        events("<r>one<a>two", opts).unwrap(),
        vec![
            "start-doc",
            "<r>",
            "text \"one\"",
            "<a>",
            "text \"two\"",
            "</a>",
            "</r>",
            "end-doc"
        ]
    );

    // A stray end tag with nothing open is dropped, and content after the document element is
    // still parsed rather than the stream being abandoned at the first fault.
    assert_eq!(
        events("<r><a><b/></r><c/></z>", opts).unwrap(),
        vec![
            "start-doc",
            "<r>",
            "<a>",
            "empty <b>",
            "</b>",
            "</a>",
            "</r>",
            "empty <c>",
            "</c>",
            "end-doc"
        ]
    );

    // A mismatched end tag naming an element that is not open is dropped, which leaves `a` open --
    // so `c` is parsed as a *child* of `a` rather than as its sibling, and `a` is closed by the
    // synthesized end tag at `</r>`. This is the same choice libxml2's recovery makes, and it is
    // pinned here because it is precisely what a `contains` assertion cannot see: every event a
    // reader might expect is present, and only the nesting differs.
    assert_eq!(
        events("<r><a>x</b><c>y</c></r>", opts).unwrap(),
        vec![
            "start-doc",
            "<r>",
            "<a>",
            "text \"x\"",
            "<c>",
            "text \"y\"",
            "</c>",
            "</a>",
            "</r>",
            "end-doc"
        ]
    );

    // Attribute salvage: an unquoted value is taken to the next delimiter, a valueless attribute
    // becomes the empty string, a duplicate is dropped rather than overwriting, and a name that
    // cannot be an XML name is discarded -- while the well-formed attributes around them survive.
    assert_eq!(
        events(r#"<r a=one b c="two" a="dup" ok="yes"/>"#, opts).unwrap(),
        vec![
            "start-doc",
            r#"empty <r a="one" b="" c="two" ok="yes">"#,
            "</r>",
            "end-doc"
        ]
    );

    // A bogus markup declaration is skipped without consuming the element that follows it.
    assert_eq!(
        events("<!bogus><r/>", opts).unwrap(),
        vec!["start-doc", "empty <r>", "</r>", "end-doc"]
    );
}

/// Recovery must never invent an element that was not in the input, and must never lose one that
/// was well-formed. Stated as a relation between recovery and strict mode: for input that is
/// already well-formed, the two modes must agree event for event -- recovery is a superset of
/// strict behaviour, not a different parser.
#[test]
fn agrees_with_strict_mode_on_well_formed_input() {
    let strict = ReaderOptions::default();
    let lenient = ReaderOptions::default().with_recover(true);

    for xml in [
        "<r/>",
        "<r>text</r>",
        "<r a=\"1\" b=\"2\"><a/><b>x</b></r>",
        "<r><!--c--><?pi d?><![CDATA[<raw>]]>t</r>",
        "<r xmlns:p=\"urn:x\"><p:a p:b=\"v\"/></r>",
        "<!DOCTYPE r><r>&amp;&lt;</r>",
    ] {
        let strict_events = events(xml, strict).unwrap();
        assert_eq!(
            events(xml, lenient).unwrap(),
            strict_events,
            "recovery changed the parse of well-formed input {xml:?}"
        );
    }
}

/// A source that hands out at most `chunk` bytes per `read`, so the parser sees buffer boundaries
/// wherever we choose to put them.
#[cfg(feature = "std")]
struct ChunkedSource {
    data: Vec<u8>,
    pos: usize,
    chunk: usize,
}

#[cfg(feature = "std")]
impl Read for ChunkedSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.chunk.min(buf.len()).min(self.data.len() - self.pos);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// The whole event stream a chunked read produces, rendered as for [`events`].
#[cfg(feature = "std")]
fn streamed_events(xml: &str, chunk: usize) -> Result<Vec<String>, String> {
    let mut reader = IoEventReader::from_reader(ChunkedSource {
        data: xml.as_bytes().to_vec(),
        pos: 0,
        chunk,
    });
    let mut out = Vec::new();
    while let Some(ev) = reader.next_event() {
        match ev {
            Ok(ev) => out.push(render(&ev)),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(out)
}

/// Chunk-size independence over *generated* documents and over the *whole* event stream.
///
/// The existing chunk-split tests are a good metamorphic relation applied to a small fixed set of
/// documents and compared only on concatenated text. A boundary bug in any construct outside that
/// set -- or one that reorders or duplicates events without changing the text -- is invisible to
/// them. This generates documents instead, and compares the rendered event sequence.
#[test]
#[cfg(feature = "std")]
fn generated_documents_parse_identically_at_every_chunk_size() {
    for seed in 0..64_u64 {
        let xml = exemel_test_corpus::generate::xml_document(&seed.to_le_bytes());
        let whole = streamed_events(&xml, xml.len().max(1));
        // Every chunk size up to a bound that still crosses every construct in the document,
        // plus the sizes most likely to land mid-token.
        for chunk in 1..=32.min(xml.len().max(1)) {
            assert_eq!(
                streamed_events(&xml, chunk),
                whole,
                "seed {seed}: chunk size {chunk} changed the event stream"
            );
        }
    }
}

/// The `Char` production is enforced by a watermark scan over newly-arrived input, and the
/// watermark is rebased when the reader compacts its buffer. Get that rebase wrong and the scan
/// silently stops running for the rest of the document -- so a well-formedness control that is
/// present at large chunk sizes is absent at small ones.
///
/// This is not hypothetical. Removing the rebase from `Parser::compact` leaves the entire reader
/// suite green, yet makes a document containing U+0008 parse cleanly at chunk sizes 1 and 3 while
/// still being rejected at 8 and above. The chunk-split tests missed it because the relation was
/// only ever applied to documents small enough that compaction never fires: the threshold is
/// 16 KiB, and every fixed document in the suite is a few hundred bytes.
///
/// The padding below therefore has to be large enough to force at least one compaction, and the
/// illegal characters have to sit in constructs whose content is not separately validated --
/// comments, PIs and CDATA -- so that this scan is the only thing that can reject them.
#[test]
#[cfg(feature = "std")]
fn illegal_characters_are_rejected_after_the_reader_compacts_its_buffer() {
    // Just past `COMPACT_THRESHOLD` (16 KiB), which is what makes the reader compact at all.
    let pad = "a".repeat(20_000);
    let bad = '\u{8}';

    for (what, xml) in [
        ("a comment", format!("<r>{pad}<!--{bad}--></r>")),
        (
            "a processing instruction",
            format!("<r>{pad}<?pi {bad}?></r>"),
        ),
        ("a CDATA section", format!("<r>{pad}<![CDATA[{bad}]]></r>")),
        (
            "an attribute value",
            format!("<r>{pad}<e a=\"{bad}\"/></r>"),
        ),
        ("text", format!("<r>{pad}{bad}</r>")),
    ] {
        for chunk in [1, 7, 64, 65_536] {
            let outcome = streamed_events(&xml, chunk);
            assert!(
                outcome.is_err(),
                "an illegal character in {what} was accepted at chunk size {chunk}; the \
                 `Char` check must survive buffer compaction"
            );
        }
    }
}

#[test]
fn malformed_boundaries_and_attributes_are_salvaged() {
    let opts = ReaderOptions::default().with_recover(true);
    assert_eq!(read_all("", opts).unwrap(), vec![Ev::StartDoc, Ev::EndDoc]);
    assert!(
        read_all("<r><a>", opts)
            .unwrap()
            .contains(&Ev::End("r".into()))
    );
    assert!(read_all("<!bogus><r/></junk>", opts).is_ok());

    let evs = read_all("<r><a><b/></r><c/></z>", opts).unwrap();
    assert!(evs.contains(&Ev::Start {
        name: "c".into(),
        ns: None,
        attrs: vec![],
        empty: true,
    }));
    assert!(evs.contains(&Ev::End("a".into())));

    let evs = read_all(r#"<r / junk :bad="x" a=one b a="two" ok="yes"/>"#, opts).unwrap();
    let attrs = evs
        .iter()
        .find_map(|ev| match ev {
            Ev::Start { name, attrs, .. } if name == "r" => Some(attrs),
            _ => None,
        })
        .unwrap();
    assert!(attrs.iter().any(|(n, _, v)| n == "a" && v == "one"));
    assert!(attrs.iter().any(|(n, _, v)| n == "b" && v.is_empty()));
    assert!(attrs.iter().any(|(n, _, v)| n == "ok" && v == "yes"));

    let evs = read_all(r#"<r 1bad="drop" ok="yes"></z></r>"#, opts).unwrap();
    assert!(evs.iter().any(|ev| matches!(ev, Ev::Start { attrs, .. } if attrs.iter().any(|(n, _, v)| n == "ok" && v == "yes"))));
}

#[cfg(feature = "std")]
#[test]
fn skip_routes_keep_rollback_state() {
    for prefix in ["<r></stray>", "<r><!unknown>"] {
        let xml = format!("{prefix}</r>");
        let options = ReaderOptions::default().with_recover(true);
        let expected = string_events(&xml, options).unwrap();
        assert_eq!(expected, ["start r", "end r", "done"]);
        for split in [prefix.len(), prefix.len() + 1, xml.len()] {
            let chunks = [&xml.as_bytes()[..split], &xml.as_bytes()[split..]];
            assert_eq!(byte_events(&chunks, options).unwrap(), expected);
            assert_eq!(io_events(&chunks, options).unwrap(), expected);
            byte_events(&chunks, ReaderOptions::default()).unwrap_err();
            io_events(&chunks, ReaderOptions::default()).unwrap_err();
        }
        string_events(&xml, ReaderOptions::default()).unwrap_err();
    }
}
