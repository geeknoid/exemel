#![expect(
    missing_docs,
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark oracles"
)]

use exemel::dom::Document;
use std::hint;

use exemel::stream::adapters::StringEventReader;
use exemel::xslt::Stylesheet;

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "support/number_pictures.rs"]
mod fixtures;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    for case in [
        "p13-picture",
        "p13-repeated",
        "p13-named",
        "p13-dynamic",
        "p13-unused",
    ] {
        for width in [1, 32, 512, 2048] {
            let fixture = fixtures::fixture(case, width, 0);
            assert_eq!(fixture.input, "<r></r>");
            assert_eq!(fixture.expected, "");
            let (sheet, stats) = alloc::measure(|| {
                Stylesheet::compile(
                    Document::parse(StringEventReader::from_str(&fixture.stylesheet)).unwrap(),
                )
                .unwrap()
                .into_result()
                .unwrap()
            });
            println!(
                "{}",
                serde_json::json!({
                    "case":case, "width":width, "phase":"retained_source_and_compiled_stylesheet",
                    "allocated_bytes":stats.total,"peak_bytes":stats.peak,"retained_bytes":stats.live,
                    "allocations":stats.allocations
                })
            );
            hint::black_box(&sheet);
            drop(sheet);
        }
    }
}
