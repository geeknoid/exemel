use crate::writer::scoped_element::ScopedElement;
use crate::{
    Error, Result,
    model::{Attributes, Namespaces, XmlName},
};

pub(super) trait ScopedOutput {
    fn begin_scope<'n>(
        &mut self,
        name: XmlName<'n>,
        attributes: Attributes<'n>,
        namespaces: Namespaces<'n>,
    ) -> Result<ScopedElement<'n>>;
    fn end_scope(&mut self, element: ScopedElement<'_>) -> Result<()>;
    fn start_scope_document(&mut self) -> Result<()>;
    fn end_scope_document(&mut self) -> Result<()>;
    fn text(&mut self, text: &str) -> Result<()>;
    fn text_element(&mut self, name: XmlName<'_>, text: &str) -> Result<()>;
    fn cdata(&mut self, text: &str) -> Result<()>;
    fn comment(&mut self, text: &str) -> Result<()>;
    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<()>;
    fn scope_failure(&mut self, error: Error) -> Error;
    fn abort_scope(&mut self);
}
