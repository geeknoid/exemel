//! Allocation regression coverage for streaming XSD validation.

#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "allocation regression test"
)]

use core::cell::Cell;
use core::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

#[path = "../support/forwarding_alloc.rs"]
mod forwarding_alloc;

use forwarding_alloc::{AllocPolicy, ForwardingAllocator};

use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaForStreaming;

std::thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}
static LIVE: AtomicIsize = AtomicIsize::new(0);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

struct Tracking;

fn signed(bytes: usize) -> isize {
    isize::try_from(bytes).unwrap_or(isize::MAX)
}

impl AllocPolicy for Tracking {
    fn on_alloc(&self, size: usize) {
        if ACTIVE.try_with(Cell::get).unwrap_or(false) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            LIVE.fetch_add(signed(size), Ordering::Relaxed);
        }
    }

    fn on_dealloc(&self, size: usize) {
        if ACTIVE.try_with(Cell::get).unwrap_or(false) {
            LIVE.fetch_sub(signed(size), Ordering::Relaxed);
        }
    }

    fn on_realloc(&self, old_size: usize, new_size: usize) {
        if ACTIVE.try_with(Cell::get).unwrap_or(false) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            LIVE.fetch_add(
                signed(new_size).saturating_sub(signed(old_size)),
                Ordering::Relaxed,
            );
        }
    }
}

#[global_allocator]
static ALLOCATOR: ForwardingAllocator<Tracking> = ForwardingAllocator(Tracking);

const TEXT_BYTES: usize = 8 * 1024;
const SIBLINGS: usize = 16;
const WARMUP_SIBLINGS: usize = 16;

/// Live heap bytes the validator may hold after a sibling closes, measured from the state after a
/// short warm-up sibling. An 8 KiB buffer must be freed rather than retained at a 16 KiB threshold.
const LIVE_CEILING: isize = 4 * 1024;

#[test]
fn streaming_validation_frees_large_text_buffers_between_siblings() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" type="xs:string" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(schema)).unwrap();
    let CompilationStep::Complete(prepared) = SchemaForStreaming::compile(document).unwrap() else {
        panic!("a schema without imports compiles in one step");
    };
    let text = "x".repeat(TEXT_BYTES);
    let mut validator = prepared.validate_events();
    validator
        .push_many([
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(XmlName::new("root")),
        ])
        .unwrap();
    // Warm the adaptive short-name cache without growing a text buffer above four bytes.
    for _ in 0..WARMUP_SIBLINGS {
        validator
            .push_many([
                XmlEvent::start_element(XmlName::new("item")),
                XmlEvent::text("warm"),
                XmlEvent::end_element(XmlName::new("item")),
            ])
            .unwrap();
    }
    let mut live_after = Vec::with_capacity(SIBLINGS);
    LIVE.store(0, Ordering::SeqCst);
    ACTIVE.set(true);
    for _ in 0..SIBLINGS {
        validator
            .push_many([
                XmlEvent::start_element(XmlName::new("item")),
                XmlEvent::text(text.as_str()),
                XmlEvent::end_element(XmlName::new("item")),
            ])
            .unwrap();
        live_after.push(LIVE.load(Ordering::SeqCst));
    }
    ACTIVE.set(false);
    validator
        .push_many([
            XmlEvent::end_element(XmlName::new("root")),
            XmlEvent::new(EventKind::EndDocument),
        ])
        .unwrap();
    assert!(validator.finish().unwrap().is_valid());

    assert_eq!(live_after.len(), SIBLINGS);
    for (index, live) in live_after.iter().enumerate() {
        assert!(
            *live <= LIVE_CEILING,
            "sibling {index} left {live} live bytes, above {LIVE_CEILING}: {live_after:?}"
        );
    }
    pattern_workspace_allocates_each_nfa_buffer_only_once();
    identity_scope_state_is_released_between_siblings();
}

fn identity_scope_state_is_released_between_siblings() {
    use exemel::xsd::ValidationErrorCategory;
    use std::fmt::Write as _;

    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="section" maxOccurs="unbounded"><xs:complexType><xs:sequence>
          <xs:element name="link" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="code" type="xs:int" use="required"/>
          </xs:complexType></xs:element>
          <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="code" type="xs:int" use="required"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
          <xs:key name="k"><xs:selector xpath="row"/><xs:field xpath="@code"/></xs:key>
          <xs:keyref name="ref" refer="k"><xs:selector xpath="link"/><xs:field xpath="@code"/></xs:keyref>
        </xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap();
    let prepared = SchemaForStreaming::compile(document)
        .unwrap()
        .into_result()
        .unwrap();
    for invalid in [false, true] {
        let mut xml = String::from("<root>");
        xml.push_str(&"<section><link code='0'/><row code='0'/></section>".repeat(WARMUP_SIBLINGS));
        for _ in 0..64 {
            xml.push_str("<section>");
            for name in ["link", "row"] {
                for code in 0..128 {
                    write!(xml, "<{name} code='{code}'/>").unwrap();
                }
            }
            xml.push_str("</section>");
        }
        if invalid {
            xml.push_str("<section><link code='1'/><row code='0'/></section>");
        }
        xml.push_str("</root>");
        let mut reader = StringEventReader::from_str(&xml);
        let mut validator = prepared.validate_events();
        let mut samples = Vec::with_capacity(64);
        let mut closed = 0;
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            validator.push(&event).unwrap();
            if let EventKind::EndElement { name, .. } = event.kind()
                && name.local == "section"
            {
                closed += 1;
                if closed == WARMUP_SIBLINGS {
                    LIVE.store(0, Ordering::SeqCst);
                    ACTIVE.set(true);
                } else if closed > WARMUP_SIBLINGS && closed <= WARMUP_SIBLINGS + 64 {
                    samples.push(LIVE.load(Ordering::SeqCst));
                }
            }
        }
        let final_live = LIVE.load(Ordering::SeqCst);
        ACTIVE.set(false);
        assert_eq!(closed, WARMUP_SIBLINGS + 64 + usize::from(invalid));
        assert_eq!(samples.len(), 64);
        assert!(
            samples.iter().all(|live| *live <= LIVE_CEILING),
            "closed identity scopes retained live bytes: {samples:?}"
        );
        assert!(
            final_live <= LIVE_CEILING,
            "completion retained {final_live} bytes"
        );
        let report = validator.finish().unwrap();
        assert_eq!(report.is_valid(), !invalid);
        if invalid {
            assert!(
                report.findings().iter().any(
                    |finding| finding.category() == ValidationErrorCategory::IdentityConstraint
                )
            );
        }
    }
}

fn pattern_workspace_allocates_each_nfa_buffer_only_once() {
    use exemel::xsd::{Schema, ValidationWorkspace};
    let document = |xml: &str| ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    // Exceed the DFA program-size cap to exercise the NFA entry, not its Unicode fallback.
    let pattern = "(é|ö)c".repeat(300);
    let schema = Schema::compile(document(&format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="{pattern}"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"#,
    ))).unwrap().into_result().unwrap();
    let instance = document(&format!("<r>{}</r>", "éc".repeat(300)));
    let measure = |workspace: &mut ValidationWorkspace| {
        ALLOCATIONS.store(0, Ordering::SeqCst);
        ACTIVE.set(true);
        let report = schema.validate_with_workspace(&instance, workspace);
        ACTIVE.set(false);
        let allocations = ALLOCATIONS.load(Ordering::SeqCst);
        assert!(report.unwrap().is_valid());
        allocations
    };
    let mut workspace = ValidationWorkspace::default();
    let cold = measure(&mut workspace);
    let warm = measure(&mut workspace);
    assert!(
        cold > warm,
        "the Unicode pattern must materialize the NFA workspace"
    );
    assert!(
        cold <= warm + 7,
        "three sparse/dense pairs and one stack: cold={cold}, warm={warm}"
    );
    assert_eq!(measure(&mut workspace), warm);
    workspace.clear();
    assert_eq!(measure(&mut workspace), cold);
}
