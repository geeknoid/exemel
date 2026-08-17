use super::OwnedDocument;
use alloc::boxed::Box;

use crate::dom::{Navigator, NodeHandle, NodeRef, NodeSource};
use crate::{Atom, Declaration, ExpandedName, Interner, NodeKind, QName};
use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use core::cmp::Ordering;
use core::ops::Deref;

/// A non-zero-sized identity for each loaded source, including zero-sized navigators.
struct SchemaSource<P> {
    navigator: P,
    locations: BTreeMap<usize, String>,
    base_uri: Option<String>,
    excluded: BTreeSet<usize>,
    hide_versioning: bool,
}

#[derive(Clone, Copy)]
struct SiblingDirection(bool);

impl SiblingDirection {
    // #[gamma::skip(parameter.default_shadow, tag = "timeout", reason = "Defaulting the isolated forward direction reverses the filtered walk and revisits siblings indefinitely.")]
    fn new(forward: bool) -> Self {
        Self(forward)
    }
}

pub(super) fn own_source<P>(navigator: P) -> OwnedDocument
where
    P: Deref<Target = dyn Navigator + Send + Sync> + Send + Sync + 'static,
{
    own_source_with_base(navigator, None)
}

pub(super) fn own_source_with_base<P>(navigator: P, base: Option<&str>) -> OwnedDocument
where
    P: Deref<Target = dyn Navigator + Send + Sync> + Send + Sync + 'static,
{
    let base_uri = navigator.base_uri().or(base).map(String::from);
    let mut locations = BTreeMap::new();
    for node in navigator
        .root()
        .child_elements()
        .flat_map(|root| root.as_node().child_elements())
        .filter(|node| {
            node.namespace_uri() == Some(crate::xsd::XSD_NS)
                && matches!(
                    node.local_name(),
                    "include" | "import" | "redefine" | "override"
                )
        })
    {
        let node = node.as_node();
        let Some(attribute) = node.attribute_nodes().find(|attribute| {
            attribute.namespace_uri().is_none() && attribute.local_name() == Some("schemaLocation")
        }) else {
            continue;
        };
        let raw = attribute.string_value();
        let base = crate::schema_loading::node_base_uri(node, base_uri.as_deref());
        let canonical = super::document_loading::canonical_location(base.as_deref(), &raw);
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "locations is only read in local_string_value, which returns canonical.as_str() — identical to raw when canonical == raw.")]
        canonical.as_str() != raw.as_ref() {
            locations.insert(attribute.position(), canonical.into_string());
        }
    }
    // All compiler passes see the same resolved keys without copying the source tree.
    Box::new(SchemaSource {
        navigator,
        locations,
        base_uri,
        excluded: BTreeSet::new(),
        hide_versioning: false,
    })
}

/// Give an already-wrapped shared schema source its own distinct pointer identity without
/// re-resolving its `schemaLocation` attributes against relative `xml:base` values.
pub(super) fn alias_source<P>(navigator: P) -> OwnedDocument
where
    P: Deref<Target = dyn Navigator + Send + Sync> + Send + Sync + 'static,
{
    let base_uri = navigator.base_uri().map(String::from);
    Box::new(SchemaSource {
        navigator,
        locations: BTreeMap::new(),
        base_uri,
        excluded: BTreeSet::new(),
        hide_versioning: false,
    })
}

/// Give every compiler walk the same XSD 1.0 conditional-inclusion view, including loading.
pub(super) fn for_version(navigator: OwnedDocument, xsd10: bool) -> OwnedDocument {
    if !xsd10 || navigator.interner().get(super::VC_NS).is_none() {
        return navigator;
    }
    let excluded = navigator
        .root()
        .descendants()
        .filter(|node| super::vc_excluded_versioned(*node, 1.0))
        .map(NodeRef::position)
        .collect();
    let base_uri = navigator.base_uri().map(String::from);
    Box::new(SchemaSource {
        navigator,
        locations: BTreeMap::new(),
        base_uri,
        excluded,
        hide_versioning: true,
    })
}

impl<P> SchemaSource<P>
where
    P: Deref<Target = dyn Navigator + Send + Sync>,
{
    fn visible_sibling(&self, mut node: Option<usize>, forward: SiblingDirection) -> Option<usize> {
        while let Some(position) = node {
            if !self.excluded.contains(&position) {
                return Some(position);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The filtered sibling walk must advance to another sibling.")]
            node = if
            // #[gamma::skip(cond.always_false, cond.negate, cond.always_true, tag = "timeout", reason = "Reversing the traversal direction revisits filtered nodes in the campaign.")]
            forward.0 {
                self.navigator.storage_next_sibling(
                    // #[gamma::skip(expr.decrement, tag = "timeout", reason = "The previous storage slot can point back into the same filtered sibling chain.")]
                    position,
                )
            } else {
                self.navigator.storage_prev_sibling(position)
            };
        }
        // #[gamma::skip(option.none_to_some, tag = "timeout", reason = "Returning a synthetic sibling after exhaustion prevents callers from terminating.")]
        None
    }

    fn visible_attribute(&self, mut node: Option<usize>) -> Option<usize> {
        while let Some(position) = node {
            if !self.hide_versioning
                || self.navigator.storage_namespace_uri(position) != Some(super::VC_NS)
            {
                return Some(position);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The filtered attribute walk must advance to another attribute.")]
            node = self.navigator.storage_next_attribute(
                // #[gamma::skip(expr.decrement, tag = "timeout", reason = "The previous storage slot revisits the filtered attribute chain in the campaign.")]
                position,
            );
        }
        // #[gamma::skip(option.none_to_some, tag = "timeout", reason = "Returning a synthetic attribute after exhaustion prevents callers from terminating.")]
        None
    }
}

macro_rules! forward {
    ($(fn $name:ident => $read:ident(&self $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        $(fn $name(&self $(, $arg: $ty)*) -> $ret {
            self.navigator.$read($($arg),*)
        })*
    };
}

impl<P> crate::dom::NodeStorage for SchemaSource<P>
where
    P: Deref<Target = dyn Navigator + Send + Sync>,
{
    fn local_len(&self) -> usize {
        self.navigator.storage_len()
    }
    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, crate::dom::NodeAccessError> {
        self.navigator.storage_resolve(handle)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        self.navigator.storage_handle(position)
    }

    fn local_base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref()
    }

    forward! {
        fn local_root => storage_root(&self) -> usize;
        fn local_entity_origin => storage_entity_origin(&self, node: usize) -> Option<&str>;
        fn local_declaration => declaration(&self) -> Option<&Declaration>;
        fn local_doctype_info => storage_doctype_info(&self, node: usize) -> Option<(&str, Option<&str>, Option<&str>)>;
        fn local_is_unparsed_entity => is_unparsed_entity(&self, name: &str) -> bool;
        fn local_unparsed_entity_uri => unparsed_entity_uri(&self, name: &str) -> Option<&str>;
        fn local_kind => storage_kind(&self, node: usize) -> NodeKind;
        fn local_parent => storage_parent(&self, node: usize) -> Option<usize>;
        fn local_first_namespace => storage_first_namespace(&self, node: usize) -> Option<usize>;
        fn local_next_namespace => storage_next_namespace(&self, node: usize) -> Option<usize>;
        fn local_namespace_axis_nodes => storage_namespace_axis_nodes(&self, node: usize) -> Option<crate::dom::SourceNodes<'_>>;
        fn local_document_order => storage_document_order(&self, left: usize, right: usize) -> Ordering;
        fn local_expanded_name => storage_expanded_name(&self, node: usize) -> Option<ExpandedName>;
        fn local_qname => storage_qname(&self, node: usize) -> Option<QName>;
        fn local_interner => interner(&self) -> &Interner;
        fn local_pi_target => storage_pi_target(&self, node: usize) -> Option<&str>;
        fn local_namespace_node_name => storage_namespace_node_name(&self, node: usize) -> Option<&str>;
        fn local_namespace_binding => storage_namespace_binding(&self, node: usize) -> Option<(Option<Atom>, Atom)>;
        fn local_implicit_xml_namespace_node => storage_implicit_xml_namespace_node(&self) -> Option<usize>;
        fn local_namespace_uri => storage_namespace_uri(&self, node: usize) -> Option<&str>;
        fn local_local_name => storage_local_name(&self, node: usize) -> Option<&str>;
        fn local_resolve_prefix => storage_resolve_prefix(&self, node: usize, prefix: Option<&str>) -> Option<&str>;
        fn local_document_element => storage_document_element(&self) -> Option<usize>;
    }

    // #[gamma::skip(parameter.default_shadow, tag = "timeout", reason = "Restarting at storage slot zero repeatedly revisits the root in the campaign.")]
    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.visible_sibling(
            self.navigator.storage_first_child(c),
            SiblingDirection::new(true),
        )
    }

    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.visible_sibling(
            self.navigator.storage_next_sibling(c),
            SiblingDirection::new(
                // #[gamma::skip(bool_expr.negate, tag="outofmem", reason="Reversing the next-sibling search revisits and accumulates the same schema nodes.")]
                {
                    // #[gamma::skip(literal.bool_flip, tag = "outofmem", reason = "Searching backward for the next visible sibling revisits and accumulates the same schema nodes.")]
                    true
                },
            ),
        )
    }

    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        self.visible_sibling(
            self.navigator.storage_prev_sibling(c),
            SiblingDirection::new(false),
        )
    }

    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.visible_attribute(self.navigator.storage_first_attribute(c))
    }

    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        self.visible_attribute(self.navigator.storage_next_attribute(c))
    }

    fn local_find_attribute(
        &self,
        c: usize,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<usize> {
        if self.hide_versioning && namespace == Some(super::VC_NS) {
            None
        } else {
            self.navigator.storage_find_attribute(c, namespace, local)
        }
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.navigator.storage_same_node(a, b)
    }

    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        self.locations.get(&c).map_or_else(
            || self.navigator.storage_string_value(c),
            |location| Cow::Borrowed(location.as_str()),
        )
    }

    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.navigator.for_each_unparsed_entity(visit);
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        self.navigator.raw_for_each_declared_id_attribute(visit);
    }
    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        self.navigator.storage_for_each_scoped_id_attribute(visit);
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(
        feature = "xinclude",
        expect(clippy::panic, reason = "test assertions")
    )]

    use super::{for_version, own_source, own_source_with_base};
    use crate::dom::{
        DocumentLoadOptions, LoadRequest, Navigator, NodeSource, ReadOnlyDocument as Document,
    };
    use crate::schema_loading::node_base_uri;
    use crate::stream::adapters::StringEventReader;
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::iter;
    use core::ptr;

    #[test]
    fn dec10_late_version_filter_preserves_visible_attributes_between_hidden_ones() {
        let document = Document::parse(StringEventReader::from_str(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:vc='http://www.w3.org/2007/XMLSchema-versioning' vc:minVersion='1' first='one' vc:maxVersion='3' second='two'/>",
        )).expect("schema");
        let navigator: Arc<dyn Navigator + Send + Sync> = Arc::new(document);
        let source = for_version(own_source(navigator), true);
        let root = source.root().child_elements().next().expect("root");
        let attributes: Vec<_> = root
            .attributes()
            .map(|attribute| (attribute.local_name(), attribute.value().into_owned()))
            .collect();
        assert_eq!(
            attributes,
            [("first", "one".into()), ("second", "two".into())]
        );
    }

    #[test]
    fn dec10_source_views_keep_loading_after_missing_metadata_and_forward_entity_id_catalogs() {
        let document = Document::parse(StringEventReader::from_str(
            r#"<!DOCTYPE schema [
              <!NOTATION png SYSTEM "image/png">
              <!ENTITY logo SYSTEM "logo.png" NDATA png>
              <!ATTLIST include id ID #IMPLIED>
            ]>
            <schema xmlns="http://www.w3.org/2001/XMLSchema"
                    xmlns:f="urn:foreign" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning"
                    vc:minVersion="1" vc:maxVersion="3" id="visible">
              <include/>
              <include schemaLocation="no-base.xsd"/>
              <include xml:base="https://schema.test/base/" schemaLocation="loaded.xsd" id="included"/>
              <include xml:base="https://schema.test/base/" f:schemaLocation="foreign.xsd"/>
            </schema>"#,
        )).expect("document");
        let original: Arc<dyn Navigator + Send + Sync> = Arc::new(document);
        let source = own_source(Arc::clone(&original));
        let view = for_version(source, true);
        let schema = view.root().child_elements().next().expect("schema");
        let children: Vec<_> = schema.as_node().child_elements().collect();
        assert_eq!(children.len(), 4);
        assert_eq!(
            children[1].attribute("schemaLocation").as_deref(),
            Some("no-base.xsd")
        );
        assert_eq!(
            children[2].attribute("schemaLocation").as_deref(),
            Some("https://schema.test/base/loaded.xsd")
        );
        assert_eq!(
            children[3]
                .attribute_ns(Some("urn:foreign"), "schemaLocation")
                .as_deref(),
            Some("foreign.xsd")
        );
        let attributes: Vec<_> = schema
            .attributes()
            .map(crate::dom::AttributeRef::local_name)
            .collect();
        assert_eq!(attributes, ["id"]);
        assert_eq!(
            iter::successors(children[3].as_node().prev_sibling(), |node| node
                .prev_sibling())
            .find(|node| node.kind() == crate::NodeKind::Element)
            .expect("preceding include")
            .handle(),
            children[2].as_node().handle()
        );
        let original_kinds: Vec<_> = (0..original.storage_len())
            .map(|i| original.storage_kind(i))
            .collect();
        let view_kinds: Vec<_> = (0..view.storage_len())
            .map(|i| view.storage_kind(i))
            .collect();
        assert_eq!(
            view_kinds, original_kinds,
            "filtered views retain all native storage positions"
        );
        let mut entities = Vec::new();
        view.for_each_unparsed_entity(&mut |name, uri| {
            entities.push((String::from(name), String::from(uri)));
        });
        assert_eq!(entities, [("logo".into(), "logo.png".into())]);
        let mut declared = Vec::new();
        view.raw_for_each_declared_id_attribute(&mut |name| declared.push(name));
        let mut expected_declared = Vec::new();
        original.raw_for_each_declared_id_attribute(&mut |name| expected_declared.push(name));
        assert_eq!(declared, expected_declared);
        let mut scoped = Vec::new();
        view.storage_for_each_scoped_id_attribute(&mut |element, name| {
            scoped.push((element, name));
        });
        let mut expected_scoped = Vec::new();
        original.storage_for_each_scoped_id_attribute(&mut |element, name| {
            expected_scoped.push((element, name));
        });
        assert!(
            !expected_scoped.is_empty(),
            "DTD declares a scoped ID attribute"
        );
        assert_eq!(scoped, expected_scoped);
        let provider: Arc<dyn Navigator + Send + Sync> =
            Arc::new(crate::xsd::schema_size::mutation_source(28));
        let wrapped = own_source(provider);
        let copied = Document::from_document(&*wrapped).expect("copy global ID declarations");
        let ids = crate::xpath::XPath::compile("id('v')")
            .expect("XPath")
            .select_nodes_with(copied.root().as_node(), &crate::xpath::Context::new())
            .expect("copied IDs");
        assert_eq!(ids.len(), 1);
        assert_eq!(
            crate::dom::NodeRef::new(&copied, ids[0]).local_name(),
            Some("schema")
        );
    }

    #[test]
    fn campaign_versioned_walks_skip_leading_and_middle_exclusions_without_losing_visible_attributes()
     {
        let document = Document::parse(StringEventReader::from_str(
            r#"<schema xmlns="http://www.w3.org/2001/XMLSchema" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning" vc:minVersion="1.0" id="kept"><hidden vc:minVersion="2"/><a/><hidden vc:minVersion="2"/><b/><hidden vc:minVersion="2"/><c/></schema>"#,
        )).expect("schema");
        let source: Arc<dyn Navigator + Send + Sync> = Arc::new(document);
        let view = for_version(own_source(source), true);
        let root = view.root().child_elements().next().expect("root");
        let children = root.as_node().child_elements().collect::<Vec<_>>();
        assert_eq!(
            children
                .iter()
                .map(|child| child.local_name())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(root.attribute("id").as_deref(), Some("kept"));
        let c = children[2].as_node();
        let b = c.prev_sibling().expect("previous visible sibling");
        assert_eq!(b.local_name(), Some("b"));
        assert_eq!(
            b.prev_sibling()
                .expect("first visible sibling")
                .local_name(),
            Some("a")
        );
    }

    #[test]
    fn campaign_sources_without_versioning_retain_the_original_zero_copy_wrapper() {
        let document = Document::parse(StringEventReader::from_str("<schema/>")).expect("schema");
        let source: Arc<dyn Navigator + Send + Sync> = Arc::new(document);
        let source = own_source(source);
        let pointer = ptr::from_ref(source.as_ref());
        let view = for_version(source, true);
        assert!(ptr::addr_eq(pointer, ptr::from_ref(view.as_ref())));
    }

    #[test]
    fn alias_source_keeps_versioning_attributes_visible() {
        let document = Document::parse(StringEventReader::from_str(
            r#"<schema xmlns="http://www.w3.org/2001/XMLSchema" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning" vc:minVersion="1.0" id="kept"/>"#,
        ))
        .expect("schema");
        let source: Arc<dyn Navigator + Send + Sync> = Arc::new(document);
        let alias = super::alias_source(source);
        let root = alias.root().child_elements().next().expect("root");
        let attrs: Vec<_> = root
            .attributes()
            .map(crate::dom::AttributeRef::local_name)
            .collect();
        assert_eq!(attrs, ["minVersion", "id"]);
    }

    #[test]
    fn campaign_only_xsd_loading_elements_receive_resolved_schema_locations() {
        let document = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:f="urn:foreign"><f:include schemaLocation="foreign.xsd"/><xs:element schemaLocation="ordinary.xsd"/><xs:include schemaLocation="real.xsd"/></xs:schema>"#,
        )).expect("schema");
        let source: Arc<dyn Navigator + Send + Sync> = Arc::new(document);
        let view = own_source_with_base(source, Some("https://schema.test/base/main.xsd"));
        let root = view.root().child_elements().next().expect("root");
        let locations = root
            .as_node()
            .child_elements()
            .map(|child| {
                child
                    .attribute("schemaLocation")
                    .expect("location")
                    .into_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            locations,
            [
                "foreign.xsd",
                "ordinary.xsd",
                "https://schema.test/base/real.xsd"
            ]
        );
    }

    #[test]
    fn entity_origins_survive_schema_wrappers_and_native_copies() {
        let document = Document::parse_with_options(
            StringEventReader::from_str(
                r#"<!DOCTYPE schema [<!ENTITY part SYSTEM "https://entity.test/schema/part.ent">]>
                <schema xmlns="http://www.w3.org/2001/XMLSchema" xml:base="https://principal.test/wrong/">
                &part;<include schemaLocation="outside.xsd"/></schema>"#,
            ),
            &DocumentLoadOptions::default(),
            Some(&mut |request| match request {
                LoadRequest::Resource(request) => {
                    request.provide("<include xml:base='sub/' schemaLocation='inside.xsd'/>");
                    Ok(())
                }
                #[cfg(feature = "xinclude")]
                LoadRequest::Include(_) => panic!("unexpected load request"),
            }),
        )
        .expect("entity-bearing schema");
        let source: Arc<dyn Navigator + Send + Sync> = Arc::new(document);
        for wrapper in [
            own_source(Arc::clone(&source)),
            own_source_with_base(
                Arc::clone(&source),
                Some("https://principal.test/schema.xsd"),
            ),
        ] {
            assert_bases(&*wrapper);
            assert_bases(&Document::from_document(&*wrapper).expect("mutable copy"));
            #[cfg(feature = "readonly-dom")]
            assert_bases(
                &crate::dom::ReadOnlyDocument::from_document(&*wrapper).expect("packed copy"),
            );
        }
    }

    #[test]
    fn the_xsd_1_0_view_hides_versioning_attributes_from_lookup() {
        let document = Document::parse(StringEventReader::from_str(
            r#"<schema xmlns="http://www.w3.org/2001/XMLSchema" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning" vc:minVersion="1.0" id="kept"/>"#,
        ))
        .expect("schema");
        let source: Arc<dyn Navigator + Send + Sync> = Arc::new(document);
        for xsd10 in [false, true] {
            let view = for_version(own_source(Arc::clone(&source)), xsd10);
            let schema = view.root().child_elements().next().expect("schema element");
            assert_eq!(
                schema
                    .attribute_ns(Some(super::super::VC_NS), "minVersion")
                    .is_none(),
                xsd10
            );
            assert_eq!(schema.attribute_ns(None, "id").as_deref(), Some("kept"));
        }
    }

    fn assert_bases(source: &(impl Navigator + ?Sized)) {
        let bases: Vec<_> = source
            .root()
            .descendants()
            .filter(|node| node.local_name() == Some("include"))
            .map(|node| node_base_uri(node, Some("https://fallback.test/")))
            .collect();
        assert_eq!(
            bases,
            [
                Some("https://entity.test/schema/sub/".into()),
                Some("https://principal.test/wrong/".into()),
            ]
        );
    }
}
