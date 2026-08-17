#![expect(clippy::unwrap_used, reason = "resource fallback regressions")]

use core::fmt;
use core::sync::atomic::{AtomicUsize, Ordering};
use exemel::ErrorCategory;
use exemel::Position;
use exemel::dom::ElementRef;
use exemel::dom::Navigator;
use exemel::dom::NodeAccessError;
use exemel::model::XmlEvent;
use exemel::serialization::{self, Context, ElementState, Error, Limit};
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents};

static LATER_CALLS: AtomicUsize = AtomicUsize::new(0);

fn failure(kind: &str) -> Error {
    let limit = Error::LimitExceeded {
        limit: Limit::Depth,
        maximum: 0,
    };
    match kind {
        "direct" => limit,
        "context" => limit.at_field("fixture"),
        "custom" => Error::custom(limit),
        "parse" => Error::Parse(exemel::Error::from_category(
            ErrorCategory::ResourceLimit,
            Position::START,
        )),
        "custom_parse" => Error::custom(exemel::Error::from_category(
            ErrorCategory::ResourceLimit,
            Position::START,
        )),
        "node" => NodeAccessError::CapacityExceeded {
            resource: "fixture",
        }
        .into(),
        _ => Error::mapping("ordinary mismatch"),
    }
}

#[derive(Debug)]
struct Reject;

impl serialization::FromXmlElement for Reject {
    fn from_xml_element_with_context<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error> {
        Err(failure(&String::from_xml_element_with_context(
            elem, context,
        )?))
    }
}

impl serialization::FromXmlEvents for Reject {
    fn element_state() -> impl ElementState<Self> {
        let mut scalar = String::element_state();
        serialization::PublicState::new(move |event: &XmlEvent<'_, '_>, context: &mut Context| {
            match scalar.push_event(event, context)? {
                Some(text) => Err(failure(&text)),
                None => Ok(None),
            }
        })
    }
}

#[derive(Debug, FromXmlElement, FromXmlEvents)]
#[xml(try_from = "String")]
struct ConvertedReject;

impl TryFrom<String> for ConvertedReject {
    type Error = Error;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Err(failure(&value))
    }
}

#[derive(Debug, FromXmlElement, FromXmlEvents)]
#[xml(try_from = "String")]
struct Later;

impl From<String> for Later {
    fn from(_: String) -> Self {
        LATER_CALLS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

#[derive(Debug, FromXmlElement, FromXmlEvents)]
#[xml(untagged)]
enum Direct {
    First(Reject),
    Later(Later),
}

#[derive(Debug, FromXmlElement, FromXmlEvents)]
#[xml(untagged)]
enum Converted {
    First(ConvertedReject),
    Later(Later),
}

fn check<T: fmt::Debug + serialization::FromXmlElement + serialization::FromXmlEvents>() {
    for kind in [
        "direct",
        "context",
        "custom",
        "parse",
        "custom_parse",
        "node",
    ] {
        let xml = format!("<root>{kind}</root>");
        let expected = failure(kind).to_string();
        LATER_CALLS.store(0, Ordering::SeqCst);
        for error in [
            T::from_xml(&xml).unwrap_err(),
            <T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
                &xml,
            ))
            .unwrap_err(),
        ] {
            assert_eq!(error.category(), ErrorCategory::ResourceLimit, "{kind}");
            // Transparent wrappers print the wrapped failure, so the message ends with it.
            assert!(
                error.to_string().ends_with(&expected),
                "lost original error for {kind}: {error}"
            );
        }
        assert_eq!(LATER_CALLS.load(Ordering::SeqCst), 0, "{kind}");
    }
    LATER_CALLS.store(0, Ordering::SeqCst);
    T::from_xml("<root>mismatch</root>").unwrap();
    <T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
        "<root>mismatch</root>",
    ))
    .unwrap();
    assert_eq!(LATER_CALLS.load(Ordering::SeqCst), 2);
}

#[test]
fn untagged_candidates_never_retry_resource_failures() {
    check::<Direct>();
    check::<Converted>();
}

#[derive(Debug, FromXmlElement, FromXmlEvents)]
#[xml(untagged)]
#[expect(dead_code, reason = "only failing recursive inputs are decoded")]
#[expect(
    clippy::use_self,
    reason = "exercise explicit recursive names in generated payload helpers"
)]
enum Recursive {
    First { next: Box<Recursive> },
    Second { next: Box<Recursive> },
}

#[test]
fn recursive_untagged_trials_share_budgets_across_dom_and_event_replays() {
    use serialization::{FromXmlElement as _, FromXmlEvents as _, Limits, ReadOptions};
    let xml = format!("{}invalid{}", "<next>".repeat(30), "</next>".repeat(30));
    for (limits, expected) in [
        (
            Limits::default().with_variant_trials(64),
            Limit::VariantTrials,
        ),
        (
            Limits::default().with_replay_events(100),
            Limit::ReplayEvents,
        ),
    ] {
        let options = ReadOptions::new().with_limits(limits);
        for error in [
            Recursive::from_xml_with_limits(&xml, limits).unwrap_err(),
            Recursive::from_xml_str_with_options(&xml, &options).unwrap_err(),
        ] {
            assert!(
                matches!(error.cause(), Error::LimitExceeded { limit, .. } if *limit == expected),
                "{error}"
            );
        }
    }
}

#[test]
fn variant_failures_retain_only_bounded_diagnostics() {
    use serialization::{FromXmlElement as _, FromXmlEvents as _};
    #[derive(Debug, FromXmlElement, FromXmlEvents)]
    #[xml(untagged)]
    #[expect(dead_code, reason = "only failing inputs are decoded")]
    enum Many {
        A(u32),
        B(u32),
        C(u32),
        D(u32),
        E(u32),
        F(u32),
    }
    for error in [
        Many::from_xml("<root>bad</root>").unwrap_err(),
        Many::from_xml_str("<root>bad</root>").unwrap_err(),
    ] {
        let failures = match error.cause() {
            Error::NoMatchingVariant(failures) => Some(failures),
            _ => None,
        }
        .unwrap();
        assert_eq!(failures.len(), 4);
    }
    let mut error = Error::mapping("leaf");
    for _ in 0..30 {
        error = Error::NoMatchingVariant(vec![error.at_variant("nested")]);
    }
    assert!(error.to_string().len() < 100);
    let error = Error::NoMatchingVariant((0..100).map(|_| Error::mapping("failure")).collect());
    assert_eq!(error.to_string().matches("failure").count(), 4);
}

#[test]
fn late_tag_replays_share_parent_replay_and_trial_budgets() {
    use serialization::{FromXmlEvents as _, Limits, ReadOptions};

    #[derive(Debug, PartialEq, FromXmlEvents)]
    #[xml(tag = "kind", content = "data", tag_child, late_tag)]
    #[expect(clippy::use_self, reason = "recursive late_tag enum regression")]
    enum LateChain {
        Inner(Box<LateChain>),
        Leaf(u32),
    }

    #[derive(Debug, PartialEq, FromXmlEvents)]
    #[xml(untagged)]
    enum ThreeWay {
        First(u8),
        Second(bool),
        Third(String),
    }

    #[derive(Debug, PartialEq, FromXmlEvents)]
    #[xml(tag = "kind", content = "data", tag_child, late_tag)]
    enum LateWrapper {
        Items(Vec<ThreeWay>),
    }

    // 4 nested late_tag wrappers: each replay must charge the shared ReplayEvents counter.
    let nested_xml = concat!(
        "<root>",
        "<data><data><data><data>7</data><kind>Leaf</kind></data><kind>Inner</kind></data><kind>Inner</kind></data>",
        "<kind>Inner</kind>",
        "</root>",
    );
    let decoded = LateChain::from_xml_str(nested_xml).unwrap();
    assert!(matches!(decoded, LateChain::Inner(_)));

    // Exact capture + replay cost across 4 nested late_tag levels far exceeds 40 events,
    // whereas each individual level only contains <= 34 events.
    let tight_replay = ReadOptions::new().with_limits(Limits::default().with_replay_events(40));
    let err = LateChain::from_xml_str_with_options(nested_xml, &tight_replay)
        .expect_err("nested late_tag replays must share and debit ReplayEvents");
    assert!(
        matches!(
            err.cause(),
            Error::LimitExceeded {
                limit: Limit::ReplayEvents,
                maximum: 40,
            }
        ),
        "unexpected error: {err}"
    );

    // Two ThreeWay items inside a late_tag wrapper require 2 * 3 = 6 variant trials;
    // with a budget of 5, late_tag must share the parent's VariantTrials counter.
    let untagged_in_late = concat!(
        "<root>",
        "<data><item>hello</item><item>world</item></data>",
        "<kind>Items</kind>",
        "</root>",
    );
    let ok = LateWrapper::from_xml_str_with_options(
        untagged_in_late,
        &ReadOptions::new().with_limits(Limits::default().with_variant_trials(6)),
    )
    .unwrap();
    assert_eq!(
        ok,
        LateWrapper::Items(vec![
            ThreeWay::Third(String::from("hello")),
            ThreeWay::Third(String::from("world")),
        ])
    );

    let err = LateWrapper::from_xml_str_with_options(
        untagged_in_late,
        &ReadOptions::new().with_limits(Limits::default().with_variant_trials(5)),
    )
    .expect_err("late_tag replay must share parent VariantTrials budget");
    assert!(
        matches!(
            err.cause(),
            Error::LimitExceeded {
                limit: Limit::VariantTrials,
                maximum: 5,
            }
        ),
        "unexpected error: {err}"
    );
}

#[test]
fn projection_enforces_document_variant_trials_and_replay_events_cumulatively() {
    use exemel::model::XmlName;
    use exemel_derive::FromXmlEventsBorrowed;
    use serialization::FromXmlSeed as _;
    use serialization::Limits;
    use serialization::projection::{LoadOptions, Options, Projection};

    #[derive(Debug, PartialEq, FromXmlEvents)]
    #[xml(untagged)]
    enum Choice {
        Num(u8),
        Flag(bool),
        Text(String),
    }

    #[derive(Debug, PartialEq, FromXmlEvents)]
    #[xml(tag = "kind", content = "data", tag_child, late_tag)]
    enum LateItem {
        Value(u32),
    }

    #[derive(Debug, PartialEq, FromXmlEventsBorrowed)]
    struct BorrowedRow<'a> {
        #[xml(attribute, borrow)]
        id: &'a str,
        choice: Choice,
    }

    let assert_limit = |err: Error, expected_limit: Limit, expected_max: usize| {
        assert!(
            matches!(
                err.cause(),
                Error::LimitExceeded {
                    limit,
                    maximum,
                } if *limit == expected_limit && *maximum == expected_max
            ),
            "unexpected error: {err}"
        );
    };

    let path = [XmlName::new("root"), XmlName::new("item")];
    let untagged_xml = "<root><item>a</item><item>b</item><item>c</item><item>d</item></root>";

    // 1. Projection::events / project_str_with_options: 4 items * 3 trials = 12 trials.
    //    Per-value limit (10) allows every item individually, but document limit (8) must trip.
    let doc_trial_opts = LoadOptions::new().with_projection_options(
        Options::new()
            .with_document_limits(Limits::default().with_variant_trials(8))
            .with_value_limits(Limits::default().with_variant_trials(10)),
    );
    let err = Projection::<Choice>::new(&path)
        .project_str_with_options(untagged_xml, &doc_trial_opts)
        .expect_err("document VariantTrials must accumulate across projected elements");
    assert_limit(err, Limit::VariantTrials, 8);

    // Per-value limit (2) still enforces per-match ceiling even when document limit (100) is higher.
    let val_trial_opts = LoadOptions::new().with_projection_options(
        Options::new()
            .with_document_limits(Limits::default().with_variant_trials(100))
            .with_value_limits(Limits::default().with_variant_trials(2)),
    );
    let err = Projection::<Choice>::new(&path)
        .project_str_with_options(untagged_xml, &val_trial_opts)
        .expect_err("value VariantTrials must still apply per selected element");
    assert_limit(err, Limit::VariantTrials, 2);

    // 2. Projection::events ReplayEvents across multiple late_tag matches.
    let late_xml = concat!(
        "<root>",
        "<item><data>1</data><kind>Value</kind></item>",
        "<item><data>2</data><kind>Value</kind></item>",
        "<item><data>3</data><kind>Value</kind></item>",
        "<item><data>4</data><kind>Value</kind></item>",
        "</root>",
    );
    let doc_replay_opts = LoadOptions::new().with_projection_options(
        Options::new()
            .with_document_limits(Limits::default().with_replay_events(25))
            .with_value_limits(Limits::default().with_replay_events(100)),
    );
    let err = Projection::<LateItem>::new(&path)
        .project_str_with_options(late_xml, &doc_replay_opts)
        .expect_err("document ReplayEvents must accumulate across projected late_tag elements");
    assert_limit(err, Limit::ReplayEvents, 25);

    // 3. Projection::borrowed_events: borrowed struct containing an untagged enum field.
    let borrowed_xml = concat!(
        "<root>",
        "<item id='1'><choice>a</choice></item>",
        "<item id='2'><choice>b</choice></item>",
        "<item id='3'><choice>c</choice></item>",
        "<item id='4'><choice>d</choice></item>",
        "</root>",
    );
    let err = Projection::<BorrowedRow<'_>>::new(&path)
        .project_str_borrowed_with_options(borrowed_xml, &doc_trial_opts)
        .expect_err("borrowed_events must accumulate document VariantTrials across matches");
    assert_limit(err, Limit::VariantTrials, 8);

    // 4. Projection::collect: enforces both VariantTrials and ReplayEvents cumulatively.
    let mut reader = StringEventReader::from_str(untagged_xml);
    let err = Projection::<Choice>::new(&path)
        .collect()
        .read_events(&mut reader, Limits::default().with_variant_trials(8))
        .expect_err("Projection::collect must enforce VariantTrials across matches");
    assert_limit(err, Limit::VariantTrials, 8);

    let mut reader = StringEventReader::from_str(late_xml);
    let err = Projection::<LateItem>::new(&path)
        .collect()
        .read_events(&mut reader, Limits::default().with_replay_events(25))
        .expect_err("Projection::collect must enforce ReplayEvents across matches");
    assert_limit(err, Limit::ReplayEvents, 25);
}
