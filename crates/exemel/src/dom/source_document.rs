use super::{NodeAccessError, NodeHandle, NodeProvider, NodeStorage};
use crate::{Atom, Declaration, ExpandedName, Interner, NodeKind, QName};
#[cfg(exemel_seeded_hash)]
use ahash::RandomState as IdentityState;
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::cmp::Ordering;
#[cfg(not(exemel_seeded_hash))]
use core::hash::BuildHasherDefault;
#[cfg(any(not(exemel_seeded_hash), test))]
use core::hash::Hasher;
use hashbrown::HashMap;

#[cfg(not(exemel_seeded_hash))]
type IdentityState = BuildHasherDefault<IdentityHasher>;

#[cfg(any(not(exemel_seeded_hash), test))]
#[derive(Default)]
struct IdentityHasher(u64);

#[cfg(any(not(exemel_seeded_hash), test))]
impl Hasher for IdentityHasher {
    // #[gamma::skip(fn_value.zero, fn_value.one, tag="equivalent", reason="The identity map compares full NodeHandles after hashing; a constant hash changes bucket distribution but not identity admission or lookup.")]
    fn finish(&self) -> u64 {
        self.0
    }

    // #[gamma::skip(fn_value.unit, stmt.delete_assign, bitwise.xor_to_and, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag="equivalent", reason="All operations are wrapping or bitwise, so each perturbation still defines a deterministic hash. Full NodeHandle equality resolves collisions; no digest is exposed.")]
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
}

/// A wrapper that gives your own [`NodeProvider`] tree the navigation API of this module.
///
/// `SourceDocument` implements [`Navigator`](super::Navigator), so the reference types, the axes,
/// and the other readers work with it. `Document` and `ReadOnlyDocument` implement `Navigator`
/// directly and do not need this wrapper.
///
/// [`SourceDocument::new`] records the handle of every node and copies each different name once.
/// The wrapper owns or borrows the provider. While the wrapper exists, you cannot get a mutable
/// reference to the provider.
///
/// # Examples
///
/// `Greeting` is the provider from the [`NodeProvider`] example:
///
/// ```
/// # use std::borrow::Cow;
/// #
/// # use exemel::dom::{
/// #     DocumentIdentity, NavigatorExt, NodeAccessError, NodeHandle, NodeProvider, SourceDocument,
/// # };
/// # use exemel::model::{ExpandedName, NodeKind, QName};
/// #
/// # /// The result of a method that returns a link to another node.
/// # type Link = Result<Option<NodeHandle>, NodeAccessError>;
/// #
/// # /// Stores `<greeting>hello</greeting>` as three nodes: the document node (index 0),
/// # /// the element (index 1), and the text (index 2).
/// # struct Greeting {
/// #     identity: DocumentIdentity,
/// #     root: NodeHandle,
/// # }
/// #
/// # impl Greeting {
/// #     fn new() -> Result<Self, NodeAccessError> {
/// #         let identity = DocumentIdentity::new()?;
/// #         let root = identity.handle(0)?;
/// #         Ok(Self { identity, root })
/// #     }
/// #
/// #     /// Checks that `node` is one of the three nodes and returns its index.
/// #     fn index(&self, node: NodeHandle) -> Result<usize, NodeAccessError> {
/// #         self.identity.resolve(node, 3)
/// #     }
/// #
/// #     fn link(&self, index: u32) -> Link {
/// #         self.identity.handle(index).map(Some)
/// #     }
/// # }
/// #
/// # impl NodeProvider for Greeting {
/// #     fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
/// #         for index in 0..3 {
/// #             if let Ok(node) = self.identity.handle(index) {
/// #                 visitor(node);
/// #             }
/// #         }
/// #     }
/// #
/// #     fn root_handle(&self) -> NodeHandle {
/// #         self.root
/// #     }
/// #
/// #     fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
/// #         Ok([NodeKind::Document, NodeKind::Element, NodeKind::Text][self.index(node)?])
/// #     }
/// #
/// #     fn parent(&self, node: NodeHandle) -> Link {
/// #         match self.index(node)? {
/// #             0 => Ok(None),
/// #             1 => self.link(0),
/// #             _ => self.link(1),
/// #         }
/// #     }
/// #
/// #     fn first_child(&self, node: NodeHandle) -> Link {
/// #         match self.index(node)? {
/// #             0 => self.link(1),
/// #             1 => self.link(2),
/// #             _ => Ok(None),
/// #         }
/// #     }
/// #
/// #     // This tree has no siblings, attributes, or namespace nodes.
/// #     fn next_sibling(&self, node: NodeHandle) -> Link {
/// #         self.index(node).map(|_| None)
/// #     }
/// #     fn prev_sibling(&self, node: NodeHandle) -> Link {
/// #         self.index(node).map(|_| None)
/// #     }
/// #     fn first_attribute(&self, node: NodeHandle) -> Link {
/// #         self.index(node).map(|_| None)
/// #     }
/// #     fn next_attribute(&self, node: NodeHandle) -> Link {
/// #         self.index(node).map(|_| None)
/// #     }
/// #     fn first_namespace(&self, node: NodeHandle) -> Link {
/// #         self.index(node).map(|_| None)
/// #     }
/// #     fn next_namespace(&self, node: NodeHandle) -> Link {
/// #         self.index(node).map(|_| None)
/// #     }
/// #
/// #     fn expanded_name(
/// #         &self,
/// #         node: NodeHandle,
/// #     ) -> Result<Option<ExpandedName<'_>>, NodeAccessError> {
/// #         Ok((self.index(node)? == 1).then(|| ExpandedName::local("greeting")))
/// #     }
/// #
/// #     fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError> {
/// #         Ok((self.index(node)? == 1).then(|| QName::local("greeting")))
/// #     }
/// #
/// #     // All three nodes contain the same text.
/// #     fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
/// #         self.index(node).map(|_| Cow::Borrowed("hello"))
/// #     }
/// #
/// #     fn pi_target(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
/// #         self.index(node).map(|_| None)
/// #     }
/// #
/// #     fn namespace_node_name(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
/// #         self.index(node).map(|_| None)
/// #     }
/// #
/// #     fn namespace_binding(
/// #         &self,
/// #         node: NodeHandle,
/// #     ) -> Result<Option<(Option<&str>, &str)>, NodeAccessError> {
/// #         self.index(node).map(|_| None)
/// #     }
/// # }
///
/// let doc = SourceDocument::new(Greeting::new()?)?;
/// let greeting = doc.document_element().ok_or("missing greeting")?;
/// assert_eq!(greeting.local_name(), "greeting");
/// assert_eq!(greeting.as_node().string_value(), "hello");
///
/// // Get the provider back when you no longer navigate.
/// let provider: Greeting = doc.into_provider();
/// assert_eq!(provider.root_handle(), provider.root);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Panics
///
/// Navigation panics if the provider breaks the rules of [`NodeProvider`] after `new` returns. For
/// example, it panics if the provider rejects a node that it reported, or if it returns a handle
/// that `visit_nodes` did not report.
#[derive(Debug)]
pub struct SourceDocument<P> {
    provider: P,
    handles: Vec<NodeHandle>,
    positions: HashMap<NodeHandle, usize, IdentityState>,
    root: usize,
    interner: Interner,
    names: Vec<SourceNames>,
    declared_id_attributes: Vec<ExpandedName>,
}

#[derive(Debug)]
struct SourceNames {
    qname: Option<QName>,
    expanded: Option<ExpandedName>,
    binding: Option<(Option<Atom>, Atom)>,
}

fn intern(names: &mut Interner, value: &str) -> Result<Atom, NodeAccessError> {
    if let Some(atom) = names.get(value) {
        return Ok(atom);
    }
    names
        .try_intern(value)
        .map_err(|_capacity| NodeAccessError::CapacityExceeded {
            resource: "external source names",
        })
}

fn intern_expanded(
    names: &mut Interner,
    name: crate::public_names::ExpandedName<'_>,
) -> Result<ExpandedName, NodeAccessError> {
    Ok(ExpandedName {
        namespace: name
            .namespace
            .map(|value| intern(names, value))
            .transpose()?,
        local: intern(names, name.local)?,
    })
}

fn import_names(
    provider: &impl NodeProvider,
    handle: NodeHandle,
    names: &mut Interner,
) -> Result<SourceNames, NodeAccessError> {
    let qname = provider
        .qname(handle)?
        .map(|name| {
            Ok::<_, NodeAccessError>(QName {
                prefix: name.prefix.map(|value| intern(names, value)).transpose()?,
                local: intern(names, name.local)?,
            })
        })
        .transpose()?;
    let expanded = provider
        .expanded_name(handle)?
        .map(|name| intern_expanded(names, name))
        .transpose()?;
    let binding = provider
        .namespace_binding(handle)?
        .map(|(prefix, uri)| {
            Ok::<_, NodeAccessError>((
                prefix.map(|value| intern(names, value)).transpose()?,
                intern(names, uri)?,
            ))
        })
        .transpose()?;
    Ok(SourceNames {
        qname,
        expanded,
        binding,
    })
}

/// Check that a source with `len` positions has room for one more, so every position fits a `u32`.
fn check_position_capacity(len: usize, limit: usize) -> Result<(), NodeAccessError> {
    if len >= limit {
        return Err(NodeAccessError::CapacityExceeded {
            resource: "external source positions",
        });
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct CollectionLimits {
    positions: usize,
    identities: usize,
    identity_map: usize,
    names: usize,
    declarations: usize,
}

impl CollectionLimits {
    const MAX: Self = Self {
        positions: u32::MAX as usize,
        identities: usize::MAX,
        identity_map: usize::MAX,
        names: usize::MAX,
        declarations: usize::MAX,
    };
}

fn reserve_collection<E>(
    held: usize,
    added: usize,
    limit: usize,
    resource: &'static str,
    reserve: impl FnOnce() -> Result<(), E>,
) -> Result<(), NodeAccessError> {
    if held.checked_add(added).is_none_or(|total| total > limit) {
        return Err(NodeAccessError::CapacityExceeded { resource });
    }
    NodeAccessError::reserved(reserve(), resource)
}

impl<P: NodeProvider> SourceDocument<P> {
    /// Wraps `provider` and records the handles of all its nodes.
    ///
    /// The method calls `visit_nodes` once and reads the names of all nodes. This includes detached
    /// nodes and the nodes of other trees in the provider. See the [type example](SourceDocument).
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if `visit_nodes` reports a handle twice, or if it
    /// does not report the root handle. If the provider rejects a reported handle or a name read
    /// fails, the method returns the error of the provider. Returns
    /// [`NodeAccessError::CapacityExceeded`] if memory runs out, or if the provider has more than
    /// `u32::MAX` nodes.
    pub fn new(provider: P) -> Result<Self, NodeAccessError> {
        Self::with_interner(provider, Interner::new())
    }

    fn with_interner(provider: P, interner: Interner) -> Result<Self, NodeAccessError> {
        Self::with_collection_limits(provider, interner, CollectionLimits::MAX)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "source collection admission and its insertion observers share one transactional construction path"
    )]
    fn with_collection_limits(
        provider: P,
        mut interner: Interner,
        limits: CollectionLimits,
    ) -> Result<Self, NodeAccessError> {
        let mut handles = Vec::with_capacity({
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The initial private handle-vector reservation is not exposed; try_reserve(1) before every insertion preserves the same handle map for every provider.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only the private initial reservation grows by one; each insertion still reserves its own slot.")]
            // #[gamma::skip(literal.int_to_zero, literal.int_to_one, tag="equivalent", reason="Every admitted handle still calls try_reserve(1); reducing this private initial reservation does not omit positions.")]
            128
        });
        let mut positions = HashMap::with_capacity_and_hasher(
            // #[gamma::skip(literal.int_to_zero, literal.int_to_one, literal.int_increment, literal.int_decrement, tag="equivalent", reason="Each insertion independently reserves map storage; this finite initial hint changes no identities or positions.")]
            128,
            IdentityState::default(),
        );
        let mut error = None;
        provider.visit_nodes(&mut |handle| {
            if error.is_some() {
                return;
            }
            let mut admit = || -> Result<(), NodeAccessError> {
                provider.kind(handle)?;
                if positions.contains_key(&handle) {
                    return Err(NodeAccessError::InvalidHandle);
                }
                check_position_capacity(handles.len(), limits.positions)?;
                reserve_collection(
                    handles.len(),
                    1,
                    limits.identities,
                    "external source identities",
                    || {
                        handles.try_reserve(
                            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec12 18ae16c20d3c: asking the private growable handle Vec for two slots instead of one changes only spare capacity. Collection admission still charges exactly the one inserted identity.")]
                            1,
                        )
                    },
                )?;
                reserve_collection(
                    positions.len(),
                    1,
                    limits.identity_map,
                    "external source identity map",
                    || {
                        positions.try_reserve(
                            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec12 debde6f64fd3: asking the private identity HashMap for two slots instead of one changes only spare buckets; the checked identity-map budget still charges one actual key.")]
                            1,
                        )
                    },
                )?;
                #[cfg(all(test, feature = "std"))]
                {
                    tests::record_reservation(
                        "external source identities",
                        handles.len(),
                        handles.capacity(),
                    );
                    tests::record_reservation(
                        "external source identity map",
                        positions.len(),
                        positions.capacity(),
                    );
                };
                positions.insert(handle, handles.len());
                handles.push(handle);
                Ok(())
            };
            error = admit().err();
        });
        if let Some(error) = error {
            return Err(error);
        }
        let root = positions
            .get(&provider.root_handle())
            .copied()
            .ok_or(NodeAccessError::InvalidHandle)?;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dropping private spare handle capacity changes no retained positions or identities.")]
        handles.shrink_to_fit();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The private identity map has the same keys and positions before and after releasing spare buckets.")]
        positions.shrink_to_fit();
        let mut names = Vec::new();
        reserve_collection(
            names.len(),
            handles.len(),
            limits.names,
            "external source name map",
            || names.try_reserve_exact(handles.len()),
        )?;
        for &handle in &handles {
            names.push(import_names(&provider, handle, &mut interner)?);
        }
        let mut declared_id_attributes = Vec::new();
        let mut declaration_error = None;
        provider.for_each_declared_id_attribute(&mut |name| {
            if declaration_error.is_some() {
                return;
            }
            let mut add = || {
                reserve_collection(
                    declared_id_attributes.len(),
                    1,
                    limits.declarations,
                    "external source ID declarations",
                    || {
                        declared_id_attributes.try_reserve(
                            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec12 f8ff6621b107: two reserved slots rather than one only changes spare Vec capacity. Exactly one ID declaration is checked and appended per callback.")]
                            1,
                        )
                    },
                )?;
                #[cfg(all(test, feature = "std"))]
                tests::record_reservation(
                    "external source ID declarations",
                    declared_id_attributes.len(),
                    declared_id_attributes.capacity(),
                );
                declared_id_attributes.push(intern_expanded(&mut interner, name)?);
                Ok::<_, NodeAccessError>(())
            };
            declaration_error = add().err();
        });
        if let Some(error) = declaration_error {
            return Err(error);
        }
        Ok(Self {
            provider,
            handles,
            positions,
            root,
            interner,
            names,
            declared_id_attributes,
        })
    }

    /// Returns a shared reference to the provider.
    ///
    /// The recorded handles do not change.
    pub fn provider(&self) -> &P {
        &self.provider
    }

    /// Consumes the wrapper and returns the provider.
    pub fn into_provider(self) -> P {
        self.provider
    }

    fn position(&self, handle: NodeHandle) -> usize {
        *self
            .positions
            .get(&handle)
            .expect("NodeProvider returned an unenumerated node identity")
    }
}

macro_rules! read_value {
    ($($local:ident => $method:ident -> $result:ty;)*) => {$(
        fn $local(&self, position: usize) -> $result {
            self.provider.$method(self.handles[position])
                .expect("NodeProvider rejected an admitted node")
        }
    )*};
}

macro_rules! read_link {
    ($($local:ident => $method:ident;)*) => {$(
        fn $local(&self, position: usize) -> Option<usize> {
            self.provider.$method(self.handles[position])
                .expect("NodeProvider rejected an admitted node")
                .map(|handle| self.position(handle))
        }
    )*};
}

impl<P: NodeProvider> NodeStorage for SourceDocument<P> {
    fn local_len(&self) -> usize {
        self.handles.len()
    }

    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        self.positions
            .get(&handle)
            .copied()
            .ok_or(NodeAccessError::InvalidHandle)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        self.handles[position]
    }
    fn local_root(&self) -> usize {
        self.root
    }
    fn local_interner(&self) -> &Interner {
        &self.interner
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        self.names[c].qname
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.names[c].expanded
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.names[c].binding
    }
    read_value! {
        local_kind => kind -> NodeKind;
        local_string_value => string_value -> Cow<'_, str>;
        local_pi_target => pi_target -> Option<&str>;
        local_namespace_node_name => namespace_node_name -> Option<&str>;
        local_doctype_info => doctype_info -> Option<(&str, Option<&str>, Option<&str>)>;
    }
    read_link! {
        local_parent => parent;
        local_first_child => first_child;
        local_next_sibling => next_sibling;
        local_prev_sibling => prev_sibling;
        local_first_attribute => first_attribute;
        local_next_attribute => next_attribute;
        local_first_namespace => first_namespace;
        local_next_namespace => next_namespace;
    }
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.provider
            .same_node(self.handles[a], self.handles[b])
            .expect("NodeProvider rejected admitted comparison operands")
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        self.provider
            .document_order(self.handles[a], self.handles[b])
            .expect("NodeProvider rejected admitted comparison operands")
    }
    fn local_base_uri(&self) -> Option<&str> {
        self.provider.base_uri()
    }
    fn local_declaration(&self) -> Option<&Declaration> {
        self.provider.declaration()
    }
    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.provider.is_unparsed_entity(name)
    }
    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.provider.unparsed_entity_uri(name)
    }
    fn local_for_each_unparsed_entity(&self, visitor: &mut dyn FnMut(&str, &str)) {
        self.provider.for_each_unparsed_entity(visitor);
    }
    fn local_for_each_declared_id_attribute(&self, visitor: &mut dyn FnMut(ExpandedName)) {
        for &name in &self.declared_id_attributes {
            visitor(name);
        }
    }
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.provider
            .element_by_id(id)
            .expect("NodeProvider failed an ID lookup")
            .map(|handle| self.position(handle))
    }
    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        self.provider
            .element_by_id_in(self.handles[context], id)
            .expect("NodeProvider rejected an admitted ID context")
            .map(|handle| self.position(handle))
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    #[cfg(feature = "std")]
    use crate::dom::Navigator;
    use crate::dom::{DocumentIdentity, NavigatorExt};
    #[cfg(not(exemel_seeded_hash))]
    use alloc::collections::BTreeSet;
    use alloc::string::String;
    #[cfg(feature = "std")]
    use core::cell::RefCell;
    use core::ptr;

    #[cfg(feature = "std")]
    std::thread_local! {
        static RESERVATION_GAPS: RefCell<Option<Vec<&'static str>>> =
            const { RefCell::new(None) };
    }

    #[cfg(feature = "std")]
    pub(super) fn record_reservation(resource: &'static str, held: usize, capacity: usize) {
        if held == capacity {
            RESERVATION_GAPS.with_borrow_mut(|gaps| {
                if let Some(gaps) = gaps {
                    gaps.push(resource);
                }
            });
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn checked_reservations_cover_growth_before_every_infallible_insertion() {
        let provider = Provider {
            handles: DocumentIdentity::new().expect("identity"),
            nodes: 1024,
            extra_names: true,
            reject: None,
        };
        RESERVATION_GAPS.with_borrow_mut(|gaps| *gaps = Some(Vec::new()));
        let source = SourceDocument::new(provider);
        let gaps = RESERVATION_GAPS.with_borrow_mut(|gaps| gaps.take().expect("observation"));
        let source = source.expect("source");
        assert_eq!(source.root().children().count(), 1023);
        assert_eq!(source.declared_id_attributes.len(), 2);
        assert!(
            gaps.is_empty(),
            "insertion would allocate outside its recoverable try_reserve boundary: {gaps:?}"
        );
    }

    #[test]
    fn identity_hasher_fallback_executes_the_actual_wrapping_algorithm() {
        let mut hasher = IdentityHasher::default();
        assert_eq!(hasher.finish(), 0);
        hasher.write(&[1, 2, 255]);
        let first = 1_u64.wrapping_mul(0x100_0000_01b3);
        let second = (first ^ 2).wrapping_mul(0x100_0000_01b3);
        let expected = (second ^ 255).wrapping_mul(0x100_0000_01b3);
        assert_eq!(hasher.finish(), expected);
    }

    #[test]
    fn all_external_collections_return_their_own_budget_errors_at_the_boundary() {
        let provider = || Provider {
            handles: DocumentIdentity::new().expect("identity"),
            nodes: 3,
            extra_names: true,
            reject: None,
        };
        let exact = CollectionLimits {
            positions: 3,
            identities: 3,
            identity_map: 3,
            names: 3,
            declarations: 2,
        };
        SourceDocument::with_collection_limits(provider(), Interner::new(), exact)
            .expect("exact collection budgets");
        for (resource, limits) in [
            (
                "external source positions",
                CollectionLimits {
                    positions: 2,
                    ..exact
                },
            ),
            (
                "external source identities",
                CollectionLimits {
                    identities: 2,
                    ..exact
                },
            ),
            (
                "external source identity map",
                CollectionLimits {
                    identity_map: 2,
                    ..exact
                },
            ),
            (
                "external source name map",
                CollectionLimits { names: 2, ..exact },
            ),
            (
                "external source ID declarations",
                CollectionLimits {
                    declarations: 1,
                    ..exact
                },
            ),
        ] {
            let result =
                SourceDocument::with_collection_limits(provider(), Interner::new(), limits);
            assert!(
                matches!(result, Err(NodeAccessError::CapacityExceeded { resource: actual }) if actual == resource)
            );
        }
        let mut storage = Vec::<u64>::new();
        assert_eq!(
            reserve_collection(0, usize::MAX, usize::MAX, "overflow", || storage
                .try_reserve(usize::MAX)),
            Err(NodeAccessError::CapacityExceeded {
                resource: "overflow"
            })
        );
        assert_eq!(
            reserve_collection(usize::MAX, 1, usize::MAX, "sum", || Ok::<_, ()>(())),
            Err(NodeAccessError::CapacityExceeded { resource: "sum" })
        );
    }

    struct Provider {
        handles: DocumentIdentity,
        nodes: u32,
        extra_names: bool,
        reject: Option<&'static str>,
    }

    #[test]
    fn external_metadata_failures_are_returned_without_panicking() {
        for field in ["expanded", "binding"] {
            let provider = Provider {
                handles: DocumentIdentity::new().expect("identity"),
                nodes: 3,
                extra_names: false,
                reject: Some(field),
            };
            assert!(matches!(
                SourceDocument::new(provider),
                Err(NodeAccessError::InvalidMetadata)
            ));
        }
    }

    impl Provider {
        fn position(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
            self.handles.resolve(handle, self.nodes as usize)
        }

        fn handle(&self, position: u32) -> NodeHandle {
            self.handles.handle(position).expect("fixture identity")
        }
    }

    macro_rules! no_link {
        ($($method:ident),*) => {$(
            fn $method(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
                self.position(node)?;
                Ok(None)
            }
        )*};
    }

    impl NodeProvider for Provider {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
            for position in 0..self.nodes {
                visitor(self.handle(position));
            }
        }

        fn root_handle(&self) -> NodeHandle {
            self.handle(0)
        }

        fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
            Ok(if self.position(node)? == 0 {
                NodeKind::Document
            } else {
                NodeKind::Element
            })
        }

        fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
            Ok((self.position(node)? > 0).then(|| self.handle(0)))
        }

        fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
            Ok((self.position(node)? == 0).then(|| self.handle(1)))
        }

        fn next_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
            let position = u32::try_from(self.position(node)?).expect("fixture position");
            Ok((position > 0 && position + 1 < self.nodes).then(|| self.handle(position + 1)))
        }

        no_link! {
            prev_sibling, first_attribute, next_attribute, first_namespace, next_namespace
        }

        fn expanded_name(
            &self,
            node: NodeHandle,
        ) -> Result<Option<crate::public_names::ExpandedName<'_>>, NodeAccessError> {
            if self.reject == Some("expanded") {
                return Err(NodeAccessError::InvalidMetadata);
            }
            Ok((self.position(node)? > 0)
                .then(|| crate::public_names::ExpandedName::new(Some("urn:shared"), "item")))
        }

        fn qname(
            &self,
            node: NodeHandle,
        ) -> Result<Option<crate::public_names::QName<'_>>, NodeAccessError> {
            Ok((self.position(node)? > 0)
                .then(|| crate::public_names::QName::prefixed("p", "item")))
        }

        fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
            self.position(node)?;
            Ok(Cow::Borrowed(""))
        }

        fn pi_target(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
            self.position(node)?;
            Ok(None)
        }

        fn namespace_node_name(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
            self.position(node)?;
            Ok(None)
        }

        fn namespace_binding(
            &self,
            node: NodeHandle,
        ) -> Result<Option<(Option<&str>, &str)>, NodeAccessError> {
            if self.reject == Some("binding") {
                return Err(NodeAccessError::InvalidMetadata);
            }
            Ok((self.extra_names && self.position(node)? == 2)
                .then_some((Some("q"), "urn:binding")))
        }

        fn for_each_declared_id_attribute<'a>(
            &'a self,
            visitor: &mut dyn FnMut(crate::public_names::ExpandedName<'a>),
        ) {
            if self.extra_names {
                visitor(crate::public_names::ExpandedName::new(
                    Some("urn:id"),
                    "key",
                ));
                visitor(crate::public_names::ExpandedName::new(None, "other"));
            }
        }

        fn is_unparsed_entity(&self, name: &str) -> bool {
            matches!(name, "image" | "logo")
        }

        fn unparsed_entity_uri(&self, name: &str) -> Option<&str> {
            match name {
                "image" => Some("asset.png"),
                "logo" => Some("logo.svg"),
                _ => None,
            }
        }

        fn for_each_unparsed_entity(&self, visitor: &mut dyn FnMut(&str, &str)) {
            visitor("image", "asset.png");
            visitor("logo", "logo.svg");
        }
    }

    #[test]
    fn borrowed_providers_preserve_entity_and_declared_id_metadata_through_navigation() {
        let provider = Provider {
            handles: DocumentIdentity::new().expect("identity"),
            nodes: 3,
            extra_names: true,
            reject: None,
        };
        let document = SourceDocument::new(&provider).expect("borrowed provider");
        let mut declarations = Vec::new();
        crate::dom::Navigator::for_each_declared_id_attribute(&document, &mut |name| {
            declarations.push((name.namespace.map(String::from), String::from(name.local)));
        });
        assert_eq!(
            declarations,
            [
                (Some("urn:id".into()), "key".into()),
                (None, "other".into())
            ]
        );
        let namespace_view = crate::dom::NamespaceAxisView::new(&document).expect("namespace view");
        let mut view_declarations = Vec::new();
        crate::dom::Navigator::for_each_declared_id_attribute(&namespace_view, &mut |name| {
            view_declarations.push((name.namespace.map(String::from), String::from(name.local)));
        });
        assert_eq!(view_declarations, declarations);
        let mut entities = Vec::new();
        crate::dom::Navigator::for_each_unparsed_entity(&document, &mut |name, uri| {
            entities.push((String::from(name), String::from(uri)));
        });
        assert_eq!(
            entities,
            [
                ("image".into(), "asset.png".into()),
                ("logo".into(), "logo.svg".into())
            ]
        );
        for (name, uri) in entities {
            assert!(crate::dom::Navigator::is_unparsed_entity(&document, &name));
            assert_eq!(
                crate::dom::Navigator::unparsed_entity_uri(&document, &name),
                Some(uri.as_str())
            );
        }
        assert!(!crate::dom::Navigator::is_unparsed_entity(
            &document, "missing"
        ));
        #[cfg(feature = "readonly-dom")]
        {
            let copied =
                crate::dom::ReadOnlyDocument::from_document(&document).expect("copy metadata");
            assert_eq!(
                crate::dom::Navigator::unparsed_entity_uri(&copied, "image"),
                Some("asset.png")
            );
        }
    }

    #[test]
    fn declared_id_import_errors_are_not_lost_after_all_node_names_were_admitted() {
        let provider = Provider {
            handles: DocumentIdentity::new().expect("identity"),
            nodes: 3,
            extra_names: true,
            reject: None,
        };
        let mut interner = Interner::new();
        // The second declaration must succeed if the first error is incorrectly overwritten.
        for name in ["p", "item", "urn:shared", "q", "urn:binding", "other"] {
            interner.intern(name);
        }
        interner.set_capacity_limits(interner.len(), interner.stored_bytes());
        assert!(matches!(
            SourceDocument::with_interner(provider, interner),
            Err(NodeAccessError::CapacityExceeded { .. })
        ));
    }

    #[test]
    fn positions_stop_at_the_last_u32() {
        let limit = u32::MAX as usize;
        assert_eq!(check_position_capacity(limit - 1, limit), Ok(()));
        assert_eq!(
            check_position_capacity(limit, limit),
            Err(NodeAccessError::CapacityExceeded {
                resource: "external source positions"
            })
        );
    }

    #[cfg(not(exemel_seeded_hash))]
    #[test]
    fn identity_hashes_distribute_sequential_retained_handles_instead_of_one_collision_chain() {
        use core::hash::Hash;
        let identity = DocumentIdentity::new().expect("identity");
        let mut hashes = BTreeSet::new();
        for position in 0..256 {
            let handle = identity.handle(position).expect("retained position");
            let mut hasher = IdentityHasher::default();
            handle.hash(&mut hasher);
            hashes.insert(hasher.finish());
        }
        assert!(
            hashes.len() >= 240,
            "only {} distinct handle hashes",
            hashes.len()
        );
    }

    #[test]
    fn external_names_share_one_private_atom_and_text_allocation() {
        let provider = Provider {
            handles: DocumentIdentity::new().expect("fixture identity source"),
            nodes: 3,
            extra_names: false,
            reject: None,
        };
        let document = SourceDocument::new(provider).expect("valid provider");
        assert_eq!(document.names[1].qname, document.names[2].qname);
        assert_eq!(document.names[1].expanded, document.names[2].expanded);
        let element = document.document_element().expect("first element");
        let sibling = element
            .as_node()
            .next_sibling()
            .and_then(super::super::NodeRef::as_element)
            .expect("second element");
        assert!(ptr::eq(
            element.qname().local.as_ptr(),
            sibling.expanded_name().local.as_ptr()
        ));
        assert_eq!(
            element.qname(),
            crate::public_names::QName::prefixed("p", "item")
        );
    }

    #[test]
    fn every_external_name_counts_against_the_name_capacity() {
        let mut failures = 0;
        let document = loop {
            let mut names = Interner::new();
            names.set_capacity_limits(names.len() + failures, usize::MAX);
            let provider = Provider {
                handles: DocumentIdentity::new().expect("fixture identity source"),
                nodes: 3,
                extra_names: true,
                reject: None,
            };
            match SourceDocument::with_interner(provider, names) {
                Ok(document) => break document,
                Err(error) => {
                    assert_eq!(
                        error,
                        NodeAccessError::CapacityExceeded {
                            resource: "external source names"
                        }
                    );
                    failures += 1;
                }
            }
        };
        // p, item, urn:shared, q, urn:binding, urn:id, key, and other.
        assert_eq!(failures, 8);
        let binding = document.names[2].binding.expect("namespace binding");
        assert_eq!(document.interner.resolve(binding.1), "urn:binding");
        let declared: Vec<_> = document
            .declared_id_attributes
            .iter()
            .map(|name| {
                (
                    name.namespace.map(|atom| document.interner.resolve(atom)),
                    document.interner.resolve(name.local),
                )
            })
            .collect();
        assert_eq!(declared, [(Some("urn:id"), "key"), (None, "other")]);
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn local_same_node_compares_positions_exactly() {
        let provider = Provider {
            handles: DocumentIdentity::new().expect("identity"),
            nodes: 3,
            extra_names: false,
            reject: None,
        };
        let document = SourceDocument::new(provider).expect("source document");
        assert!(document.local_same_node(0, 0));
        assert!(!document.local_same_node(0, 1));
        assert!(document.local_same_node(1, 1));
        assert_eq!(document.local_document_order(0, 0), Ordering::Equal);
        assert_eq!(document.local_document_order(0, 1), Ordering::Less);
        assert_eq!(document.local_document_order(1, 0), Ordering::Greater);
        assert_eq!(document.local_document_order(2, 2), Ordering::Equal);
    }
}
