#![expect(
    dead_code,
    missing_docs,
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "benchmark fixtures and allocator measurements"
)]

use std::env;
#[path = "../support/alloc.rs"]
mod alloc;
#[path = "support/staging.rs"]
mod fixtures;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    let filter = env::args().nth(1).unwrap_or_default();
    for family in ["attrs", "wide", "retain"] {
        for path in ["tree", "dense", "sparse"] {
            let case = format!("p16-{family}-{path}");
            if !case.contains(&filter) {
                continue;
            }
            for width in [1, 32, 256] {
                let fixture = fixtures::Fixture::new(&case, width, 32);
                let memory = bytesbuf::mem::GlobalPool::new();
                fixture.check(&memory);
                let mut after_wide = None;
                let mut after_narrow = None;
                let mut seen = 0;
                let (views, stats) = alloc::measure(|| {
                    let mut views = Vec::new();
                    fixture.visit(&memory, |mut chunk| {
                        seen += chunk.len();
                        if fixture.retain {
                            views.push(chunk);
                        } else {
                            chunk.consume_all_slices(|_| {});
                        }
                        if after_wide.is_none() && seen >= fixture.after_wide {
                            after_wide = Some(alloc::snapshot());
                        }
                        if after_narrow.is_none() && seen >= fixture.after_narrow {
                            after_narrow = Some(alloc::snapshot());
                        }
                    });
                    views
                });
                let retained = stats.live;
                let mut actual = Vec::new();
                if fixture.retain {
                    for mut view in views {
                        view.consume_all_slices(|bytes| actual.extend_from_slice(bytes));
                    }
                    assert_eq!(actual, fixture.expected);
                } else {
                    assert_eq!(views, Vec::<bytesbuf::BytesView>::new());
                }
                println!(
                    "{{\"case\":\"{case}\",\"width\":{width},\"records\":32,\"output_bytes\":{seen},\"allocations\":{},\"allocated_bytes\":{},\"peak_bytes\":{},\"retained_bytes\":{retained},\"after_wide_live\":{},\"after_narrow_live\":{}}}",
                    stats.allocations,
                    stats.total,
                    stats.peak,
                    after_wide.unwrap().live,
                    after_narrow.unwrap().live,
                );
            }
        }
    }
}
