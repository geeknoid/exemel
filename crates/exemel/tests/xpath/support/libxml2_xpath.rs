//! Exact node-set comparisons through libxml2's opaque XPath API.
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "calls use the documented libxml2 C ABI and retain the library and owning document"
)]
#![expect(
    clippy::panic,
    reason = "rejects unsupported selected node kinds in the test oracle"
)]

use std::collections::BTreeSet;
use std::ffi::{CString, c_char, c_int, c_void};
use std::fmt::Write as _;
use std::ptr;
use std::sync::OnceLock;

use exemel::dom::{Document, NodeHandle};
use exemel::model::NodeKind;
use libloading::Library;

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};

type ReadMemory =
    unsafe extern "C" fn(*const c_char, c_int, *const c_char, *const c_char, c_int) -> *mut c_void;
type Free = unsafe extern "C" fn(*mut c_void);
type NewContext = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type RootElement = unsafe extern "C" fn(*const c_void) -> *mut c_void;
type SetContext = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type Evaluate = unsafe extern "C" fn(*const c_char, *mut c_void) -> *mut c_void;
type Boolean = unsafe extern "C" fn(*mut c_void) -> c_int;

pub(super) struct LibXml2 {
    _library: Library,
    read: ReadMemory,
    free_document: Free,
    new_context: NewContext,
    root_element: RootElement,
    set_context: SetContext,
    evaluate: Evaluate,
    boolean: Boolean,
    free_result: Free,
    free_context: Free,
}

impl LibXml2 {
    pub(super) fn load() -> Option<&'static Self> {
        static LIBRARY: OnceLock<Option<LibXml2>> = OnceLock::new();
        LIBRARY
            .get_or_init(|| {
                for name in [
                    "libxml2.so.16",
                    "libxml2.so.2",
                    "libxml2.so",
                    "libxml2.dylib",
                ] {
                    // SAFETY: tests load trusted system libraries, retaining the handle below.
                    let Ok(library) = (unsafe { Library::new(name) }) else {
                        continue;
                    };
                    // SAFETY: these are stable public entry points with the declared C ABI.
                    unsafe {
                        let initialize = library
                            .get::<unsafe extern "C" fn()>(b"xmlInitParser\0")
                            .expect("libxml2 parser initialization");
                        initialize();
                        return Some(Self {
                            read: *library.get(b"xmlReadMemory\0").expect("xmlReadMemory"),
                            free_document: *library.get(b"xmlFreeDoc\0").expect("xmlFreeDoc"),
                            new_context: *library
                                .get(b"xmlXPathNewContext\0")
                                .expect("xmlXPathNewContext"),
                            root_element: *library
                                .get(b"xmlDocGetRootElement\0")
                                .expect("xmlDocGetRootElement"),
                            set_context: *library
                                .get(b"xmlXPathSetContextNode\0")
                                .expect("xmlXPathSetContextNode"),
                            evaluate: *library
                                .get(b"xmlXPathEvalExpression\0")
                                .expect("xmlXPathEvalExpression"),
                            boolean: *library
                                .get(b"xmlXPathCastToBoolean\0")
                                .expect("xmlXPathCastToBoolean"),
                            free_result: *library
                                .get(b"xmlXPathFreeObject\0")
                                .expect("xmlXPathFreeObject"),
                            free_context: *library
                                .get(b"xmlXPathFreeContext\0")
                                .expect("xmlXPathFreeContext"),
                            _library: library,
                        });
                    }
                }
                None
            })
            .as_ref()
    }

    pub(super) fn document(&self, xml: &str) -> NativeDocument<'_> {
        let length = c_int::try_from(xml.len()).expect("bounded conformance fixture");
        // SAFETY: the parser borrows the valid input buffer for this call and returns ownership.
        // NOERROR | NOWARNING | NONET suppress diagnostics and prohibit network access.
        let document = unsafe {
            (self.read)(
                xml.as_ptr().cast(),
                length,
                ptr::null(),
                ptr::null(),
                32 | 64 | 2048,
            )
        };
        assert!(
            !document.is_null(),
            "libxml2 must parse the reference fixture"
        );
        NativeDocument {
            library: self,
            document,
        }
    }
}

pub(super) struct NativeDocument<'a> {
    library: &'a LibXml2,
    document: *mut c_void,
}

impl NativeDocument<'_> {
    fn test(&self, expression: &str) -> bool {
        let expression = CString::new(expression).expect("XPath cannot contain a NUL byte");
        // SAFETY: all pointers come from this library. Each evaluation owns a fresh context and
        // result, frees both before returning, and never examines opaque C struct layouts.
        unsafe {
            let context = (self.library.new_context)(self.document);
            assert!(!context.is_null(), "libxml2 XPath context allocation");
            let root = (self.library.root_element)(self.document);
            let status = (self.library.set_context)(root, context);
            assert_eq!(status, 0, "libxml2 XPath root context");
            let result = (self.library.evaluate)(expression.as_ptr().cast(), context);
            let matches = !result.is_null() && (self.library.boolean)(result) != 0;
            if !result.is_null() {
                (self.library.free_result)(result);
            }
            (self.library.free_context)(context);
            matches
        }
    }

    pub(super) fn matches(&self, expression: &str, nodes: &[NodeHandle], doc: &Document) -> bool {
        // Namespace siblings have no portable relative order. They must still be distinct.
        if nodes.iter().collect::<BTreeSet<_>>().len() != nodes.len()
            || !nodes.is_sorted_by(|&a, &b| {
                doc.document_order(a, b).is_lt()
                    || (doc.kind(a) == NodeKind::Namespace
                        && doc.kind(b) == NodeKind::Namespace
                        && doc.cursor_parent(a) == doc.cursor_parent(b))
            })
        {
            return false;
        }
        let paths: Vec<_> = nodes.iter().map(|&node| node_path(doc, node)).collect();
        let union = if paths.is_empty() {
            "/..".to_owned()
        } else {
            paths.join(" | ")
        };
        let mut check = format!(
            "count({expression}) = {} and count(({expression}) | ({union})) = {}",
            paths.len(),
            paths.len(),
        );
        for (&node, path) in nodes.iter().zip(paths) {
            let name = doc
                .local_name(node)
                .or_else(|| doc.pi_target(node))
                .or_else(|| doc.namespace_node_name(node))
                .unwrap_or("");
            let uri = doc.namespace_uri(node).unwrap_or("");
            write!(check,
                " and count({path}) = 1 and string({path}) = {} and local-name({path}) = {} and namespace-uri({path}) = {}",
                literal(&doc.string_value(node)), literal(name), literal(uri),
            ).expect("writing XPath assertions to a string");
        }
        self.test(&check)
    }
}

impl Drop for NativeDocument<'_> {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner of the document returned by this library.
        unsafe { (self.library.free_document)(self.document) }
    }
}

fn literal(value: &str) -> String {
    if !value.contains('\'') {
        format!("'{value}'")
    } else if !value.contains('"') {
        format!("\"{value}\"")
    } else {
        format!(
            "concat({})",
            value
                .split('\'')
                .map(|part| format!("'{part}'"))
                .collect::<Vec<_>>()
                .join(", \"'\", ")
        )
    }
}

fn node_path(doc: &Document, node: NodeHandle) -> String {
    if node == doc.root_handle().as_node() {
        return "/".to_owned();
    }
    let parent = doc.cursor_parent(node).expect("selected node has an owner");
    let owner = node_path(doc, parent);
    let owner = owner.trim_end_matches('/');
    let kind = doc.kind(node);
    if kind == NodeKind::Namespace {
        return format!(
            "{owner}/namespace::*[name()={}]",
            literal(doc.namespace_node_name(node).unwrap_or(""))
        );
    }
    if kind == NodeKind::Attribute {
        return format!(
            "{owner}/@*[local-name()={} and namespace-uri()={}]",
            literal(doc.local_name(node).expect("attribute name")),
            literal(doc.namespace_uri(node).unwrap_or("")),
        );
    }
    let test = match kind {
        NodeKind::Element => "*",
        NodeKind::Text | NodeKind::CData => "text()",
        NodeKind::Comment => "comment()",
        NodeKind::ProcessingInstruction => "processing-instruction()",
        other => panic!("unsupported selected node {other:?}"),
    };
    let same_kind = |candidate| {
        doc.kind(candidate) == kind
            || (doc.kind(candidate).is_character_data() && kind.is_character_data())
    };
    let index = doc
        .cursor_children(parent)
        .take_while(|&child| child != node)
        .filter(|&child| same_kind(child))
        .count()
        + 1;
    format!("{owner}/{test}[{index}]")
}
