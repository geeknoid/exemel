//! Private adapter for reader-based streaming assertions.
use exemel::stream::adapters::EventReader;
use exemel::xsd::{AssessmentError, SchemaForStreaming};

pub(crate) trait ValidateReader {
    fn collect_reader<'a>(
        &self,
        reader: &mut (impl EventReader<'a> + ?Sized),
    ) -> Result<(), AssessmentError>;
}

impl ValidateReader for SchemaForStreaming {
    fn collect_reader<'a>(
        &self,
        reader: &mut (impl EventReader<'a> + ?Sized),
    ) -> Result<(), AssessmentError> {
        let mut session = self.validate_events();
        while let Some(event) = reader.next_event() {
            session.push(&event?)?;
        }
        session
            .finish()?
            .into_result()
            .map_err(AssessmentError::Processing)
    }
}
