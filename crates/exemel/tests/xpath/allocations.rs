//! Measures real retained intermediate heap storage during `XPath` evaluation.

use core::cell::Cell;

use crate::forwarding_alloc::{AllocPolicy, ForwardingAllocator};
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Context, Value, XPath};

#[path = "../../benches/xpath/string_inputs.rs"]
#[expect(clippy::unwrap_used, reason = "valid benchmark fixtures")]
mod string_inputs;

std::thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

struct TrackingPolicy;

fn record(bytes: isize) {
    let _ = ACTIVE.try_with(|active| {
        if active.get() {
            LIVE.with(|live| {
                let value = live.get().saturating_add(bytes);
                live.set(value);
                PEAK.with(|peak| peak.set(peak.get().max(value)));
            });
        }
    });
}

fn signed(bytes: usize) -> isize {
    isize::try_from(bytes).unwrap_or(isize::MAX)
}

impl AllocPolicy for TrackingPolicy {
    fn on_alloc(&self, size: usize) {
        record(signed(size));
    }

    fn on_dealloc(&self, size: usize) {
        record(-signed(size));
    }

    fn on_realloc(&self, old_size: usize, new_size: usize) {
        record(signed(new_size).saturating_sub(signed(old_size)));
    }
}

#[global_allocator]
static ALLOCATOR: ForwardingAllocator<TrackingPolicy> = ForwardingAllocator(TrackingPolicy);

struct Measuring;

impl Drop for Measuring {
    fn drop(&mut self) {
        ACTIVE.with(|active| active.set(false));
    }
}

// DHAT's process-wide high-water mark can occur during fixture setup. This companion
// to the XPath benchmarks measures only the operation, while its result is still alive.
#[test]
#[ignore = "report only; run with --ignored --nocapture"]
#[expect(clippy::unwrap_used, reason = "valid benchmark inputs")]
fn xpath_string_heap_report() {
    use string_inputs::{distinct_fixture, translation_alphabet, translation_expr};

    fn report<T>(label: &str, operation: impl FnOnce() -> T) {
        LIVE.with(|live| live.set(0));
        PEAK.with(|peak| peak.set(0));
        ACTIVE.with(|active| active.set(true));
        let measuring = Measuring;
        let result = operation();
        drop(measuring);
        println!(
            "{label}: peak={} retained={}",
            PEAK.with(Cell::get),
            LIVE.with(Cell::get)
        );
        drop(result);
    }

    for count in [64, 4096] {
        for width in [8, 256] {
            for unique in [1, 8, count] {
                let (doc, xp) = distinct_fixture(count, width, unique);
                report(&format!("distinct {count}x{width} unique={unique}"), || {
                    xp.evaluate(doc.root().as_node()).unwrap()
                });
            }
        }
    }
    for (label, expr) in [
        (
            "dense",
            translation_expr(&translation_alphabet(false), false),
        ),
        (
            "sparse",
            translation_expr(&translation_alphabet(true), false),
        ),
        ("dynamic", translation_expr("", true)),
    ] {
        report(label, || XPath::compile(&expr).unwrap());
    }
}

#[test]
#[expect(
    clippy::unwrap_used,
    reason = "valid fixture and evaluation assertions"
)]
fn stable_native_strings_retain_the_bounded_equality_index() {
    use core::fmt::Write as _;

    let mut peaks = Vec::new();
    for columns in [8, 64] {
        let mut right = String::new();
        for i in 0..columns {
            write!(&mut right, "<right>key{i}</right>").unwrap();
        }
        let document = Document::parse(StringEventReader::from_str(&format!(
            "<r>{}{right}</r>",
            "<left>different</left>".repeat(32),
        )))
        .unwrap();
        let root = document.root().as_node();
        let left = XPath::compile("//left").unwrap().evaluate(root).unwrap();
        let right = XPath::compile("//right").unwrap().evaluate(root).unwrap();
        let context = Context::new()
            .with_variable("left", left)
            .with_variable("right", right);
        let xpath = XPath::compile("$left = $right").unwrap();
        assert_eq!(
            xpath.evaluate_with(root, &context).unwrap(),
            Value::Bool(false)
        );
        LIVE.with(|live| live.set(0));
        PEAK.with(|peak| peak.set(0));
        ACTIVE.with(|active| active.set(true));
        let measuring = Measuring;
        let value = xpath.evaluate_with(root, &context);
        drop(measuring);
        assert_eq!(value.unwrap(), Value::Bool(false));
        peaks.push(PEAK.with(Cell::get));
    }
    assert!(
        peaks[1] > peaks[0] * 4,
        "real retained index storage must scale with borrowed keys: {peaks:?}"
    );
}

#[test]
#[expect(
    clippy::unwrap_used,
    reason = "valid fixture and evaluation assertions"
)]
fn count_children_does_not_retain_an_intermediate_nodeset() {
    for (children, expected) in [(1, 1.0), (4096, 4096.0)] {
        let document = Document::parse(StringEventReader::from_str(&format!(
            "<r>{}</r>",
            "<i/>".repeat(children)
        )))
        .unwrap();
        let node = document.document_element().unwrap().as_node();
        let xpath = XPath::compile("count(i)").unwrap();
        let context = Context::new();
        assert_eq!(
            xpath.evaluate_with(node, &context).unwrap(),
            Value::Num(expected)
        );
        LIVE.with(|live| live.set(0));
        PEAK.with(|peak| peak.set(0));
        ACTIVE.with(|active| active.set(true));
        let measuring = Measuring;
        let value = xpath.evaluate_with(node, &context);
        drop(measuring);
        assert_eq!(value.unwrap(), Value::Num(expected));
        let peak = PEAK.with(Cell::get);
        assert!(
            peak <= 1024,
            "{children} children retained {peak} temporary bytes"
        );
    }
}
