use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::{Atom, Declaration, ExpandedName, Interner, NodeKind, QName};

use super::node_index::NodeIndex;
use super::storage_access::StorageAccess;
use super::storage_interface::storage_interface;
use super::{NodeAccessError, NodeHandle, NodeRef, NodeSource, NodeStorage, SourceNodes};

macro_rules! declare_access {
    (
        storage {
            $($(#[$storage_attr:meta])*
              fn $name:ident => $gate:ident => $local:ident
                ($($arg:ident: $ty:ty),*) $(-> $result:ty)?;)*
        }
        metadata {
            $($(#[$meta_doc:meta])*
              fn $meta:ident => $meta_gate:ident => $meta_local:ident
                ($($meta_arg:ident: $meta_ty:ty),*) $(-> $meta_result:ty)?;)*
        }
    ) => {
        $(
            #[doc(hidden)]
            fn $gate(&self, access: StorageAccess, $($arg: $ty),*) $(-> $result)?;
        )*
    };
}

macro_rules! implement_access {
    (
        storage {
            $($(#[$storage_attr:meta])*
              fn $name:ident => $gate:ident => $local:ident
                ($($arg:ident: $ty:ty),*) $(-> $result:ty)?;)*
        }
        metadata {
            $($(#[$meta_doc:meta])*
              fn $meta:ident => $meta_gate:ident => $meta_local:ident
                ($($meta_arg:ident: $meta_ty:ty),*) $(-> $meta_result:ty)?;)*
        }
    ) => {
        $(
            #[inline(always)]
            fn $gate(&self, _access: StorageAccess, $($arg: $ty),*) $(-> $result)? {
                self.$local($($arg),*)
            }
        )*
    };
}

macro_rules! declare_metadata {
    (storage { $($storage:tt)* } metadata {
        $($(#[$attr:meta])* fn $name:ident => $gate:ident => $local:ident
            ($($arg:ident: $ty:ty),*) $(-> $result:ty)?;)*
    }) => {$(
        $(#[$attr])*
        fn $name(&self, $($arg: $ty),*) $(-> $result)?;
    )*};
}

macro_rules! implement_metadata {
    (storage { $($storage:tt)* } metadata {
        $($(#[$attr:meta])* fn $name:ident => $gate:ident => $local:ident
            ($($arg:ident: $ty:ty),*) $(-> $result:ty)?;)*
    }) => {$(
        #[inline(always)]
        fn $name(&self, $($arg: $ty),*) $(-> $result)? {
            self.$local($($arg),*)
        }
    )*};
}

pub(super) trait StorageDispatch {
    storage_interface!(declare_access);

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn __storage_same_node(&self, access: StorageAccess, a: usize, b: usize) -> bool;

    #[cfg(feature = "xpath")]
    fn __storage_descendant_elements_named(
        &self,
        access: StorageAccess,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<SourceNodes<'_>>;

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn __storage_sort_document_order(
        &self,
        access: StorageAccess,
        handles: &mut [NodeHandle],
    ) -> bool;

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn __storage_validate_handles(
        &self,
        access: StorageAccess,
        handles: &[NodeHandle],
    ) -> Result<(), NodeAccessError>;

    #[cfg(feature = "dsig")]
    fn __storage_edit_observer(&self, access: StorageAccess) -> crate::dom::EditObserver;

    #[cfg(feature = "schematron")]
    fn __storage_native_store(&self, access: StorageAccess) -> Option<super::NativeStore<'_>>;

    #[cfg(any(feature = "xslt", feature = "xsd"))]
    fn __storage_validation_stamp(&self, access: StorageAccess) -> Option<NodeHandle>;
}

impl<T: NodeStorage> StorageDispatch for T {
    storage_interface!(implement_access);

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn __storage_same_node(&self, _access: StorageAccess, a: usize, b: usize) -> bool {
        self.local_same_node(a, b)
    }

    #[cfg(feature = "xpath")]
    fn __storage_descendant_elements_named(
        &self,
        _access: StorageAccess,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<SourceNodes<'_>> {
        self.local_descendant_elements_named(c, name, include_self)
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn __storage_sort_document_order(
        &self,
        _access: StorageAccess,
        handles: &mut [NodeHandle],
    ) -> bool {
        self.local_sort_document_order(handles)
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn __storage_validate_handles(
        &self,
        _access: StorageAccess,
        handles: &[NodeHandle],
    ) -> Result<(), NodeAccessError> {
        self.local_validate_handles(handles)
    }

    #[cfg(feature = "dsig")]
    fn __storage_edit_observer(&self, _access: StorageAccess) -> crate::dom::EditObserver {
        self.local_edit_observer()
    }

    #[cfg(feature = "schematron")]
    fn __storage_native_store(&self, _access: StorageAccess) -> Option<super::NativeStore<'_>> {
        self.local_native_store()
    }

    #[cfg(any(feature = "xslt", feature = "xsd"))]
    fn __storage_validation_stamp(&self, _access: StorageAccess) -> Option<NodeHandle> {
        self.local_validation_stamp()
    }
}

/// Read access to an XML tree, shared by every document store.
///
/// [`super::Document`], [`super::ReadOnlyDocument`], [`super::SourceDocument`], and
/// [`super::NamespaceAxisView`] implement this trait. A function that takes
/// `&(impl Navigator + ?Sized)` accepts all of them, and `dyn Navigator` too.
///
/// The trait has few methods of its own. Start at [`Self::root`], then move through the tree
/// with the methods of [`NodeRef`]. [`super::NavigatorExt`] adds lookups that keep the
/// concrete source type. To use a node again later, keep its [`NodeHandle`] and call
/// [`Self::resolve`].
///
/// A private supertrait seals this trait, so you cannot implement it. To read your own tree,
/// implement [`super::NodeProvider`] and wrap the value in [`super::SourceDocument`].
/// Every navigator is `Sync`, so many threads can read it at the same time.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::{Navigator, NavigatorExt, NodeHandle};
/// use exemel::stream::adapters::StringEventReader;
///
/// // Accepts any navigator.
/// fn element_names(source: &(impl Navigator + ?Sized)) -> Vec<String> {
///     source
///         .root()
///         .descendants()
///         .filter_map(|node| node.as_element())
///         .map(|element| element.local_name().to_owned())
///         .collect()
/// }
///
/// // `resolve` returns a reference to `dyn Navigator`.
/// // `NavigatorExt::node` keeps the concrete source type.
/// fn name_of(source: &(impl Navigator + ?Sized), handle: NodeHandle) -> Option<String> {
///     let erased = source.resolve(handle).ok()?.local_name()?;
///     let typed = source.node(handle).ok()?.local_name()?;
///     assert_eq!(erased, typed);
///     Some(typed.to_owned())
/// }
///
/// let doc = Document::parse(StringEventReader::from_str("<shelf><book/><map/></shelf>"))?;
/// assert_eq!(element_names(&doc), ["shelf", "book", "map"]);
/// assert_eq!(element_names(doc.as_navigator()), ["shelf", "book", "map"]);
///
/// let map = doc.root().as_node().descendants().nth(2).ok_or("missing map")?.handle();
/// assert_eq!(name_of(&doc, map).as_deref(), Some("map"));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// Node positions and storage hooks are private. Use node handles to refer to nodes.
///
/// ```compile_fail,E0603
/// use exemel::dom::NodeSource;
/// ```
///
/// ```compile_fail,E0599
/// fn kind(source: &dyn exemel::dom::Navigator) {
///     source.storage_kind(7);
/// }
/// ```
///
/// ```compile_fail,E0599
/// fn kind(source: &impl exemel::dom::Navigator) {
///     source.storage_kind(7);
/// }
/// ```
///
/// ```compile_fail,E0624
/// fn kind(source: &dyn exemel::dom::Navigator) {
///     source.__storage_kind(Default::default(), 7);
/// }
/// ```
#[cfg_attr(
    feature = "readwrite-dom",
    doc = "[`super::Document`]: super::Document"
)]
#[cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`super::Document`]: crate#capabilities-and-features"
)]
#[cfg_attr(
    feature = "readonly-dom",
    doc = "[`super::ReadOnlyDocument`]: super::ReadOnlyDocument"
)]
#[cfg_attr(
    not(feature = "readonly-dom"),
    doc = "[`super::ReadOnlyDocument`]: crate#capabilities-and-features"
)]
#[expect(
    private_bounds,
    reason = "private storage dispatch seals native navigation"
)]
pub trait Navigator: StorageDispatch + Sync {
    storage_interface!(declare_metadata);

    /// Visits each attribute name that the document declares as an ID for all elements.
    ///
    /// Each name has an optional namespace URI and a local name. The names borrow the source.
    /// `Document::declare_id_attribute` adds such a name. The implicit `xml:id` attribute needs
    /// no declaration. DTD `ATTLIST` declarations apply to one element type only, so this method
    /// does not visit them. `element_by_id` uses all of these declarations.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::{Document, Navigator};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str(r#"<r><item key="k1"/></r>"#))?;
    /// doc.declare_id_attribute(None, "key")?;
    ///
    /// let mut names = Vec::new();
    /// doc.for_each_declared_id_attribute(&mut |name| names.push(name.local.to_owned()));
    /// assert_eq!(names, ["key"]);
    /// assert!(doc.element_by_id("k1").is_some());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    fn for_each_declared_id_attribute<'a>(
        &'a self,
        visit: &mut dyn FnMut(crate::public_names::ExpandedName<'a>),
    );

    /// Returns this source as a `dyn Navigator` trait object.
    ///
    /// Use it when one function must accept several store types without generics.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::dom::Navigator;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let sources: Vec<&dyn Navigator> = vec![doc.as_navigator()];
    /// assert_eq!(sources[0].root().descendants().count(), 1);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    fn as_navigator(&self) -> &dyn Navigator;

    /// Returns the document node at the top of the tree.
    ///
    /// The document node is not the top element. Use `NavigatorExt::document_element` for the
    /// top element. The reference uses `dyn Navigator` as its source type.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::dom::Navigator;
    /// use exemel::model::NodeKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root>text</root>"))?;
    /// let root = Navigator::root(&doc);
    /// assert_eq!(root.kind(), NodeKind::Document);
    /// assert_eq!(root.string_value(), "text");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    fn root(&self) -> NodeRef<'_, dyn Navigator + '_>;

    /// Returns a reference to the node that `handle` identifies.
    ///
    /// The reference uses `dyn Navigator` as its source type. Use `NavigatorExt::node` to keep
    /// the concrete source type.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::dom::{Navigator, NodeAccessError};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let handle = doc.document_element().ok_or("missing root")?.as_node().handle();
    /// assert_eq!(Navigator::resolve(&doc, handle)?.local_name(), Some("root"));
    ///
    /// let other = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// assert_eq!(
    ///     Navigator::resolve(&other, handle).err(),
    ///     Some(NodeAccessError::InvalidHandle),
    /// );
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] for a handle from another source or from a
    /// copy, or for a node outside this source.
    fn resolve(
        &self,
        handle: NodeHandle,
    ) -> Result<NodeRef<'_, dyn Navigator + '_>, NodeAccessError>;
}

impl<T: NodeStorage + Sync> Navigator for T {
    storage_interface!(implement_metadata);

    fn for_each_declared_id_attribute<'a>(
        &'a self,
        visit: &mut dyn FnMut(crate::public_names::ExpandedName<'a>),
    ) {
        let names = self.local_interner();
        self.local_for_each_declared_id_attribute(&mut |name| {
            visit(crate::public_names::ExpandedName {
                namespace: name.namespace.map(|atom| names.resolve(atom)),
                local: names.resolve(name.local),
            });
        });
    }

    fn as_navigator(&self) -> &dyn Navigator {
        self
    }

    fn root(&self) -> NodeRef<'_, dyn Navigator + '_> {
        NodeRef::from_position(self.as_navigator(), self.storage_root())
    }

    fn resolve(
        &self,
        handle: NodeHandle,
    ) -> Result<NodeRef<'_, dyn Navigator + '_>, NodeAccessError> {
        NodeRef::resolve(self.as_navigator(), handle)
    }
}
