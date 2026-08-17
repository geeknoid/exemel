//! Shared pointers, weak references, snapshots, and pointer lifetimes.
#![expect(clippy::unwrap_used, reason = "contract assertions")]
#![allow(clippy::panic, reason = "the lint fires only with some Cargo features")]
#![expect(
    clippy::redundant_allocation,
    clippy::semicolon_outside_block,
    reason = "exercise pointer mappings around borrowed values and feature-gated assertion blocks"
)]

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use exemel::model::XmlName;
use exemel::serialization::{
    BorrowedDecoder, BorrowedElementState, Error, FromXmlEventsBorrowed, Limit, Limits, Snapshot,
    WeakRc,
};
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{FromXmlElement, FromXmlElementBorrowed, ToXmlElement};
#[cfg(all(feature = "readwrite-dom", feature = "derive"))]
use exemel::serialization::{FromXmlEvents, ToXmlEvents};
use exemel::stream::adapters::StringEventReader;

use crate::support::{all, event_copy, event_value, output_error};
use core::ptr;
use exemel::model::XmlEvent;
use std::ops;
#[cfg(feature = "std")]
use std::panic;

#[test]
fn shared_pointers_delegate_and_weak_input_retains_owner() {
    all(&Rc::new(vec![Some(3u32), None]));
    #[cfg(target_has_atomic = "ptr")]
    {
        use exemel::serialization::WeakArc;
        all(&std::sync::Arc::new(vec![Some(3u32), None]));
        let owner = std::sync::Arc::new(9u32);
        let weak = WeakArc::new(std::sync::Arc::downgrade(&owner));
        assert_eq!(event_copy(&weak).value().upgrade().as_deref(), Some(&9));
        #[cfg(feature = "readwrite-dom")]
        {
            let doc = weak.to_xml_document(XmlName::new("v")).unwrap();
            assert_eq!(
                WeakArc::<u32>::from_xml_element(doc.document_element().unwrap())
                    .unwrap()
                    .value()
                    .upgrade()
                    .as_deref(),
                Some(&9)
            );
            assert_eq!(
                WeakArc::<u32>::from_xml(weak.to_xml_element_string(XmlName::new("v")).unwrap())
                    .unwrap()
                    .value()
                    .upgrade()
                    .as_deref(),
                Some(&9)
            );
        }
        drop(owner);
        assert!(
            output_error(&weak, &Limits::default())
                .to_string()
                .contains("expired")
        );
    }
    let owner = Rc::new(73u32);
    let weak = WeakRc::new(Rc::downgrade(&owner));
    let copied = event_copy(&weak);
    assert_eq!(copied.value().upgrade().as_deref(), Some(&73));
    assert!(copied.retained_owner().is_some());
    let (handle, retained) = copied.into_parts();
    assert_eq!(handle.upgrade().as_deref(), Some(&73));
    drop(retained);
    assert!(handle.upgrade().is_none());
    #[cfg(feature = "readwrite-dom")]
    {
        let xml = weak.to_xml_element_string(XmlName::new("v")).unwrap();
        let copied = WeakRc::<u32>::from_xml(xml).unwrap();
        assert_eq!(copied.value().upgrade().as_deref(), Some(&73));
        let mut doc = exemel::dom::Document::new().unwrap();
        weak.append_xml_element(&mut doc.root_mut().into_node(), XmlName::new("v"))
            .unwrap();
        assert!(
            WeakRc::<u32>::from_xml_element(doc.document_element().unwrap())
                .unwrap()
                .retained_owner()
                .is_some()
        );
    }
    drop(owner);
    assert!(
        output_error(&weak, &Limits::default())
            .to_string()
            .contains("expired")
    );
    #[cfg(feature = "readwrite-dom")]
    let _error = weak.to_xml_element_string(XmlName::new("v")).unwrap_err();
}

#[test]
fn cell_snapshot_borrow_failures_and_buffers() {
    {
        use exemel::model::EventKind;
        use exemel::serialization::{BufferedElement, FromXmlEvents};
        let captured = <BufferedElement as FromXmlEvents>::from_xml_str(
            "<v a='attribute'><![CDATA[cdata]]><!--comment--><?run data?></v>",
        )
        .unwrap();
        let snapshot = Snapshot::new(RefCell::new(captured));
        let copied: BufferedElement = event_value(&snapshot);
        let mut events = copied.events();
        assert!(
            matches!(events.next().unwrap().kind(), EventKind::StartElement { attributes, .. } if attributes.get(None, "a") == Some("attribute"))
        );
        assert!(matches!(
            events.next().unwrap().kind(),
            EventKind::CData("cdata")
        ));
        assert!(matches!(
            events.next().unwrap().kind(),
            EventKind::Comment("comment")
        ));
        assert!(matches!(
            events.next().unwrap().kind(),
            EventKind::ProcessingInstruction {
                target: "run",
                data: "data"
            }
        ));
    }
    let cell = Snapshot::new(Cell::new(5u32));
    assert_eq!(event_copy(&cell).0.get(), 5);
    let cell = Snapshot::new(RefCell::new(vec![1u32, 2]));
    assert_eq!(*event_copy(&cell).0.borrow(), [1, 2]);
    #[cfg(feature = "readwrite-dom")]
    {
        let xml = cell.to_xml_element_string(XmlName::new("v")).unwrap();
        assert_eq!(
            *Snapshot::<RefCell<Vec<u32>>>::from_xml(&xml)
                .unwrap()
                .0
                .borrow(),
            [1, 2]
        );
        let mut doc = exemel::dom::Document::new().unwrap();
        cell.append_xml_element(&mut doc.root_mut().into_node(), XmlName::new("v"))
            .unwrap();
        assert_eq!(
            *Snapshot::<RefCell<Vec<u32>>>::from_xml_element(doc.document_element().unwrap())
                .unwrap()
                .0
                .borrow(),
            [1, 2]
        );
    }
    let borrow = cell.0.borrow_mut();
    assert!(
        output_error(&cell, &Limits::default())
            .to_string()
            .contains("borrow")
    );
    #[cfg(feature = "readwrite-dom")]
    let _error = cell.to_xml_element_string(XmlName::new("v")).unwrap_err();
    drop(borrow);
    assert!(matches!(
        output_error(&cell, &Limits::default().with_buffered_bytes(0)).cause(),
        Error::LimitExceeded {
            limit: Limit::BufferedBytes,
            ..
        }
    ));
}

#[test]
#[cfg(feature = "std")]
fn lock_and_atomic_snapshots() {
    use std::sync::{Mutex, RwLock};
    let mutex = Snapshot::new(Mutex::new(7u32));
    assert_eq!(*event_copy(&mutex).0.lock().unwrap(), 7);
    let lock = Snapshot::new(RwLock::new(8u32));
    assert_eq!(*event_copy(&lock).0.read().unwrap(), 8);
    #[cfg(feature = "readwrite-dom")]
    {
        assert_eq!(
            *Snapshot::<Mutex<u32>>::from_xml(
                mutex.to_xml_element_string(XmlName::new("v")).unwrap()
            )
            .unwrap()
            .0
            .lock()
            .unwrap(),
            7
        );
        let doc = mutex.to_xml_document(XmlName::new("v")).unwrap();
        assert_eq!(
            *Snapshot::<Mutex<u32>>::from_xml_element(doc.document_element().unwrap())
                .unwrap()
                .0
                .lock()
                .unwrap(),
            7
        );
        assert_eq!(
            *Snapshot::<RwLock<u32>>::from_xml(
                lock.to_xml_element_string(XmlName::new("v")).unwrap()
            )
            .unwrap()
            .0
            .read()
            .unwrap(),
            8
        );
        let doc = lock.to_xml_document(XmlName::new("v")).unwrap();
        assert_eq!(
            *Snapshot::<RwLock<u32>>::from_xml_element(doc.document_element().unwrap())
                .unwrap()
                .0
                .read()
                .unwrap(),
            8
        );
    }
    let held = mutex.0.lock().unwrap();
    assert!(
        output_error(&mutex, &Limits::default())
            .to_string()
            .contains("mutex")
    );
    drop(held);
    let poison = panic::catch_unwind(|| {
        let _held = mutex.0.lock().unwrap();
        panic!("poison test");
    });
    assert!(poison.is_err());
    assert!(
        output_error(&mutex, &Limits::default())
            .to_string()
            .contains("poison")
    );
    let poison = panic::catch_unwind(|| {
        let _held = lock.0.write().unwrap();
        panic!("poison test");
    });
    assert!(poison.is_err());
    assert!(
        output_error(&lock, &Limits::default())
            .to_string()
            .contains("poison")
    );
    #[cfg(feature = "readwrite-dom")]
    {
        let _mutex_error = mutex.to_xml_element_string(XmlName::new("v")).unwrap_err();
        let _lock_error = lock.to_xml_element_string(XmlName::new("v")).unwrap_err();
    }
}

#[test]
fn atomic_snapshots_use_values_not_addresses() {
    use std::sync::atomic::Ordering;
    macro_rules! atomic {
        ($cfg:literal; $($ty:ident => $value:expr),+ $(,)?) => {$(
            #[cfg(target_has_atomic = $cfg)]
            {
                use std::sync::atomic::$ty;
                let expected = $value;
                let value = Snapshot::new($ty::new(expected));
                assert_eq!(event_copy(&value).0.load(Ordering::SeqCst), expected);
                #[cfg(feature = "readwrite-dom")]
                {
                    assert_eq!(Snapshot::<$ty>::from_xml(value.to_xml_element_string(exemel::model::XmlName::new("v")).unwrap()).unwrap().0.load(Ordering::SeqCst), expected);
                    let doc = value.to_xml_document(exemel::model::XmlName::new("v")).unwrap();
                    assert_eq!(Snapshot::<$ty>::from_xml_element(doc.document_element().unwrap()).unwrap().0.load(Ordering::SeqCst), expected);
                }
            }
        )+};
    }
    atomic!("8"; AtomicBool => true, AtomicI8 => i8::MIN, AtomicU8 => u8::MAX);
    atomic!("16"; AtomicI16 => i16::MIN, AtomicU16 => u16::MAX);
    atomic!("32"; AtomicI32 => i32::MIN, AtomicU32 => u32::MAX);
    atomic!("64"; AtomicI64 => i64::MIN, AtomicU64 => u64::MAX);
    atomic!("ptr"; AtomicIsize => isize::MIN, AtomicUsize => usize::MAX);
}

#[test]
fn borrowed_output_does_not_require_static_storage() {
    use std::borrow::Cow;
    let text = String::from("a<&雪");
    for value in [Cow::Borrowed(text.as_str()), Cow::Owned(text.clone())] {
        assert_eq!(event_value::<String>(&value), text);
        #[cfg(feature = "readwrite-dom")]
        {
            assert_eq!(
                String::from_xml(value.to_xml_element_string(XmlName::new("v")).unwrap()).unwrap(),
                text
            );
            let doc = value.to_xml_document(XmlName::new("v")).unwrap();
            assert_eq!(
                String::from_xml_element(doc.document_element().unwrap()).unwrap(),
                text
            );
        }
    }
    let end = String::from("z");
    let value = text.as_str()..end.as_str();
    assert_eq!(
        event_value::<ops::Range<String>>(&value),
        text.clone()..end.clone()
    );
    #[cfg(feature = "readwrite-dom")]
    assert_eq!(
        ops::Range::<String>::from_xml(value.to_xml_element_string(XmlName::new("v")).unwrap())
            .unwrap(),
        text..end
    );
}

#[test]
fn borrowed_pointer_input_keeps_the_source_lifetime() {
    use exemel::serialization::FromXmlEventsBorrowed;

    fn borrowed<'de, T: FromXmlEventsBorrowed<'de>>(text: &'de str) -> T {
        let name = XmlName::new("v");
        let start = XmlEvent::start_element(name);
        let end = XmlEvent::end_element(name);
        let text_event = XmlEvent::text(text);
        let limits = Limits::default();
        let mut decoder = T::borrowed_element_decoder(limits);
        for event in [&start, &text_event, &end] {
            decoder.push(event).unwrap();
        }
        decoder.finish().unwrap()
    }

    let text = String::from("stable text");
    let boxed = borrowed::<Box<&str>>(&text);
    let rc = borrowed::<Rc<&str>>(&text);
    assert_eq!(*boxed, text);
    assert_eq!(*rc, text);
    assert_eq!(boxed.as_ptr(), text.as_ptr());
    assert_eq!(rc.as_ptr(), text.as_ptr());
    #[cfg(target_has_atomic = "ptr")]
    {
        let arc = borrowed::<std::sync::Arc<&str>>(&text);
        assert_eq!(*arc, text);
        assert_eq!(arc.as_ptr(), text.as_ptr());
    }
    #[cfg(feature = "readwrite-dom")]
    {
        use exemel::serialization::FromXmlElementBorrowed;
        let doc = text.to_xml_document(XmlName::new("v")).unwrap();
        let root = doc.document_element().unwrap();
        let boxed = Box::<&str>::from_xml_element_borrowed(root).unwrap();
        let rc = Rc::<&str>::from_xml_element_borrowed(root).unwrap();
        assert_eq!(*boxed, text);
        assert_eq!(boxed.as_ptr(), rc.as_ptr());
        #[cfg(target_has_atomic = "ptr")]
        assert_eq!(
            *std::sync::Arc::<&str>::from_xml_element_borrowed(root).unwrap(),
            text
        );
    }
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
#[expect(
    clippy::use_self,
    reason = "exercise explicit recursive names in derives"
)]
struct Link {
    value: u32,
    next: Option<Rc<Link>>,
}

#[cfg(all(
    feature = "derive",
    feature = "readwrite-dom",
    target_has_atomic = "ptr"
))]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
#[expect(
    clippy::use_self,
    reason = "exercise explicit recursive names in derives"
)]
struct ArcLink {
    value: u32,
    next: Option<std::sync::Arc<ArcLink>>,
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[derive(ToXmlElement, ToXmlEvents)]
#[expect(
    clippy::use_self,
    reason = "exercise explicit recursive names in derives"
)]
struct Cycle {
    next: Snapshot<RefCell<Option<Rc<Cycle>>>>,
}

#[test]
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
fn recursive_rc_and_arc_states_are_finite() {
    let value = Rc::new(Link {
        value: 1,
        next: Some(Rc::new(Link {
            value: 2,
            next: None,
        })),
    });
    all(&value);
    let limits = Limits::default().with_depth(2);
    assert!(matches!(
        output_error(&value, &limits).cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            ..
        }
    ));
    #[cfg(target_has_atomic = "ptr")]
    {
        let value = std::sync::Arc::new(ArcLink {
            value: 1,
            next: Some(std::sync::Arc::new(ArcLink {
                value: 2,
                next: None,
            })),
        });
        all(&value);
        assert!(matches!(
            output_error(&value, &limits).cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                ..
            }
        ));
    }
    let cycle = Rc::new(Cycle {
        next: Snapshot::new(RefCell::new(None)),
    });
    *cycle.next.0.borrow_mut() = Some(Rc::clone(&cycle));
    let event_error = output_error(&cycle, &limits);
    let dom_error = cycle
        .to_xml_element_string_with_limits(XmlName::new("v"), limits)
        .unwrap_err();
    cycle.next.0.borrow_mut().take();
    assert!(matches!(
        event_error.cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            ..
        }
    ));
    assert!(matches!(
        dom_error.cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            ..
        }
    ));
}

fn drive<'de, T: FromXmlEventsBorrowed<'de>, S: BorrowedElementState<'de, T>>(
    mut decoder: BorrowedDecoder<'de, T, S>,
    xml: &'de str,
) -> T {
    let mut reader = StringEventReader::from_str(xml);
    while let Some(event) = reader.next_event() {
        decoder.push(&event.unwrap()).unwrap();
    }
    decoder.finish().unwrap()
}

fn event_box<'de: 'a, 'a>(xml: &'de str, _scope: &'a ()) -> Box<&'a str> {
    let limits = Limits::default();
    let decoder = <Box<&'a str> as FromXmlEventsBorrowed<'de>>::borrowed_decoder(limits);
    drive(decoder, xml)
}

fn event_rc<'de: 'a, 'a>(xml: &'de str, _scope: &'a ()) -> Rc<Cow<'a, str>> {
    let limits = Limits::default();
    let decoder = <Rc<Cow<'a, str>> as FromXmlEventsBorrowed<'de>>::borrowed_decoder(limits);
    drive(decoder, xml)
}

#[cfg(target_has_atomic = "ptr")]
fn event_arc<'de: 'a, 'a>(xml: &'de str, _scope: &'a ()) -> std::sync::Arc<Cow<'a, str>> {
    let limits = Limits::default();
    let decoder =
        <std::sync::Arc<Cow<'a, str>> as FromXmlEventsBorrowed<'de>>::borrowed_decoder(limits);
    drive(decoder, xml)
}

#[test]
fn event_pointer_fields_can_be_shorter_than_input() {
    let xml = String::from("<v>text</v>");
    let scope = ();
    let boxed = event_box(&xml, &scope);
    let rc = event_rc(&xml, &scope);
    assert_eq!(*boxed, "text");
    assert!(matches!(rc.as_ref(), Cow::Borrowed("text")));
    assert!(ptr::eq(boxed.as_ptr(), xml[3..].as_ptr()));
    assert!(ptr::eq(rc.as_ptr(), xml[3..].as_ptr()));
    assert!(
        matches!(event_rc("<v>a&amp;b</v>", &scope).as_ref(), Cow::Owned(text) if text == "a&b")
    );
    #[cfg(target_has_atomic = "ptr")]
    {
        let arc = event_arc(&xml, &scope);
        assert!(matches!(arc.as_ref(), Cow::Borrowed("text")));
        assert!(ptr::eq(arc.as_ptr(), xml[3..].as_ptr()));
    }
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn dom_pointer_fields_can_be_shorter_than_input() {
    fn shorter<'de: 'a + 'b, 'a, 'b>(
        elem: exemel::dom::ElementRef<'de, exemel::dom::Document>,
        _first_scope: &'a (),
        _second_scope: &'b (),
    ) -> (Box<&'a str>, Rc<Cow<'b, str>>) {
        (
            <Box<&'a str> as FromXmlElementBorrowed<'de>>::from_xml_element_borrowed(elem).unwrap(),
            <Rc<Cow<'b, str>> as FromXmlElementBorrowed<'de>>::from_xml_element_borrowed(elem)
                .unwrap(),
        )
    }
    let doc = exemel::dom::Document::parse(StringEventReader::from_str("<v>text</v>")).unwrap();
    let first_scope = ();
    let second_scope = ();
    let (boxed, rc) = shorter(doc.document_element().unwrap(), &first_scope, &second_scope);
    assert_eq!(*boxed, "text");
    assert!(matches!(rc.as_ref(), Cow::Borrowed("text")));
    assert!(ptr::eq(boxed.as_ptr(), rc.as_ptr()));
    #[cfg(target_has_atomic = "ptr")]
    {
        fn shorter_arc<'de: 'a, 'a>(
            elem: exemel::dom::ElementRef<'de, exemel::dom::Document>,
            _scope: &'a (),
        ) -> std::sync::Arc<&'a str> {
            <std::sync::Arc<&'a str> as FromXmlElementBorrowed<'de>>::from_xml_element_borrowed(
                elem,
            )
            .unwrap()
        }
        assert_eq!(
            *shorter_arc(doc.document_element().unwrap(), &first_scope),
            "text"
        );
    }
}

#[cfg(feature = "derive")]
#[derive(Debug, FromXmlEventsBorrowed)]
#[cfg_attr(feature = "readwrite-dom", derive(FromXmlElementBorrowed))]
#[xml(rename = "node")]
#[expect(
    clippy::use_self,
    reason = "exercise explicit recursive names in derives"
)]
struct Recursive<'a> {
    #[xml(borrow)]
    value: Box<&'a str>,
    #[xml(borrow)]
    boxed: Option<Box<Recursive<'a>>>,
    #[xml(borrow)]
    rc: Option<Rc<Recursive<'a>>>,
    #[cfg(target_has_atomic = "ptr")]
    #[xml(borrow)]
    arc: Option<std::sync::Arc<Recursive<'a>>>,
}

#[cfg(feature = "derive")]
#[expect(
    clippy::unnecessary_box_returns,
    reason = "exercise a boxed recursive decoding root"
)]
fn recursive_event<'de: 'a, 'a>(xml: &'de str, _scope: &'a ()) -> Box<Recursive<'a>> {
    let limits = Limits::default();
    let decoder = <Box<Recursive<'a>> as FromXmlEventsBorrowed<'de>>::borrowed_decoder(limits);
    drive(decoder, xml)
}

#[test]
#[cfg(feature = "derive")]
fn recursive_pointer_fields_can_be_shorter_than_input() {
    #[cfg(target_has_atomic = "ptr")]
    let xml = String::from(
        "<node><value>a</value><boxed><value>b</value><rc><value>c</value><arc><value>d</value></arc></rc></boxed></node>",
    );
    #[cfg(not(target_has_atomic = "ptr"))]
    let xml = String::from(
        "<node><value>a</value><boxed><value>b</value><rc><value>c</value></rc></boxed></node>",
    );
    let scope = ();
    let value = recursive_event(&xml, &scope);
    assert_eq!(*value.value, "a");
    assert!(ptr::eq(value.value.as_ptr(), xml[13..].as_ptr()));
    let boxed = value.boxed.as_ref().unwrap();
    assert_eq!(*boxed.value, "b");
    let rc = boxed.rc.as_ref().unwrap();
    assert_eq!(*rc.value, "c");
    #[cfg(target_has_atomic = "ptr")]
    assert_eq!(*rc.arc.as_ref().unwrap().value, "d");

    #[cfg(feature = "readwrite-dom")]
    {
        fn shorter<'de: 'a, 'a>(
            elem: exemel::dom::ElementRef<'de, exemel::dom::Document>,
            _scope: &'a (),
        ) -> Rc<Recursive<'a>> {
            <Rc<Recursive<'a>> as FromXmlElementBorrowed<'de>>::from_xml_element_borrowed(elem)
                .unwrap()
        }
        let doc = exemel::dom::Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let value = shorter(doc.document_element().unwrap(), &scope);
        assert_eq!(*value.value, "a");
        let boxed = value.boxed.as_ref().unwrap();
        let rc = boxed.rc.as_ref().unwrap();
        assert_eq!(*boxed.value, "b");
        assert_eq!(*rc.value, "c");
        #[cfg(target_has_atomic = "ptr")]
        assert_eq!(*rc.arc.as_ref().unwrap().value, "d");
    }
}
