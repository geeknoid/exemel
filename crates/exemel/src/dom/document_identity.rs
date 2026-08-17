use super::doc_tag::DocTag;
use super::{NodeAccessError, NodeHandle};

/// The identity of one document, which makes and checks the handles of its nodes.
///
/// You need this type only if you write your own [`NodeProvider`](super::NodeProvider). Give each
/// of your trees one identity. Make the handle of each node with [`Self::handle`], and look a
/// handle up again with [`Self::resolve`]. A handle from another identity is then rejected, so
/// one tree never reads a node of another tree by mistake.
///
/// Each call to [`Self::new`] makes a different identity. You cannot clone an identity or choose
/// its value. Moving an identity keeps it. Keep the index of each node stable, and never give the
/// index of a removed node to a new node.
///
/// # Examples
///
/// ```
/// use exemel::dom::{DocumentIdentity, NodeAccessError};
///
/// let identity = DocumentIdentity::new()?;
/// let node = identity.handle(0)?;
/// assert_eq!(identity.resolve(node, 1)?, 0);
///
/// // Another identity rejects the handle.
/// let other = DocumentIdentity::new()?;
/// assert_eq!(other.resolve(node, 1), Err(NodeAccessError::InvalidHandle));
/// # Ok::<(), NodeAccessError>(())
/// ```
#[derive(Debug)]
pub struct DocumentIdentity {
    tag: DocTag,
}

impl DocumentIdentity {
    /// Returns an identity that this linked copy of Exemel never used before.
    ///
    /// All documents from this copy share one counter. Other crate versions can have
    /// separate counters and distinct [`NodeHandle`] types.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::DocumentIdentity;
    ///
    /// let first = DocumentIdentity::new()?;
    /// let second = DocumentIdentity::new()?;
    /// assert_ne!(first.handle(0)?, second.handle(0)?);
    /// # Ok::<(), exemel::dom::NodeAccessError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if this counter runs out of identities.
    pub fn new() -> Result<Self, NodeAccessError> {
        Ok(Self {
            tag: DocTag::mint()?,
        })
    }

    /// Returns the handle for the node at `index` in this identity's tree.
    ///
    /// This method does not make a node, and it does not check that the index exists.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::{DocumentIdentity, NodeAccessError};
    ///
    /// let identity = DocumentIdentity::new()?;
    /// let handle = identity.handle(3)?;
    /// assert_eq!(identity.resolve(handle, 10)?, 3);
    /// assert_eq!(identity.handle(u32::MAX), Err(NodeAccessError::InvalidHandle));
    /// # Ok::<(), NodeAccessError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if `index` is `u32::MAX`. The handle format
    /// keeps that value for itself.
    pub fn handle(&self, index: u32) -> Result<NodeHandle, NodeAccessError> {
        if index == u32::MAX {
            return Err(NodeAccessError::InvalidHandle);
        }
        Ok(NodeHandle::new(index, self.tag))
    }

    /// Returns the index of `handle` in a tree that has `node_count` index positions.
    ///
    /// Call this method before you use a handle to read your storage. It checks that the handle
    /// is from this identity and that its index is less than `node_count`. If your storage has
    /// gaps, also check that a node exists at the returned index.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::{DocumentIdentity, NodeAccessError};
    ///
    /// let identity = DocumentIdentity::new()?;
    /// let handle = identity.handle(5)?;
    /// assert_eq!(identity.resolve(handle, 6)?, 5);
    ///
    /// // The index is outside a tree with five positions.
    /// assert_eq!(identity.resolve(handle, 5), Err(NodeAccessError::InvalidHandle));
    /// # Ok::<(), NodeAccessError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle is from another identity, or if
    /// its index is not less than `node_count`.
    pub fn resolve(&self, handle: NodeHandle, node_count: usize) -> Result<usize, NodeAccessError> {
        if !handle.belongs_to(self.tag) || handle.index() >= node_count {
            return Err(NodeAccessError::InvalidHandle);
        }
        Ok(handle.index())
    }
}
