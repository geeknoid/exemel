use super::{EmissionMode, Emitter, Output};
use crate::sink::{Sink, SinkAttr, SinkNs};
use crate::writer::checked_text::CheckedText;
use crate::writer::validate::{
    validate_attribute_uniqueness, validate_comment, validate_content_position,
    validate_declaration, validate_doctype, validate_end_match, validate_end_prefix,
    validate_literal_chars, validate_names, validate_namespace_uniqueness, validate_pi,
    validate_prefixes, validate_qname,
};
use crate::{Declaration, Error, Position, Result};
use alloc::string::String;
use smallvec::SmallVec;

fn unclosed_error<'a>(open: impl DoubleEndedIterator<Item = &'a str>) -> Error {
    let mut message = String::from("document ends with unclosed elements: ");
    for (index, name) in open.rev().enumerate() {
        if index > 0 {
            message.push_str(", ");
        }
        message.push_str(name);
    }
    Error::well_formedness(Position::START).with_context(message)
}

impl<B: Output, M: EmissionMode> Emitter<B, M> {
    /// [`Sink::start_element`] for a start tag whose names `public_input::bind_name` accepted and
    /// whose `namespaces` it built.
    pub(in crate::writer) fn start_element_bound(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<()> {
        self.validate_and_start::<true>(prefix, local, attributes, namespaces)
    }

    fn validate_and_start<const BOUND: bool>(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<()> {
        validate_content_position(self)?;
        validate_names(prefix, local, attributes, namespaces)?;
        validate_namespace_uniqueness(self, namespaces)?;
        validate_prefixes::<BOUND>(self, prefix, attributes, namespaces)?;
        validate_attribute_uniqueness(self, attributes, namespaces)?;
        // Pushing in place, rather than collecting through `Result`, keeps the inline array from
        // being moved several times on its way here.
        let xml11 = self.xml11_declared();
        let mut values = SmallVec::<[CheckedText<'_>; 16]>::new();
        for attribute in attributes {
            values.push(CheckedText::for_version::<true>(attribute.value, xml11)?);
        }
        self.start_element_checked(prefix, local, attributes, namespaces, &values);
        Ok(())
    }
}

impl<B: Output, M: EmissionMode> Sink for Emitter<B, M> {
    type Error = Error;

    fn start_document(&mut self, declaration: Option<&Declaration>) -> Result<()> {
        self.validate_configuration()?;
        validate_declaration(declaration)?;
        self.start_document(declaration);
        Ok(())
    }

    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<()> {
        validate_doctype(name, public_id, system_id, self.xml11_declared())?;
        self.doctype(name, public_id, system_id);
        Ok(())
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<()> {
        self.validate_and_start::<false>(prefix, local, attributes, namespaces)
    }

    fn end_element(&mut self, prefix: Option<&str>, local: &str) -> Result<()> {
        validate_qname(prefix, local)?;
        validate_end_prefix(self, prefix)?;
        if !M::EXTERNAL_STRUCTURE {
            validate_end_match(self, prefix, local)?;
        }
        self.end_element(prefix, local);
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<()> {
        // #[gamma::skip(logical.or_remove_right, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "validate_content_position returns Ok(()) whenever depth != 0 and indentation_is_valid(), so calling it unconditionally for non-whitespace text has identical behavior.")]
        if (self.depth() == 0 || !self.indentation_is_valid())
            && !text
                .bytes()
                .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            validate_content_position(self)?;
        }
        self.text_checked(CheckedText::for_version::<false>(
            text,
            self.xml11_declared(),
        )?);
        Ok(())
    }

    fn cdata(&mut self, text: &str) -> Result<()> {
        validate_content_position(self)?;
        CheckedText::for_version::<false>(text, self.xml11_declared())?;
        self.cdata(text);
        Ok(())
    }

    fn comment(&mut self, text: &str) -> Result<()> {
        validate_literal_chars(text, self.xml11_declared())?;
        validate_comment(text)?;
        self.comment(text);
        Ok(())
    }

    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<()> {
        validate_literal_chars(data, self.xml11_declared())?;
        validate_pi(target, data)?;
        self.processing_instruction(target, data);
        Ok(())
    }

    fn end_document(&mut self) -> Result<()> {
        self.end_document();
        if self.depth() == 0 {
            Ok(())
        } else if M::EXTERNAL_STRUCTURE {
            Err(Error::unexpected_eof(Position::START))
        } else {
            Err(unclosed_error(
                self.open_elements()
                    .iter()
                    .map(|element| element.name.as_str()),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::writer::WriterOptions;
    use crate::writer::emit::compact_mode::CompactMode;
    use crate::writer::emit::compact_options::CompactOptions;
    use alloc::vec::Vec;

    #[test]
    fn compact_sink_rejects_an_unclosed_document_without_losing_its_depth() {
        let options = CompactOptions::for_options(&WriterOptions::new()).unwrap();
        let mut emitter = Emitter::<Vec<u8>, CompactMode>::with_output(options, Vec::new());
        Sink::start_element(&mut emitter, None, "root", &[], &[]).unwrap();
        let error = Sink::end_document(&mut emitter).unwrap_err();
        assert_eq!(error, Error::unexpected_eof(Position::START));
        assert_eq!(emitter.depth(), 1);
        Sink::end_element(&mut emitter, None, "root").unwrap();
        Sink::end_document(&mut emitter).unwrap();
    }

    #[test]
    fn text_fast_path_preserves_configuration_and_character_error_order() {
        let mut valid = Emitter::new(WriterOptions::default().with_indent(Some(" \t".into())));
        Sink::start_document(&mut valid, None).unwrap();
        Sink::start_element(&mut valid, None, "root", &[], &[]).unwrap();
        Sink::text(&mut valid, " \t\r\n").unwrap();
        assert_eq!(
            Sink::text(&mut valid, "\0").unwrap_err().context(),
            Some("text contains a character illegal in XML")
        );
        Sink::end_element(&mut valid, None, "root").unwrap();
        Sink::text(&mut valid, " \t\r\n").unwrap();
        assert_eq!(
            Sink::text(&mut valid, "outside").unwrap_err().context(),
            Some("content after the document element: an XML document has exactly one root")
        );

        let mut invalid = Emitter::new(WriterOptions::default().with_indent(Some("x".into())));
        Sink::text(&mut invalid, " \t\r\n").unwrap();
        invalid.start_element_prevalidated(None, "root", &[], &[]);
        Sink::text(&mut invalid, " \t\r\n").unwrap();
        for text in ["inside", "\0"] {
            assert_eq!(
                Sink::text(&mut invalid, text).unwrap_err().context(),
                Some("indentation must contain only XML whitespace")
            );
        }
    }
}
