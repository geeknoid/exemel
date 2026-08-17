use std::hint::black_box;

use exemel::dom::{Document, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use serde_json::json;

use crate::alloc;
use crate::support::corpus::{self, Shape};

use super::work;

fn record<N>(
    shape: &str,
    xml: &str,
    representation: &str,
    expected: u64,
    build: impl FnOnce() -> N,
    project: impl FnOnce(&N) -> u64,
) {
    let (retained, stats) = alloc::measure(|| {
        let document = build();
        let retained = alloc::snapshot().live;
        assert_eq!(project(black_box(&document)), expected);
        drop(document);
        retained
    });
    assert_eq!(stats.live, 0, "all measured trees must be released");
    println!(
        "{}",
        json!({
            "scenario": "retained_tree", "shape": shape, "input_bytes": xml.len(),
            "representation": representation, "retained_bytes": retained,
            "peak_bytes": stats.peak, "allocated_bytes": stats.total,
            "allocations": stats.allocations, "after_drop_bytes": stats.live,
            "oracle": "pass", "projection": expected,
            "boundary": "process-global parser warmup, input and independent roxmltree projection excluded; retained snapshot immediately after loading; peak/allocations include construction, projection and destruction; converted pair retains both trees"
        })
    );
}

fn sample(shape: &str, xml: &str) {
    let expected = work::build_tree_roxmltree(xml);
    record(
        shape,
        xml,
        "mutable",
        expected,
        || Document::parse(StringEventReader::from_str(black_box(xml))).unwrap(),
        work::navigate_exemel,
    );
    record(
        shape,
        xml,
        "read-only",
        expected,
        || ReadOnlyDocument::parse(StringEventReader::from_str(black_box(xml))).unwrap(),
        work::navigate_read_only,
    );
    record(
        shape,
        xml,
        "converted-pair",
        expected,
        || {
            let source = Document::parse(StringEventReader::from_str(black_box(xml))).unwrap();
            let converted = ReadOnlyDocument::from_document(&source).unwrap();
            (source, converted)
        },
        |(source, converted)| {
            assert_eq!(work::navigate_exemel(source), expected);
            work::navigate_read_only(converted)
        },
    );
}

pub(super) fn run() {
    let warmup = Document::parse(StringEventReader::from_str("<warmup/>")).unwrap();
    drop(ReadOnlyDocument::from_document(&warmup).unwrap());
    drop(warmup);
    for shape in Shape::ALL {
        sample(shape.name(), &corpus::default_document(shape));
    }
    let tiny = "<r a=\"1\"><v>text</v></r>";
    assert_eq!(tiny.len(), 24);
    sample("tiny24", tiny);
}
