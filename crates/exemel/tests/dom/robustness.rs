//! Robustness tests for the DOM: iterative deep-tree handling, non-quadratic bulk edits and
//! namespace materialization, XInclude/catalog fan-out budgets, and generated inputs that must
//! never panic.
//!
//! Some of these (deep serialization, deep-equality, deep `from_document`) cannot be exercised with a
//! plain `#[test]`: a native stack overflow is a `SIGSEGV`/`SIGABRT`, not a catchable panic, so it
//! would kill the whole test binary. Each of those runs the operation on a thread with a
//! deliberately small stack instead, which both proves the walk is iterative and keeps the test
//! fast.
#![expect(
    clippy::cast_possible_truncation,
    clippy::format_push_string,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
#[cfg(feature = "xinclude")]
use exemel::dom::XIncludeOptions;
use exemel::model::NodeKind;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "xinclude")]
use std::ptr;
use std::thread;

/// A stack small enough that any per-tree-level native recursion over the trees built below
/// overflows it, but large enough for the iterative walks (which keep their work on the heap).
const SMALL_STACK: usize = 512 * 1024;

/// Run `f` on a thread with a deliberately small stack and return its value.
fn on_small_stack<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    thread::Builder::new()
        .name(String::from(name))
        .stack_size(SMALL_STACK)
        .spawn(f)
        .expect("thread spawns")
        .join()
        .expect("thread completes without panicking or overflowing its stack")
}

/// `<a>` nested `depth` levels deep.
fn deep_xml(depth: usize) -> String {
    let mut s = String::with_capacity(depth * 8);
    for _ in 0..depth {
        s.push_str("<a>");
    }
    for _ in 0..depth {
        s.push_str("</a>");
    }
    s
}

/// Reader options that allow deeply nested input (the default cap is 512).
fn deep_options(max_depth: usize) -> ReaderOptions {
    ReaderOptions::default().with_max_depth(max_depth)
}

// ---- Serialization must not recurse per tree level ----------------------------------

#[test]
fn deep_tree_serializes_without_native_recursion() {
    let out = on_small_stack("c14-serialize", || {
        let depth = 20_000;
        let doc = {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(deep_options(depth + 8)));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    &(deep_xml(depth)),
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .expect("deep document parses");
        doc.to_xml_string().unwrap().len()
    });
    // 3 bytes per start tag + 4 per end tag.
    assert_eq!(out, 20_000 * 7);
}

// ---- XInclude chains must be capped and walked iteratively --------------------------

#[cfg(feature = "xinclude")]
#[test]
fn chained_xincludes_are_capped_not_recursive() {
    let calls = on_small_stack("c15-xinclude-chain", || {
        use std::cell::Cell;
        let calls = Cell::new(0_usize);
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="0"/></r>"#,
        ))
        .expect("root parses");
        let resolver = |href: &str| {
            calls.set(calls.get() + 1);
            let next: usize = href.parse().ok()?;
            Some(format!(
                r#"<a xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="{}"/></a>"#,
                next + 1
            ))
        };
        let result = super::xinclude::answer_requests(
            doc.xinclude_session(&XIncludeOptions::default()),
            resolver,
        );
        assert!(
            result.is_err(),
            "an unbounded include chain must be rejected, not followed"
        );
        calls.get()
    });
    assert!(
        calls < 1_000,
        "include chain must stop at the depth cap, made {calls} resolver calls"
    );
}

/// Resource loading must use a constant stack depth, regardless of inclusion depth.
#[cfg(feature = "xinclude")]
#[test]
fn xinclude_requests_use_constant_stack_depth() {
    use std::cell::RefCell;

    let marks: RefCell<Vec<usize>> = RefCell::new(Vec::new());
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="0"/></r>"#,
    ))
    .expect("root parses");
    let resolver = |href: &str| {
        let probe = 0_u8;
        marks.borrow_mut().push(ptr::from_ref(&probe) as usize);
        let next: usize = href.parse().ok()?;
        Some(format!(
            r#"<a xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="{}"/></a>"#,
            next + 1
        ))
    };
    assert!(
        super::xinclude::answer_requests(
            doc.xinclude_session(&XIncludeOptions::default()),
            resolver,
        )
        .is_err(),
        "chain is capped"
    );

    let marks = marks.borrow();
    let levels = marks.len();
    assert!(levels > 1, "the chain must contain several resources");
    assert!(
        marks.iter().all(|&address| address == marks[0]),
        "nested resource requests must not add native stack frames"
    );
}

// ---- Namespace-node materialization must not be superlinear ---------------------------

/// A document within the *default* reader limits whose in-scope namespace sets are large:
/// a `depth`-deep spine where every level declares one prefix, each level carrying `fan` leaves.
fn namespace_heavy_xml(depth: usize, fan: usize) -> String {
    let mut s = String::new();
    for level in 0..depth {
        s.push_str(&format!(r#"<e{level} xmlns:p{level}="urn:p{level}">"#));
        for leaf in 0..fan {
            s.push_str(&format!("<l{leaf}/>"));
        }
    }
    for level in (0..depth).rev() {
        s.push_str(&format!("</e{level}>"));
    }
    s
}

#[test]
fn namespace_materialization_keeps_all_bindings_on_deep_documents() {
    let xml = namespace_heavy_xml(400, 8);
    assert!(
        xml.len() < 64 * 1024,
        "payload stays a realistic size: {} bytes",
        xml.len()
    );
    let mut doc = Document::parse(StringEventReader::from_str(&xml))
        .expect("document parses within default reader limits");
    doc.materialize_namespace_nodes().unwrap();
    // The materialized sets must still be correct: the innermost element sees every declared
    // prefix plus the implicit `xml` binding.
    let innermost = doc
        .cursor_descendants(doc.root_handle().as_node())
        .filter(|&n| doc.kind(n) == NodeKind::Element && doc.local_name(n) == Some("e399"))
        .last()
        .expect("innermost spine element");
    assert_eq!(doc.cursor_namespaces_in_scope(innermost).len(), 401);
}

// ---- XInclude expansion must have a cumulative budget --------------------------------

#[cfg(feature = "xinclude")]
#[test]
fn xinclude_expansion_bomb_is_budgeted() {
    use std::cell::Cell;
    let calls = Cell::new(0_usize);
    // Each level fans out to three copies of the next; depth 12 is 3^12 = 531 441 leaves.
    let resolver = |href: &str| {
        calls.set(calls.get() + 1);
        let level: usize = href.parse().ok()?;
        if level >= 12 {
            return Some(String::from("<leaf/>"));
        }
        let mut s = String::from(r#"<a xmlns:xi="http://www.w3.org/2001/XInclude">"#);
        for _ in 0..3 {
            s.push_str(&format!(r#"<xi:include href="{}"/>"#, level + 1));
        }
        s.push_str("</a>");
        Some(s)
    };
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="0"/></r>"#,
    ))
    .expect("root parses");
    let result = super::xinclude::answer_requests(
        doc.xinclude_session(&XIncludeOptions::default()),
        resolver,
    );
    assert!(result.is_err(), "an expansion bomb must be rejected");
    assert!(
        calls.get() < 50_000,
        "expansion budget must stop the bomb early, made {} resolver calls",
        calls.get()
    );
}

// ---- Catalog chaining must bound breadth, not just depth -----------------------------

#[cfg(feature = "catalog")]
#[test]
fn catalog_next_catalog_breadth_is_bounded() {
    use exemel::Catalog;
    use std::cell::Cell;
    const SELF_REFERENTIAL: &str = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
        <nextCatalog catalog="self"/>
        <nextCatalog catalog="self"/>
    </catalog>"#;
    let loads = Cell::new(0_usize);
    let resolver = |_href: &str| {
        loads.set(loads.get() + 1);
        Ok(Some(String::from(SELF_REFERENTIAL)))
    };
    let cat = Catalog::parse(SELF_REFERENTIAL, resolver).expect("catalog parses");
    let _ = cat.resolve_system("urn:whatever");
    assert!(
        loads.get() < 1_000,
        "self-referential nextCatalog fan-out must be bounded, made {} loads",
        loads.get()
    );
}

// ---- deep_equals must not recurse per tree level -------------------------------------

#[test]
fn deep_equals_is_iterative() {
    let equal = on_small_stack("h23-deep-equals", || {
        let depth = 20_000;
        let xml = format!("<r>{}{}</r>", deep_xml(depth), deep_xml(depth));
        let doc = {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(deep_options(depth + 8)));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    &xml,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .expect("deep document parses");
        let r = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .expect("document element");
        let mut children = doc.cursor_children(r);
        let first = children.next().expect("first subtree");
        let second = children.next().expect("second subtree");
        doc.resolve(first)
            .unwrap()
            .deep_equals(doc.resolve(second).unwrap())
            .unwrap()
    });
    assert!(equal, "identical deep subtrees compare equal");
}

// ---- from_document must not recurse per tree level -----------------------------------------

#[test]
fn from_nav_is_iterative() {
    let nodes = on_small_stack("h24-from-nav", || {
        let depth = 20_000;
        let doc = {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(deep_options(depth + 8)));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    &(deep_xml(depth)),
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .expect("deep document parses");
        let copy = Document::from_document(&doc).unwrap();
        copy.cursor_descendants(copy.root_handle().as_node())
            .count()
    });
    assert_eq!(nodes, 20_000);
}

#[test]
fn bulk_append_child_builds_a_deep_chain() {
    const APPENDS: usize = 30_000;
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("chain").unwrap().into_handle().as_node();
    let mut cur = root;
    for _ in 0..APPENDS {
        let child = doc.create_element("a").unwrap().into_handle().as_node();
        doc.edit(cur).unwrap().append_child(child).unwrap();
        cur = child;
    }
    let mut descendants = doc.cursor_descendants(root);
    assert_eq!(descendants.nth(APPENDS - 1), Some(cur));
    assert_eq!(descendants.next(), None);
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[test]
fn random_inputs_never_panic_and_round_trip() {
    let alphabet: &[u8] = b"<>/&;=\"' abcxyz![]-?:CDATA";
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    for _ in 0..20_000 {
        let len = (rng.next() % 40) as usize;
        let mut s = String::new();
        for _ in 0..len {
            let b = alphabet[(rng.next() as usize) % alphabet.len()];
            s.push(b as char);
        }
        // Must not panic.
        if let Ok(doc) = Document::parse(StringEventReader::from_str(&s)) {
            let out = doc.to_xml_string().unwrap();
            // Round-trip: serialized output must parse again.
            assert!(
                Document::parse(StringEventReader::from_str(&out)).is_ok(),
                "round-trip failed: input={s:?} output={out:?}"
            );
        }
    }
}

#[test]
fn deeply_nested_input_is_bounded_not_stack_overflow() {
    // A very deep document should hit the depth limit as an error, not overflow.
    let deep = "<a>".repeat(100_000);
    let mut r = StringEventReader::from_str(&deep);
    let mut saw_err = false;
    while let Some(ev) = r.next_event() {
        if ev.is_err() {
            saw_err = true;
            break;
        }
    }
    assert!(saw_err, "expected a depth-limit error");
}

use crate::raw_provider::{checked_raw_links, checked_raw_provider, checked_raw_values};
use exemel::dom::{
    DocumentIdentity, Navigator, NavigatorExt, NodeAccessError, NodeHandle, NodeProvider,
    SourceDocument,
};
use exemel::{model::ExpandedName, model::QName};
use std::borrow::Cow;
use std::cmp::Ordering;

/// A navigator over a single chain of `depth` nested elements, none of which carries an `id`
/// attribute — so the default `element_by_id` search must walk the whole chain.
#[derive(Debug)]
struct DeepChain {
    handles: DocumentIdentity,
    depth: usize,
}

impl DeepChain {
    fn handle(&self, index: usize) -> NodeHandle {
        self.handles.handle(u32::try_from(index).unwrap()).unwrap()
    }

    fn new(depth: usize) -> Self {
        Self {
            handles: DocumentIdentity::new().unwrap(),
            depth,
        }
    }
}

impl NodeProvider for DeepChain {
    checked_raw_provider!();
}

impl DeepChain {
    #[expect(
        clippy::unused_self,
        reason = "fixture primitive matches checked forwarding signatures"
    )]
    fn storage_root(&self) -> usize {
        0
    }

    fn storage_kind(&self, node: usize) -> NodeKind {
        assert!(node < self.storage_len());
        NodeKind::Element
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "checked forwarding preserves the optional name contract"
    )]
    fn storage_qname(&self, node: usize) -> Option<QName<'static>> {
        assert!(node < self.storage_len());
        Some(QName {
            prefix: None,
            local: "e",
        })
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "checked forwarding preserves the optional name contract"
    )]
    fn storage_expanded_name(&self, node: usize) -> Option<ExpandedName<'static>> {
        assert!(node < self.storage_len());
        Some(ExpandedName::new(None, "e"))
    }

    fn storage_string_value(&self, node: usize) -> Cow<'_, str> {
        assert!(node < self.storage_len());
        Cow::Borrowed("")
    }

    fn storage_parent(&self, node: usize) -> Option<usize> {
        assert!(node < self.storage_len());
        (node > 0).then(|| node - 1)
    }

    fn storage_first_child(&self, node: usize) -> Option<usize> {
        assert!(node < self.storage_len());
        (node + 1 < self.depth).then_some(node + 1)
    }

    fn storage_next_sibling(&self, node: usize) -> Option<usize> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_prev_sibling(&self, node: usize) -> Option<usize> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_same_node(&self, a: usize, b: usize) -> bool {
        assert!(a < self.storage_len());
        assert!(b < self.storage_len());
        a == b
    }

    fn storage_pi_target(&self, node: usize) -> Option<&str> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_namespace_node_name(&self, node: usize) -> Option<&str> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_namespace_binding(&self, node: usize) -> Option<(Option<&str>, &str)> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_first_attribute(&self, node: usize) -> Option<usize> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_next_attribute(&self, node: usize) -> Option<usize> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_first_namespace(&self, node: usize) -> Option<usize> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_next_namespace(&self, node: usize) -> Option<usize> {
        assert!(node < self.storage_len());
        None
    }

    fn storage_document_order(&self, a: usize, b: usize) -> Ordering {
        assert!(a < self.storage_len());
        assert!(b < self.storage_len());
        a.cmp(&b)
    }

    fn storage_len(&self) -> usize {
        self.depth
    }

    fn storage_handle(&self, position: usize) -> NodeHandle {
        assert!(position < self.storage_len());
        self.handle(position)
    }

    fn storage_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        self.handles.resolve(handle, self.storage_len())
    }
}

#[test]
fn navigator_default_element_by_id_does_not_recurse() {
    // External providers use the iterative default ID search through SourceDocument.
    let handle = thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let doc = SourceDocument::new(DeepChain::new(200_000)).unwrap();
            assert!(doc.element_by_id("missing").is_none());
            assert!(doc.root().element_by_id("missing").is_none());
        })
        .unwrap();
    handle.join().expect("the id search must not abort");
}
