macro_rules! mutable_navigation {
    ($($borrow:ident, $consume:ident);* $(;)?) => {
        $(
            #[doc = concat!(
                "Returns a [`NodeMut`](super::NodeMut) view of the `",
                stringify!($borrow),
                "` of this node, or `None` if it does not exist."
            )]
            ///
            /// The returned view reborrows the document. This view becomes usable again when the
            /// returned view ends.
            pub fn $borrow(&mut self) -> Option<NodeMut<'_>> {
                self.node.$borrow()
            }

            #[doc = concat!(
                "Moves to the `",
                stringify!($borrow),
                "` of this node and returns a [`NodeMut`](super::NodeMut) view of it."
            )]
            ///
            /// # Errors
            ///
            /// Returns this typed view unchanged as `Err` if the target node does not exist.
            pub fn $consume(self) -> Result<NodeMut<'a>, Self> {
                self.node.$consume().map_err(Self::new)
            }
        )*
    };
}

pub(super) use mutable_navigation;
