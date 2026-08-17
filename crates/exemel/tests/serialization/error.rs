//! Error categories, source chains, and field paths.
#![cfg(feature = "readwrite-dom")]
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use core::error::Error as _;
use std::fmt;

use exemel::dom::NodeAccessError;
use exemel::serialization::ParseValueError;
use exemel::serialization::{Error, Limit, PathSegment};
#[cfg(feature = "derive")]
use exemel::serialization::{FromXmlElement, Limits};
use exemel::{ErrorCategory, Position};
use std::error;
#[cfg(feature = "std")]
use std::io;

#[cfg(feature = "derive")]
use crate::support::{Order, decode};

#[derive(Debug)]
struct Wrapped(Error);

impl fmt::Display for Wrapped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl error::Error for Wrapped {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        Some(&self.0)
    }
}

#[test]
fn resource_categories_survive_node_and_custom_wrapping() {
    let node = NodeAccessError::CapacityExceeded { resource: "nodes" };
    for mut error in [
        Error::from(node),
        Error::custom(node),
        Error::custom(exemel::Error::resource_limit(Position::START)),
        Error::custom(Error::LimitExceeded {
            limit: Limit::Depth,
            maximum: 0,
        }),
    ] {
        for _ in 0..128 {
            error = Error::custom(Wrapped(error.at_field("value")));
        }
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        assert!(error.source().is_some());
    }
    assert_eq!(
        Error::custom(NodeAccessError::InvalidHandle).category(),
        ErrorCategory::InvalidInput
    );
}

#[derive(Debug)]
struct Cyclic;

impl fmt::Display for Cyclic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cyclic error source")
    }
}

impl error::Error for Cyclic {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        Some(self)
    }
}

#[test]
fn custom_error_source_cycles_terminate() {
    assert_eq!(
        Error::custom(Cyclic).category(),
        ErrorCategory::InvalidInput
    );
}

#[derive(Debug)]
struct CyclePair(bool);

impl fmt::Display for CyclePair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cyclic pair")
    }
}

impl error::Error for CyclePair {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        static FIRST: CyclePair = CyclePair(false);
        static SECOND: CyclePair = CyclePair(true);
        Some(if self.0 { &FIRST } else { &SECOND })
    }
}

#[test]
fn multi_node_custom_error_cycles_terminate() {
    assert_eq!(
        Error::custom(CyclePair(false)).category(),
        ErrorCategory::InvalidInput
    );
}

#[cfg(feature = "derive")]
#[test]
fn nested_paths_retain_field_indices_and_original_sources() {
    let xml = "<order><items><quantity>1</quantity></items><items><quantity>bad</quantity></items></order>";
    for error in [
        Order::from_xml(xml).unwrap_err(),
        decode::<Order>(xml, &Limits::default()).unwrap_err(),
    ] {
        assert_eq!(
            error.path().cloned().collect::<Vec<_>>(),
            [
                PathSegment::Field("items".into()),
                PathSegment::Index(1),
                PathSegment::Field("quantity".into()),
            ]
        );
        assert!(error.to_string().starts_with("items[1].quantity: "));
        assert!(error.cause().source().unwrap().is::<ParseValueError>());
    }
}

#[derive(Debug)]
struct Long;

impl fmt::Display for Long {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&"x".repeat(1100))?;
        f.write_str("tail")
    }
}

impl error::Error for Long {}

#[test]
fn custom_messages_written_in_pieces_stop_at_the_echo_limit() {
    assert_eq!(
        Error::custom(Long).to_string(),
        format!("{}...", "x".repeat(1024))
    );
}

#[test]
fn custom_sources_and_variant_paths_remain_inspectable() {
    let error = Error::custom(fmt::Error)
        .at_field("value")
        .at_index(2)
        .at_variant("Ready")
        .at_field("state");
    assert_eq!(
        error.path().cloned().collect::<Vec<_>>(),
        [
            PathSegment::Field("state".into()),
            PathSegment::Variant("Ready".into()),
            PathSegment::Index(2),
            PathSegment::Field("value".into()),
        ]
    );
    assert!(error.to_string().starts_with("state.Ready[2].value: "));
    assert!(matches!(error.cause(), Error::Custom(source) if source.is::<fmt::Error>()));
    assert!(error.source().is_none());
}

#[test]
fn mapping_errors_retain_their_field_and_underlying_cause() {
    use exemel::Position;
    use exemel::serialization::Error as MappingError;

    use std::error::Error as _;

    let parse = MappingError::from(exemel::Error::malformed_tag(Position::START));
    assert_eq!(parse.category(), ErrorCategory::InvalidInput);
    assert!(parse.source().is_none());
    assert!(parse.to_string().contains("tag"));

    let invalid = MappingError::invalid_value("count", ParseValueError::invalid_integer());
    assert_eq!(invalid.category(), ErrorCategory::InvalidInput);
    assert_eq!(invalid.to_string(), "bad value for 'count'");
    assert_eq!(
        invalid.source().unwrap().downcast_ref::<ParseValueError>(),
        Some(&ParseValueError::invalid_integer()),
    );

    let missing = MappingError::MissingField("name".to_string());
    assert_eq!(missing.category(), ErrorCategory::InvalidInput);
    assert_eq!(missing.to_string(), "missing field 'name'");
    assert!(missing.source().is_none());

    let duplicate = MappingError::DuplicateField("name".to_string());
    assert_eq!(duplicate.category(), ErrorCategory::InvalidInput);
    assert_eq!(duplicate.to_string(), "duplicate field 'name'");
    assert!(duplicate.source().is_none());

    let mapping = MappingError::mapping("invalid mapping");
    assert_eq!(mapping.category(), ErrorCategory::InvalidInput);
    assert_eq!(mapping.to_string(), "invalid mapping");
    assert!(mapping.source().is_none());
    assert!(matches!(
        MappingError::from(String::from("owned message")),
        MappingError::Mapping(message) if message == "owned message"
    ));
    assert!(
        MappingError::from(NodeAccessError::InvalidHandle)
            .source()
            .is_none()
    );

    for error in [
        exemel::Error::resource_limit(Position::START),
        exemel::Error::cancelled(Position::START),
        exemel::Error::invalid_state(Position::START),
        exemel::Error::unsupported_feature(Position::START),
    ] {
        let wrapped = MappingError::Parse(error.clone());
        assert_eq!(wrapped.category(), error.category());
        assert_eq!(wrapped.to_string(), error.to_string());
        assert!(wrapped.source().is_none());
    }
}

#[test]
fn parse_value_error_display_and_traits() {
    use exemel::serialization::ParseValueError;
    use std::error::Error as _;
    for (e, msg) in [
        (
            ParseValueError::invalid_bool(),
            "value is not a valid boolean",
        ),
        (
            ParseValueError::invalid_integer(),
            "value is not a valid integer",
        ),
        (
            ParseValueError::invalid_float(),
            "value is not a valid float",
        ),
    ] {
        assert_eq!(e.to_string(), msg);
        assert!(e.source().is_none());
        assert_eq!(e.clone(), e);
    }
    assert!(ParseValueError::invalid_bool().is_invalid_bool());
    assert!(ParseValueError::invalid_integer().is_invalid_integer());
    assert!(ParseValueError::invalid_float().is_invalid_float());
    assert_ne!(
        ParseValueError::invalid_bool(),
        ParseValueError::invalid_float()
    );
}

#[test]
fn aggregate_variant_failures_keep_order_and_have_no_source() {
    let error = Error::NoMatchingVariant(vec![
        Error::mapping("first mismatch").at_variant("First"),
        Error::mapping("second mismatch").at_variant("Second"),
    ]);
    assert_eq!(
        error.to_string(),
        "no matching enum variant; First: first mismatch; Second: second mismatch"
    );
    assert!(error.source().is_none());
    let empty = Error::NoMatchingVariant(vec![]);
    assert_eq!(empty.to_string(), "no matching enum variant");
    assert!(empty.source().is_none());
    let error = Error::from(fmt::Error);
    assert!(error.source().is_none());
    assert_eq!(error.to_string(), fmt::Error.to_string());
    let error = Error::Context {
        segment: PathSegment::Field("outer".into()),
        source: Box::new(Error::Context {
            segment: PathSegment::Field("inner".into()),
            source: Box::new(Error::UnknownVariant("Nope".into())),
        }),
    };
    assert_eq!(
        error.to_string(),
        "outer.inner: unknown enum variant 'Nope'"
    );
    for (limit, label) in [
        (Limit::ScalarBytes, "scalar bytes"),
        (Limit::CollectionEntries, "collection entries"),
        (Limit::BinaryBytes, "decoded binary bytes"),
        (Limit::BufferedBytes, "buffered bytes"),
    ] {
        let error = Error::LimitExceeded { limit, maximum: 3 };
        assert!(error.to_string().contains(label));
        assert!(error.to_string().contains('3'));
    }
}

#[test]
fn streaming_output_error_categories_distinguish_mapping_writer_and_io_failures() {
    use exemel::serialization::StreamWriteError;
    let encoding: StreamWriteError<exemel::Error> =
        StreamWriteError::Encode(Error::LimitExceeded {
            limit: Limit::Depth,
            maximum: 0,
        });
    assert_eq!(encoding.category(), ErrorCategory::ResourceLimit);
    assert!(encoding.sink_error().is_none());
    let sink = StreamWriteError::Sink(exemel::Error::resource_limit(Position::START));
    assert_eq!(sink.category(), ErrorCategory::ResourceLimit);
    #[cfg(feature = "std")]
    {
        let encoding: StreamWriteError<io::Error> =
            StreamWriteError::Encode(Error::mapping("bad mapping"));
        assert_eq!(encoding.category(), ErrorCategory::InvalidInput);
        let sink = StreamWriteError::Sink(io::Error::other("destination failed"));
        assert_eq!(sink.category(), ErrorCategory::Io);
        let sink = StreamWriteError::Sink(io::Error::other(exemel::Error::resource_limit(
            Position::START,
        )));
        assert_eq!(sink.category(), ErrorCategory::ResourceLimit);
    }
}

#[test]
fn path_segments_display_and_parse_value_errors_hash_consistently() {
    use exemel::serialization::FromXmlValue;
    use std::collections::hash_map::RandomState;
    use std::hash::BuildHasher;

    assert_eq!(PathSegment::Field("items".into()).to_string(), ".items");
    assert_eq!(PathSegment::Variant("Named".into()).to_string(), "::Named");
    assert_eq!(PathSegment::Index(4).to_string(), "[4]");

    let hasher = RandomState::new();
    let expected: ParseValueError = u32::parse_xml_value("abc").expect_err("invalid u32");
    let duplicate: ParseValueError = u32::parse_xml_value("abc").expect_err("invalid u32");
    let different: ParseValueError = bool::parse_xml_value("abc").expect_err("invalid bool");
    assert_eq!(hasher.hash_one(&expected), hasher.hash_one(&duplicate));
    assert_ne!(expected, different);
}
