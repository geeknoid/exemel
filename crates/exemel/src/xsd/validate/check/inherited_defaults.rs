use super::inherited_default::InheritedDefault;
use super::inherited_defaults_view::InheritedDefaultsView;
use crate::dom::{Navigator, NodeHandle, NodeRef, NodeSource};
use crate::interner::Interner;
use crate::{ExpandedName, QName, XML_NS_URI};
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;

/// The defaulted inheritable attributes in the inherited set, held as attribute nodes that an
/// [`InheritedDefaultsView`] adds to the instance.
///
/// The entries form a stack in ancestor order, like the checker's inherited attributes, which
/// hold their handles. Entries whose handles the inherited attributes no longer hold stay until
/// [`InheritedDefaults::retain_live`] drops them.
#[derive(Default)]
pub(super) struct InheritedDefaults {
    /// The identity of the added nodes, minted with the first entry.
    identity: Option<NodeHandle>,
    /// The number of instance positions, which come before the added nodes.
    base_len: usize,
    /// The instance names followed by the names of the added nodes, cloned with the first entry.
    names: Option<Interner>,
    entries: Vec<InheritedDefault>,
}

impl InheritedDefaults {
    /// Drop the entries whose handles `inherited` no longer holds, which follow those it holds.
    pub(super) fn retain_live(&mut self, inherited: &[NodeHandle]) {
        let Some(identity) = self.identity else {
            return;
        };
        let live = inherited
            .iter()
            .filter(|handle| handle.same_provenance(identity))
            .count();
        self.entries.truncate(live);
    }

    /// Add an attribute `local` in `namespace` with `value` to `owner`, and return its handle.
    ///
    /// # Errors
    /// Returns a capacity error when the node or its names do not fit.
    pub(super) fn push<N: Navigator + ?Sized>(
        &mut self,
        owner: NodeRef<'_, N>,
        namespace: Option<&Arc<str>>,
        local: &CompactString,
        value: &str,
    ) -> crate::Result<NodeHandle> {
        let document = owner.document();
        let identity = if let Some(identity) = self.identity {
            identity
        } else {
            self.base_len = document.storage_len();
            *self.identity.insert(NodeHandle::fresh_owner()?)
        };
        let index = self
            .base_len
            .checked_add(self.entries.len())
            .and_then(|index| u32::try_from(index).ok())
            .filter(|&index| index < u32::MAX)
            .ok_or_else(|| {
                crate::Error::capacity_exceeded(crate::Position::START)
                    .with_context("inherited attribute capacity exceeded")
            })?;
        let prefix = namespace.and_then(|namespace| attribute_prefix(owner, namespace));
        let names = self
            .names
            .get_or_insert_with(|| document.interner().clone());
        let local_atom = names.try_intern(local)?;
        let namespace_atom = namespace
            .map(|namespace| names.try_intern(namespace))
            .transpose()?;
        let prefix =
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="attribute_prefix returns an existing in-scope namespace prefix, hence an atom already in the document interner cloned into names, or the preinterned reserved xml atom. try_intern finds that existing atom without consuming capacity.")]
            prefix.map(|prefix| names.try_intern(prefix)).transpose()?;
        self.entries.push(InheritedDefault {
            owner: owner.position(),
            namespace: namespace.cloned(),
            local: local.clone(),
            name: ExpandedName::new(namespace_atom, local_atom),
            qname: QName {
                prefix,
                local: local_atom,
            },
            value: CompactString::from(value),
        });
        Ok(identity.with_index(index))
    }

    /// The entry that `handle` identifies, or `None` for an instance node.
    pub(super) fn get(&self, handle: NodeHandle) -> Option<&InheritedDefault> {
        if !handle.same_provenance(self.identity?) {
            return None;
        }
        self.entries.get(handle.index().checked_sub(self.base_len)?)
    }

    /// Whether `handles` hold an added node.
    // #[gamma::skip(fn_value.bool_true, tag="equivalent", reason="This only selects the optional inherited-defaults navigator. If defaults were never initialized evaluate_with_defaults returns None and uses the original navigator; otherwise the view forwards every native handle unchanged when no added handle is present.")]
    pub(super) fn any_added(&self, handles: &[NodeHandle]) -> bool {
        self.identity.is_some_and(|identity| {
            handles
                .iter()
                .any(|handle| handle.same_provenance(identity))
        })
    }

    /// The instance `document` with the current entries as attribute nodes, or `None` before the
    /// first entry.
    pub(super) fn view<'v, N: Navigator + ?Sized>(
        &'v self,
        document: &'v N,
    ) -> Option<InheritedDefaultsView<'v, N>> {
        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The only production caller is evaluate_with_defaults, entered after inherits_defaults proves a live added handle; a successfully pushed entry proves identity and the cloned name table both exist.")]
        Some(InheritedDefaultsView::new(
            document,
            self.identity?,
            self.base_len,
            self.names.as_ref()?,
            &self.entries,
        ))
    }
}

/// A non-empty prefix bound to `namespace` in the scope of `owner`.
fn attribute_prefix<'a, N: Navigator + ?Sized>(
    owner: NodeRef<'a, N>,
    namespace: &str,
) -> Option<&'a str> {
    if namespace == XML_NS_URI {
        return Some("xml");
    }
    let mut found = None;
    (
        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The sole production caller push_inherited_defaults supplies the element currently being validated, so this owner always is an element.")]
        owner.as_element()?
    )
    .for_each_namespace_in_scope(|binding| {
        #[cfg(test)]
        tests::PREFIX_BINDING_VISITS.with(|visits| visits.set(visits.get() + 1));
        if found.is_none()
            && binding.uri() == namespace
            && let Some(prefix) = binding.prefix().filter(|prefix| !prefix.is_empty())
        {
            found = Some(prefix);
        }
    });
    found
}

#[cfg(test)]
impl InheritedDefaults {
    /// Defaults with no position left for an added node.
    pub(super) fn exhausted() -> Self {
        Self {
            identity: Some(NodeHandle::fresh_owner().expect("identity")),
            base_len: u32::MAX as usize,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ReadOnlyDocument;
    use crate::stream::adapters::StringEventReader;
    use core::cell::Cell;

    std::thread_local! {
        pub(super) static PREFIX_BINDING_VISITS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn dec10_late_unbound_default_namespace_does_not_invent_an_xml_prefix() {
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("instance");
        let owner = document.document_element().expect("root").as_node();
        let mut defaults = InheritedDefaults::default();
        let added = defaults
            .push(owner, Some(&Arc::from("urn:missing")), &"value".into(), "v")
            .expect("projected default");
        let view = defaults.view(&document).expect("view");
        let name = crate::xpath::XPath::compile("name(.)")
            .expect("XPath")
            .evaluate_with(NodeRef::new(&view, added), &crate::xpath::Context::new())
            .expect("name");
        assert!(matches!(name, crate::xpath::Value::Str(value) if value == "value"));
        assert_eq!(
            NodeRef::new(&view, added).namespace_uri(),
            Some("urn:missing")
        );
    }

    #[test]
    fn dec10_inherited_default_names_keep_the_matching_first_prefix_and_xml_fallback() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xmlns:w='urn:wrong' xmlns:p='urn:right' xmlns:q='urn:right'/>",
        ))
        .expect("document");
        let owner = document.document_element().expect("owner").as_node();
        let mut defaults = InheritedDefaults::default();
        let added = defaults
            .push(owner, Some(&Arc::from("urn:right")), &"value".into(), "v")
            .expect("default");
        PREFIX_BINDING_VISITS.with(|visits| visits.set(0));
        let xml = defaults
            .push(owner, Some(&Arc::from(XML_NS_URI)), &"lang".into(), "en")
            .expect("xml default");
        assert_eq!(PREFIX_BINDING_VISITS.with(Cell::get), 0);
        let view = defaults.view(&document).expect("view");
        let name = crate::xpath::XPath::compile("name(.)").expect("XPath");
        for (handle, expected) in [(added, "p:value"), (xml, "xml:lang")] {
            let actual = name
                .evaluate_with(NodeRef::new(&view, handle), &crate::xpath::Context::new())
                .expect("name");
            assert!(matches!(actual, crate::xpath::Value::Str(value) if value == expected));
        }
        defaults.retain_live(&[added, owner.handle()]);
        let following = defaults
            .push(owner, None, &"next".into(), "replacement")
            .expect("replacement");
        assert_eq!(
            following.index(),
            xml.index(),
            "only default handles keep slots live; native inherited handles must not retain removed defaults"
        );
        let view = defaults.view(&document).expect("view");
        let value = crate::xpath::XPath::compile("string(.)")
            .expect("XPath")
            .evaluate_with(
                NodeRef::new(&view, following),
                &crate::xpath::Context::new(),
            )
            .expect("replacement value");
        assert!(matches!(value, crate::xpath::Value::Str(value) if value == "replacement"));
    }

    fn instance() -> ReadOnlyDocument {
        ReadOnlyDocument::parse(StringEventReader::from_str("<mode/>")).expect("instance XML")
    }

    #[cfg(feature = "std")]
    #[test]
    fn campaign_inherited_default_identity_exhaustion_preserves_an_empty_recoverable_stack() {
        let doc = instance();
        let owner = doc.document_element().expect("owner").as_node();
        let mut defaults = InheritedDefaults::default();
        let error = crate::dom::DocTag::with_identity_exhausted(|| {
            defaults.push(owner, None, &CompactString::from("mode"), "near")
        })
        .expect_err("identity space exhausted");
        assert!(error.is_capacity_exceeded());
        assert!(defaults.identity.is_none());
        assert!(defaults.entries.is_empty());
        assert!(defaults.names.is_none());
        let handle = defaults
            .push(owner, None, &CompactString::from("mode"), "near")
            .expect("identity allocation recovers");
        assert_eq!(defaults.get(handle).expect("added default").value, "near");
    }

    #[test]
    fn campaign_inherited_default_local_name_exhaustion_does_not_publish_partial_entries() {
        let doc = instance();
        let owner = doc.document_element().expect("owner").as_node();
        let mut names = doc.interner().clone();
        names.set_capacity_limits(names.len(), usize::MAX);
        let mut defaults = InheritedDefaults {
            names: Some(names),
            ..InheritedDefaults::default()
        };
        let local = CompactString::from("new_name");
        let error = defaults
            .push(owner, None, &local, "near")
            .expect_err("name space exhausted");
        assert!(error.is_capacity_exceeded());
        assert!(defaults.entries.is_empty());
        let names = defaults.names.as_mut().expect("name table retained");
        names.set_capacity_limits(names.len() + 1, usize::MAX);
        let handle = defaults
            .push(owner, None, &local, "near")
            .expect("name allocation recovers");
        assert_eq!(defaults.get(handle).expect("added default").local, local);
    }

    #[test]
    fn campaign_inherited_default_lookup_rejects_uninitialized_and_pre_attribute_handles() {
        let doc = instance();
        let owner = doc.document_element().expect("owner").as_node();
        let mut defaults = InheritedDefaults::default();
        assert!(defaults.get(owner.handle()).is_none());
        let handle = defaults
            .push(owner, None, &CompactString::from("mode"), "near")
            .expect("added default");
        assert!(defaults.get(defaults.identity.expect("identity")).is_none());
        assert_eq!(
            defaults.get(handle).expect("retained default").value,
            "near"
        );
        let mut other = InheritedDefaults::default();
        let alien = other
            .push(owner, None, &CompactString::from("mode"), "elsewhere")
            .expect("another view's default");
        assert_eq!(alien.index(), handle.index());
        assert!(defaults.get(alien).is_none());
    }

    #[test]
    fn push_reports_exhausted_positions_without_adding_an_entry() {
        let doc = instance();
        let owner = doc.document_element().expect("document element").as_node();
        let mut defaults = InheritedDefaults::exhausted();
        let error = defaults
            .push(owner, None, &CompactString::from("mode"), "far")
            .expect_err("no position is left for the node");
        assert!(error.is_capacity_exceeded());
        assert_eq!(
            error.context(),
            Some("inherited attribute capacity exceeded")
        );
        assert!(defaults.entries.is_empty());
        assert!(defaults.names.is_none());
    }

    #[test]
    fn push_reports_a_namespace_that_does_not_fit_the_names() {
        let doc = instance();
        let owner = doc.document_element().expect("document element").as_node();
        let mut names = doc.interner().clone();
        names.set_capacity_limits(names.len(), names.stored_bytes());
        let mut defaults = InheritedDefaults {
            names: Some(names),
            ..InheritedDefaults::default()
        };
        // The local name is already an instance name, so only the namespace needs a new one.
        let error = defaults
            .push(
                owner,
                Some(&Arc::from("urn:new")),
                &CompactString::from("mode"),
                "far",
            )
            .expect_err("the namespace exceeds the name limit");
        assert!(error.is_capacity_exceeded());
        assert!(defaults.entries.is_empty());
    }
}
