//! Exact heap measurements for the prepared multi-record and snapshot workloads.

#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "benchmark diagnostics"
)]

use std::hint::black_box;

use exemel::{
    model::XmlName,
    serialization::{self, FromXmlEvents, ToXmlEvents},
};

#[path = "../support/alloc.rs"]
mod alloc;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

include!("record_fixtures.rs");

fn report<T>(operation: &str, case: &str, run: impl FnOnce() -> T) {
    let (output, stats) = alloc::measure(run);
    black_box(&output);
    println!(
        "{}",
        serde_json::json!({
            "operation": operation,
            "case": case,
            "allocations": stats.allocations,
            "peak_bytes": stats.peak,
            "retained_bytes": stats.live,
            "allocated_bytes": stats.total,
        })
    );
}

fn records<T: ToXmlEvents + FromXmlEvents>(case: &str, root: &str, value: &T) {
    let xml = value.to_xml_string(XmlName::new(root)).unwrap();
    let bytes = value.to_bytes(XmlName::new(root)).unwrap();
    report("to_string", case, || {
        value.to_xml_string(XmlName::new(root)).unwrap()
    });
    report("to_bytes", case, || {
        value.to_bytes(XmlName::new(root)).unwrap()
    });
    report("to_writer", case, || {
        let mut output = Vec::new();
        value
            .to_writer_with_options(
                XmlName::new(root),
                &mut output,
                &serialization::WriteOptions::default(),
            )
            .unwrap();
        output
    });
    report("from_string", case, || T::from_xml_str(&xml).unwrap());
    report("from_bytes", case, || T::from_bytes(&bytes).unwrap());
}

fn main() {
    records("contacts500", "contacts", &contacts500());
    records("ten_fields500", "records", &ten_field_records500());
    let contacts = contacts500()
        .to_xml_string(XmlName::new("contacts"))
        .unwrap();
    report("from_borrowed", "contacts500", || {
        BorrowedContacts::from_xml_str_borrowed(&contacts).unwrap()
    });
    let fields = ten_field_records500()
        .to_xml_string(XmlName::new("records"))
        .unwrap();
    report("from_borrowed", "ten_fields500", || {
        BorrowedTenFieldRecords::from_xml_str_borrowed(&fields).unwrap()
    });
    for (count, case) in [
        (100, "events100"),
        (1_000, "events1000"),
        (5_000, "events5000"),
    ] {
        let cell = snapshot_refcell(count);
        report("snapshot_refcell", case, || {
            let actual = consume_snapshot(&cell);
            assert_eq!(actual, count);
            actual
        });
        let mutex = snapshot_mutex(count);
        report("snapshot_mutex", case, || {
            let actual = consume_snapshot(&mutex);
            assert_eq!(actual, count);
            actual
        });
    }
}
