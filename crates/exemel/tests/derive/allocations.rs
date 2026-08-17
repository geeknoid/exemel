//! Allocation regression coverage for generated scalar and repeated-field readers.

#![expect(
    clippy::format_push_string,
    clippy::unwrap_used,
    reason = "allocation regression test"
)]

#[path = "../support/forwarding_alloc.rs"]
mod forwarding_alloc;

use core::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use exemel::ErrorCategory;
use exemel::dom::ElementHandle;
use exemel::dom::ElementRef;
use exemel::dom::NodeHandle;
use exemel::dom::ReadOnlyDocument;
use exemel::serialization::Limits;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::FromXmlElement;
use forwarding_alloc::{AllocPolicy, ForwardingAllocator};
use std::hint;
use {exemel::dom::Document, exemel::serialization::FromXmlElement as FromXmlElementTrait};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(0);
static COUNT: AtomicUsize = AtomicUsize::new(0);

struct TrackingPolicy;

impl TrackingPolicy {
    fn add(bytes: usize) {
        TOTAL.fetch_add(bytes, Ordering::Relaxed);
        COUNT.fetch_add(1, Ordering::Relaxed);
        let bytes = isize::try_from(bytes).unwrap_or(isize::MAX);
        let live = LIVE
            .fetch_add(bytes, Ordering::Relaxed)
            .saturating_add(bytes);
        PEAK.fetch_max(usize::try_from(live).unwrap_or(0), Ordering::Relaxed);
    }
}

impl AllocPolicy for TrackingPolicy {
    fn on_alloc(&self, size: usize) {
        if ACTIVE.load(Ordering::Relaxed) {
            Self::add(size);
        }
    }

    fn on_dealloc(&self, size: usize) {
        if ACTIVE.load(Ordering::Relaxed) {
            LIVE.fetch_sub(
                isize::try_from(size).unwrap_or(isize::MAX),
                Ordering::Relaxed,
            );
        }
    }
}

#[global_allocator]
static ALLOCATOR: ForwardingAllocator<TrackingPolicy> = ForwardingAllocator(TrackingPolicy);

#[derive(Clone, Copy, Debug)]
struct Stats {
    allocations: usize,
    peak: usize,
    total: usize,
}

fn assert_ceiling(name: &str, actual: Stats, ceiling: Stats) {
    assert!(
        actual.allocations <= ceiling.allocations,
        "{name} allocation count {actual:?} exceeded {ceiling:?}"
    );
    assert!(
        actual.peak <= ceiling.peak,
        "{name} peak bytes {actual:?} exceeded {ceiling:?}"
    );
    assert!(
        actual.total <= ceiling.total,
        "{name} total bytes {actual:?} exceeded {ceiling:?}"
    );
}

fn measure(f: impl FnOnce() -> usize) -> Stats {
    LIVE.store(0, Ordering::SeqCst);
    PEAK.store(0, Ordering::SeqCst);
    TOTAL.store(0, Ordering::SeqCst);
    COUNT.store(0, Ordering::SeqCst);
    ACTIVE.store(true, Ordering::SeqCst);
    hint::black_box(f());
    ACTIVE.store(false, Ordering::SeqCst);
    Stats {
        allocations: COUNT.load(Ordering::SeqCst),
        peak: PEAK.load(Ordering::SeqCst),
        total: TOTAL.load(Ordering::SeqCst),
    }
}

#[derive(FromXmlElement)]
struct AttributeScalar {
    #[xml(attribute)]
    value: String,
}

#[derive(FromXmlElement)]
struct ElementScalar {
    value: String,
}

#[derive(FromXmlElement)]
struct DirectTextScalar {
    #[xml(text)]
    value: String,
}

#[derive(FromXmlElement)]
struct RepeatedScalar {
    value: Vec<u32>,
}

#[derive(Debug, FromXmlElement)]
#[xml(tag = "kind", tag_child)]
enum ChildTag {
    V,
}

fn check_discriminator_limit_allocations() {
    let fragment = "x".repeat(65_536);
    let (doc, root) = document(&format!(
        "<r><kind>{fragment}<!--split--><![CDATA[{fragment}]]></kind></r>"
    ));
    assert!(
        doc.resolve_element(root)
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .children()
            .count()
            > 1
    );
    let limits = Limits::default().with_scalar_bytes(1);
    let stats = measure(|| {
        let error =
            ChildTag::from_xml_element_with_limits(doc.resolve_element(root).unwrap(), limits)
                .unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        0
    });
    assert!(
        stats.peak < 4_096,
        "over-budget discriminator joined text: {stats:?}"
    );
}

fn document(xml: &str) -> (Document, ElementHandle) {
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let root = doc.document_element().unwrap().handle();
    (doc, root)
}

fn repeated_document(count: usize) -> (Document, ElementHandle) {
    let mut xml = String::from("<r>");
    for value in 0..count {
        xml.push_str(&format!("<value>{value}</value>"));
    }
    xml.push_str("</r>");
    document(&xml)
}

#[test]
fn generated_reader_allocation_measurements() {
    for len in [16, 16_384] {
        let value = "x".repeat(len);
        let (attribute_doc, attribute_root) = document(&format!(r#"<r value="{value}"/>"#));
        let (element_doc, element_root) = document(&format!("<r><value>{value}</value></r>"));
        let (text_doc, text_root) = document(&format!("<r>{value}</r>"));
        let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(
            &(format!("<r><value>{value}</value></r>")),
        ))
        .unwrap();
        let split = len / 2;
        let (mixed_doc, mixed_root) = document(&format!(
            "<r><value>{}<part/>{}</value></r>",
            &value[..split],
            &value[split..]
        ));

        let attribute = measure(|| {
            <AttributeScalar as FromXmlElementTrait>::from_xml_element(
                attribute_doc.resolve_element(attribute_root).unwrap(),
            )
            .unwrap()
            .value
            .len()
        });
        let element = measure(|| {
            <ElementScalar as FromXmlElementTrait>::from_xml_element(
                element_doc.resolve_element(element_root).unwrap(),
            )
            .unwrap()
            .value
            .len()
        });
        let direct_text = measure(|| {
            <DirectTextScalar as FromXmlElementTrait>::from_xml_element(
                text_doc.resolve_element(text_root).unwrap(),
            )
            .unwrap()
            .value
            .len()
        });
        let read_only_element = measure(|| {
            ElementScalar::from_xml_element(read_only.document_element().unwrap())
                .unwrap()
                .value
                .len()
        });
        let mixed = measure(|| {
            <ElementScalar as FromXmlElementTrait>::from_xml_element(
                mixed_doc.resolve_element(mixed_root).unwrap(),
            )
            .unwrap()
            .value
            .len()
        });

        let single_ceiling = Stats {
            allocations: 1,
            peak: len,
            total: len,
        };
        // Mixed-content traversal allocates four handle slots before cloning its text result.
        let stack_bytes = 4 * size_of::<NodeHandle>();
        let mixed_ceiling = Stats {
            allocations: 3,
            peak: (len + stack_bytes).max(2 * len),
            total: 2 * len + stack_bytes,
        };
        assert_ceiling("derive attribute", attribute, single_ceiling);
        assert_ceiling("derive element", element, single_ceiling);
        assert_ceiling("derive direct text", direct_text, single_ceiling);
        assert_ceiling(
            "derive read-only element",
            read_only_element,
            single_ceiling,
        );
        assert_ceiling("derive mixed content", mixed, mixed_ceiling);
    }

    check_repeated_reader_allocations();
    check_discriminator_limit_allocations();
}

fn check_repeated_reader_allocations() {
    for count in [0, 1, 16, 1_024] {
        let (doc, root) = repeated_document(count);
        let stats = measure(|| {
            <RepeatedScalar as FromXmlElementTrait>::from_xml_element(
                doc.resolve_element(root).unwrap(),
            )
            .unwrap()
            .value
            .len()
        });
        let slot_bytes = size_of::<ElementRef<'_>>();
        let ceiling = match count {
            0 => Stats {
                allocations: 0,
                peak: 0,
                total: 0,
            },
            1 => Stats {
                allocations: 2,
                peak: 4 * slot_bytes + 4,
                total: 4 * slot_bytes + 4,
            },
            16 => Stats {
                allocations: 4,
                peak: 16 * slot_bytes + 64,
                total: 28 * slot_bytes + 64,
            },
            1_024 => Stats {
                allocations: 10,
                peak: 1_024 * slot_bytes + 4_096,
                total: 2_044 * slot_bytes + 4_096,
            },
            _ => unreachable!("the test has only fixed repeated-field sizes"),
        };
        assert_ceiling("derive repeated field", stats, ceiling);
    }
}
