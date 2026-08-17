use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::{Atom, ExpandedName, Interner, NodeKind, QName};

use super::node_index::NodeIndex;
use super::storage_access::ACCESS;
use super::storage_interface::storage_interface;
use super::{Navigator, NodeAccessError, NodeHandle, SourceNodes};

macro_rules! read_methods {
    (
        storage {
            $($(#[$storage_attr:meta])*
              fn $name:ident => $gate:ident => $local:ident
                ($($arg:ident: $ty:ty),*) $(-> $result:ty)?;)*
        }
        metadata { $($metadata:tt)* }
    ) => {
        $(
            $(#[$storage_attr])*
            #[inline(always)]
            fn $name(&self, $($arg: $ty),*) $(-> $result)? {
                self.$gate(ACCESS, $($arg),*)
            }
        )*
    };
}

/// Position-based access available only inside the crate.
pub(crate) trait NodeRead: Navigator {
    storage_interface!(read_methods);

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn storage_same_node(&self, a: usize, b: usize) -> bool {
        self.__storage_same_node(ACCESS, a, b)
    }

    #[cfg(feature = "xpath")]
    fn storage_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<SourceNodes<'_>> {
        self.__storage_descendant_elements_named(ACCESS, c, name, include_self)
    }

    /// Sort `handles` into document order as one batch, or return `false` without reordering them.
    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn storage_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        self.__storage_sort_document_order(ACCESS, handles)
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn storage_sort_dedup(&self, handles: &mut Vec<NodeHandle>) {
        if !self.storage_sort_document_order(handles) {
            let compare = |a, b| {
                #[cfg(all(test, feature = "std"))]
                super::campaign_work::record(super::campaign_work::Work::DedupComparison);
                self.storage_document_order(
                    self.storage_resolve(a)
                        .expect("valid retained node identity"),
                    self.storage_resolve(b)
                        .expect("valid retained node identity"),
                )
            };
            if !handles
                .windows(2)
                .all(|pair| compare(pair[0], pair[1]) != Ordering::Greater)
            {
                #[cfg(all(test, feature = "std"))]
                super::campaign_work::record(super::campaign_work::Work::DedupSort);
                handles.sort_by(|&a, &b| compare(a, b));
            }
        }
        handles.dedup();
    }

    /// Check that every handle resolves, failing with the first resolution error.
    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn storage_validate_handles(
        &self,
        handles: &[NodeHandle],
    ) -> Result<(), super::NodeAccessError> {
        self.__storage_validate_handles(ACCESS, handles)
    }

    /// Observe later edits to this source.
    #[cfg(feature = "dsig")]
    fn storage_edit_observer(&self) -> crate::dom::EditObserver {
        self.__storage_edit_observer(ACCESS)
    }

    /// The native store behind this source, if it is one.
    #[cfg(feature = "schematron")]
    fn storage_native_store(&self) -> Option<super::NativeStore<'_>> {
        self.__storage_native_store(ACCESS)
    }

    /// The source's validation stamp, if it promises never to drop an admitted handle.
    #[cfg(any(feature = "xslt", feature = "xsd"))]
    fn storage_validation_stamp(&self) -> Option<NodeHandle> {
        self.__storage_validation_stamp(ACCESS)
    }
}

impl<N: Navigator + ?Sized> NodeRead for N {}
