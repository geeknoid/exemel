//! Event types exposed through `model`, shared by readers and event consumers.

mod attribute;
mod declaration;
mod doctype_info;
mod namespace_binding;
mod xml_event;

#[doc(inline)]
pub(crate) use attribute::Attribute;
#[doc(inline)]
pub use declaration::Declaration;
#[doc(inline)]
pub use doctype_info::DoctypeInfo;
#[doc(inline)]
pub(crate) use namespace_binding::NamespaceBinding;
#[doc(inline)]
pub(crate) use xml_event::XmlEvent;
