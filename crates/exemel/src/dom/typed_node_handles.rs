//! Typed handles: copyable identifiers for one kind of node.
//!
//! A typed handle cannot be used where another kind is expected, and code outside the crate
//! cannot build one from a [`NodeHandle`].
//!
//! ```compile_fail
//! use exemel::dom::{Document, TextHandle};
//! fn wrong(doc: &Document, text: TextHandle) { doc.resolve_element(text); }
//! ```
//!
//! ```compile_fail
//! use exemel::dom::{AttributeHandle, NodeHandle};
//! fn wrong(node: NodeHandle) { AttributeHandle::new(node); }
//! ```

use core::borrow::Borrow;

use super::NodeHandle;

macro_rules! typed_handle {
    ($($name:ident, $reference:ident, $resolve:ident:
        $description:literal, $example:literal;)+) => {
        $(
            #[doc = $description]
            ///
            /// A handle borrows nothing, so you can keep it while you edit the document.
            #[doc = concat!(
                "Get it from [`", stringify!($reference), "::handle`](super::",
                stringify!($reference), "::handle). Turn it back into a reference with the `",
                stringify!($resolve), "` method of the original document."
            )]
            /// A detached node keeps its handle. A copy of the document, or a conversion to
            /// another store, has a new identity and rejects this handle. Use `as_node` or `From`
            /// to get a [`NodeHandle`].
            ///
            /// # Examples
            ///
            #[doc = $example]
            #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
            pub struct $name(NodeHandle);

            impl $name {
                pub(crate) fn new(handle: NodeHandle) -> Self {
                    Self(handle)
                }

                /// Returns this handle as a [`NodeHandle`] for the same node.
                #[must_use]
                pub fn as_node(self) -> NodeHandle {
                    self.0
                }
            }

            impl From<$name> for NodeHandle {
                fn from(handle: $name) -> Self {
                    handle.as_node()
                }
            }

            impl Borrow<NodeHandle> for $name {
                fn borrow(&self) -> &NodeHandle {
                    &self.0
                }
            }
        )+
    };
}

typed_handle!(
    AttributeHandle, AttributeRef, resolve_attribute:
    "A copyable identifier for one attribute in one document.",
    r##"
```
# #[cfg(feature = "readwrite-dom")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str(r#"<item id="7"/>"#))?;
let item = doc.document_element().ok_or("missing item")?;
let handle = item.attributes().next().ok_or("missing attribute")?.handle();
assert_eq!(doc.resolve_attribute(handle)?.value(), "7");
# Ok(())
# }
# #[cfg(not(feature = "readwrite-dom"))]
# fn main() {}
```"##;
    TextHandle, TextRef, resolve_text:
    "A copyable identifier for one text node in one document.",
    r#"
```
# #[cfg(feature = "readwrite-dom")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<p>Hello</p>"))?;
let p = doc.document_element().ok_or("missing p")?;
let text = p.as_node().first_child().and_then(|node| node.as_text()).ok_or("missing text")?;
let handle = text.handle();
assert_eq!(doc.resolve_text(handle)?.data(), "Hello");
# Ok(())
# }
# #[cfg(not(feature = "readwrite-dom"))]
# fn main() {}
```"#;
    CDataHandle, CDataRef, resolve_cdata:
    "A copyable identifier for one CDATA section in one document.",
    r#"
```
# #[cfg(feature = "readwrite-dom")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<code><![CDATA[a < b]]></code>"))?;
let code = doc.document_element().ok_or("missing code")?;
let cdata = code.as_node().first_child().and_then(|node| node.as_cdata()).ok_or("missing CDATA")?;
let handle = cdata.handle();
assert_eq!(doc.resolve_cdata(handle)?.data(), "a < b");
# Ok(())
# }
# #[cfg(not(feature = "readwrite-dom"))]
# fn main() {}
```"#;
    CommentHandle, CommentRef, resolve_comment:
    "A copyable identifier for one comment in one document.",
    r#"
```
# #[cfg(feature = "readwrite-dom")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<root><!-- note --></root>"))?;
let root = doc.document_element().ok_or("missing root")?;
let comment = root.as_node().first_child().and_then(|node| node.as_comment()).ok_or("missing comment")?;
let handle = comment.handle();
assert_eq!(doc.resolve_comment(handle)?.data(), " note ");
# Ok(())
# }
# #[cfg(not(feature = "readwrite-dom"))]
# fn main() {}
```"#;
    ProcessingInstructionHandle, ProcessingInstructionRef, resolve_processing_instruction:
    "A copyable identifier for one processing instruction in one document.",
    r#"
```
# #[cfg(feature = "readwrite-dom")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<root><?render fast?></root>"))?;
let root = doc.document_element().ok_or("missing root")?;
let pi = root
    .as_node().first_child()
    .and_then(|node| node.as_processing_instruction())
    .ok_or("missing processing instruction")?;
let handle = pi.handle();
assert_eq!(doc.resolve_processing_instruction(handle)?.target(), "render");
# Ok(())
# }
# #[cfg(not(feature = "readwrite-dom"))]
# fn main() {}
```"#;
    NamespaceHandle, NamespaceRef, resolve_namespace:
    "A copyable identifier for one namespace declaration in one document.",
    r##"
```
# #[cfg(feature = "readwrite-dom")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns:a="urn:a"/>"#))?;
let root = doc.document_element().ok_or("missing root")?;
let handle = root.namespaces().next().ok_or("missing namespace")?.handle();
assert_eq!(doc.resolve_namespace(handle)?.binding(), (Some("a"), "urn:a"));
# Ok(())
# }
# #[cfg(not(feature = "readwrite-dom"))]
# fn main() {}
```"##;
    DocumentTypeHandle, DocumentTypeRef, resolve_document_type:
    "A copyable identifier for the document type declaration of one document.",
    r#"
```
# #[cfg(feature = "readwrite-dom")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<!DOCTYPE root><root/>"))?;
let doctype = doc
    .root()
    .as_node().children()
    .find_map(|node| node.as_document_type())
    .ok_or("missing DOCTYPE")?;
let handle = doctype.handle();
assert_eq!(doc.resolve_document_type(handle)?.declaration(), ("root", None, None));
# Ok(())
# }
# #[cfg(not(feature = "readwrite-dom"))]
# fn main() {}
```"#;
);
