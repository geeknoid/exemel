use super::LegacyNavigator;
#[cfg(all(
    test,
    any(
        feature = "xsd",
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
use super::NavigatorAttributes;
#[cfg(all(
    test,
    any(
        feature = "schematron",
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
use super::NavigatorChildren;
#[cfg(all(test, any(feature = "readwrite-dom", feature = "xsd")))]
use super::NavigatorDescendants;
#[cfg(all(
    test,
    any(
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
use super::NavigatorNamespaces;
use super::NodeHandle;
#[cfg(any(all(test, feature = "readwrite-dom"), feature = "xslt"))]
use super::NodeSource;
#[cfg(all(
    test,
    any(
        feature = "schematron",
        feature = "xsd",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
use crate::NodeKind;
#[cfg(any(all(test, feature = "readwrite-dom"), feature = "xslt"))]
use alloc::vec::Vec;
#[cfg(all(
    test,
    any(
        feature = "readwrite-dom",
        feature = "xsd",
        feature = "schematron",
        feature = "xslt"
    )
))]
use core::fmt;
#[cfg(all(
    test,
    any(feature = "readwrite-dom", feature = "xsd", feature = "schematron")
))]
use core::iter::FusedIterator;
#[cfg(all(
    test,
    any(
        feature = "schematron",
        feature = "xsd",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
use core::iter::from_fn;
pub(crate) trait LegacyNavigatorExt: LegacyNavigator {
    /// Sort, deduplicate, and return nodes in document order.
    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xslt"))]
    fn cursor_in_document_order<I: IntoIterator<Item = NodeHandle>>(
        &self,
        iter: I,
    ) -> Vec<NodeHandle> {
        let mut nodes: Vec<NodeHandle> = iter.into_iter().collect();
        self.storage_validate_handles(&nodes)
            .expect("valid retained node identity");
        self.storage_sort_dedup(&mut nodes);
        nodes
    }

    /// A lazy iterator over the descendants of `n` in document order (excluding `n`).
    ///
    /// Collect it if you need a snapshot that outlives the borrow.
    #[inline]
    #[cfg(all(test, any(feature = "readwrite-dom", feature = "xsd")))]
    fn cursor_descendants(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        NavigatorDescendants::new(self, n)
    }

    /// The child nodes of `n`, in document order.
    #[cfg(all(
        test,
        any(
            feature = "schematron",
            feature = "xslt",
            all(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))]
    fn cursor_children(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        NavigatorChildren::new(self, self.cursor_first_child(n))
    }

    /// The child *element* nodes of `n`, in document order.
    #[rustfmt::skip]
    #[cfg(all(
        test,
        any(
            feature = "schematron",
            feature = "xsd",
            all(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))]
    fn cursor_child_elements(&self, n: NodeHandle) -> impl Iterator<Item = NodeHandle> + '_ {
        let mut cur = self.cursor_first_child(n);
        from_fn(move || {
            while let Some(c) = cur {
                cur = self.cursor_next_sibling(c);
                if self.kind(c) == NodeKind::Element { return Some(c); }
            }
            None
        })
    }

    /// The attribute nodes of element `n`.
    #[inline]
    #[cfg(all(
        test,
        any(
            feature = "xsd",
            feature = "xslt",
            all(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))]
    fn cursor_attributes(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        NavigatorAttributes::new(self, self.cursor_first_attribute(n))
    }

    /// The namespace nodes declared directly on element `n`.
    #[cfg(all(
        test,
        any(
            feature = "xslt",
            all(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))]
    fn cursor_namespaces(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        NavigatorNamespaces::new(self, self.cursor_first_namespace(n))
    }
}
impl<T: LegacyNavigator + ?Sized> LegacyNavigatorExt for T {}
