//! Reader type `Step`.

use crate::Error;
use crate::XmlEvent;
use alloc::boxed::Box;

pub(super) enum Step<'a> {
    Event(XmlEvent<'a>),
    Error(Error),
    Done,
    NeedMore,
    NeedResource {
        public_id: Option<Box<str>>,
        system_id: Box<str>,
    },
}

impl<'a> Step<'a> {
    /// The outcome of a step that did not suspend: an event, an error, or `None` at the end of
    /// the document. Returns `None` for a suspension, which only a resuming caller can handle.
    pub(super) fn into_event_result(self) -> Option<Result<Option<XmlEvent<'a>>, Error>> {
        match self {
            Self::Event(event) => Some(Ok(Some(event))),
            Self::Error(error) => Some(Err(error)),
            Self::Done => Some(Ok(None)),
            Self::NeedMore | Self::NeedResource { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Step;
    use alloc::boxed::Box;

    #[test]
    fn suspensions_have_no_event_result() {
        assert!(Step::NeedMore.into_event_result().is_none());
        let request = Step::NeedResource {
            public_id: None,
            system_id: Box::from("x.dtd"),
        };
        assert!(request.into_event_result().is_none());
        assert!(matches!(Step::Done.into_event_result(), Some(Ok(None))));
    }
}
