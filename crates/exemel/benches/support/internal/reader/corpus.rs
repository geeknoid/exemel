use alloc::vec::Vec;

use super::super::{ReaderOptions, StringEventReader};
use crate::{Interner, Result};

/// Preparsed benchmark input with an opaque native name table.
#[derive(Debug)]
pub struct Corpus<'input> {
    events: Vec<crate::XmlEvent<'input>>,
    names: Interner,
}

impl<'input> Corpus<'input> {
    /// Parse benchmark input while borrowing its character data.
    ///
    /// # Errors
    /// Returns the first reader error.
    pub fn parse(xml: &'input str) -> Result<Self> {
        Self::parse_with_options(xml, &ReaderOptions::default())
    }

    /// Parse benchmark input with the specified reader configuration.
    ///
    /// # Errors
    /// Returns the first reader error.
    pub fn parse_with_options(xml: &'input str, options: &ReaderOptions) -> Result<Self> {
        let mut reader = StringEventReader::from_str_with_options(xml, options);
        let mut events = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            events.push(event?);
        }
        Ok(Self {
            events,
            names: reader.into_interner(),
        })
    }

    /// Borrow native events without rebuilding their attribute or namespace lists.
    #[inline]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = crate::model::XmlEvent<'_, 'input>> + '_ {
        self.events
            .iter()
            .map(|event| crate::model::XmlEvent::borrow_raw(event, &self.names))
    }

    /// Borrow an event at its original input position.
    #[must_use]
    #[inline]
    pub fn get(&self, index: usize) -> Option<crate::model::XmlEvent<'_, 'input>> {
        self.events
            .get(index)
            .map(|event| crate::model::XmlEvent::borrow_raw(event, &self.names))
    }

    /// Partition text without allocating a replacement native event or name table.
    #[must_use]
    #[inline]
    pub fn text<'a>(&'a self, text: &'a str) -> crate::model::XmlEvent<'a, 'a> {
        crate::model::XmlEvent::from_raw(crate::XmlEvent::Text(text.into()), &self.names)
    }

    /// Return the number of retained events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Return whether no events are retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Remove trailing events for cancellation and incomplete-input benchmarks.
    pub fn truncate(&mut self, len: usize) {
        self.events.truncate(len);
    }

    /// Return the native name-table cardinality without exposing its entries.
    #[must_use]
    pub fn name_count(&self) -> usize {
        self.names.len()
    }
}

impl Corpus<'static> {
    /// Parse owned benchmark input through the native I/O reader.
    ///
    /// # Errors
    /// Returns the first reader error.
    pub fn parse_owned(xml: &str) -> Result<Self> {
        #[cfg(feature = "std")]
        {
            let mut reader = super::super::IoEventReader::from_reader(xml.as_bytes());
            let mut events = Vec::new();
            while let Some(event) = reader.next_raw_event() {
                events.push(event?);
            }
            Ok(Self {
                events,
                names: reader.interner().clone(),
            })
        }
        #[cfg(not(feature = "std"))]
        {
            let corpus = Corpus::parse(xml)?;
            Ok(Self {
                events: corpus
                    .events
                    .into_iter()
                    .map(super::super::helpers::event_into_owned)
                    .collect(),
                names: corpus.names,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EventKind;
    use alloc::string::String;

    #[test]
    fn replay_preserves_native_event_views_and_borrowed_text() {
        let input = String::from("<r xmlns:p='urn:p'><p:row code='value'>text</p:row></r>");
        let mut corpus = Corpus::parse(&input).expect("fixture parses");
        assert!(!corpus.is_empty());
        let names = corpus.name_count();
        assert!(names > 0);
        let offset = input.find("text").expect("text position");
        let partition = corpus.text(&input[offset..offset + 2]);
        let EventKind::Text(partition) = partition.kind() else {
            unreachable!("text partition");
        };
        assert_eq!(partition, "te");
        assert_eq!(partition.as_ptr(), input[offset..].as_ptr());
        let original_len = corpus.len();
        let mut starts = 0;
        let mut texts = 0;
        for event in corpus.iter() {
            assert!(event.raw_parts().is_some());
            match event.kind() {
                EventKind::StartElement {
                    name, attributes, ..
                } if name.local == "row" => {
                    assert_eq!(name.namespace, Some("urn:p"));
                    assert_eq!(attributes.iter().next().expect("attribute").value, "value");
                    starts += 1;
                }
                EventKind::Text(text) => {
                    assert_eq!(text, "text");
                    let offset = input.find("text").expect("text position");
                    assert_eq!(text.as_ptr(), input[offset..].as_ptr());
                    texts += 1;
                }
                _ => {}
            }
        }
        assert_eq!((starts, texts), (1, 1));
        corpus.truncate(original_len - 2);
        assert_eq!(corpus.iter().len(), original_len - 2);
        assert!(corpus.get(original_len - 2).is_none());
        corpus.truncate(0);
        assert!(corpus.is_empty());
        assert_eq!(corpus.name_count(), names);
    }

    #[test]
    fn owned_replay_outlives_input_and_parse_errors_are_retained() {
        let corpus = {
            let input = String::from("<r a='v'>text</r>");
            Corpus::parse_owned(&input).expect("fixture parses")
        };
        assert!(
            corpus
                .iter()
                .any(|event| { matches!(event.kind(), EventKind::Text(text) if text == "text") })
        );
        Corpus::parse("<r>").expect_err("unterminated document is rejected");
    }
}
