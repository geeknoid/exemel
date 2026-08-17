//! XML event sinks.
//!
//! [`Sink`] consumes XML operations. With `std`, `crate::stream::adapters::IoEventWriter`
//! writes XML to any `std::io::Write` destination.

mod forward_event;
#[cfg(all(test, feature = "std"))]
mod pending_bytes_error;
mod sink_attr;
mod sink_ns;
#[path = "sink/sink.rs"]
mod sink_trait;

#[doc(inline)]
pub(crate) use forward_event::forward_event;
#[cfg(all(test, feature = "std"))]
pub(crate) use pending_bytes_error::PendingBytesError;
#[doc(inline)]
pub(crate) use sink_attr::SinkAttr;
#[doc(inline)]
pub(crate) use sink_ns::SinkNs;
#[doc(inline)]
pub(crate) use sink_trait::Sink;

#[cfg(test)]
mod test_values {
    use alloc::format;

    use super::{SinkAttr, SinkNs};

    #[test]
    fn sink_values_debug() {
        assert_eq!(
            format!(
                "{:?}",
                SinkAttr {
                    prefix: Some("p"),
                    local: "a",
                    value: "v"
                }
            ),
            "SinkAttr { prefix: Some(\"p\"), local: \"a\", value: \"v\" }"
        );
        assert_eq!(
            format!(
                "{:?}",
                SinkNs {
                    prefix: None,
                    uri: "urn:default"
                }
            ),
            "SinkNs { prefix: None, uri: \"urn:default\" }"
        );
    }
}
