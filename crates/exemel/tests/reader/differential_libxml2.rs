//! Differential well-formedness tests of the reader against the **system libxml2** — a second,
//! independent, and strict reference parser beyond quick-xml.
//!
//! libxml2 is loaded at *runtime* via `dlopen` (`libloading`), calling only the stable C entry
//! points `xmlReadMemory`/`xmlFreeDoc`, so it needs **no** `-dev` headers or `pkg-config`. When the
//! shared library is not installed the tests skip cleanly (the same policy as the fetched
//! conformance corpora), so the suite stays green on machines without libxml2.
//! `EXEMEL_REQUIRE_LIBXML2` turns that skip into a failure.
#![expect(
    clippy::unwrap_used,
    clippy::multiple_unsafe_ops_per_block,
    reason = "dev-only FFI differential-test harness"
)]

#[path = "../support/libxml2_requirement.rs"]
mod libxml2_requirement;

use core::array;
use exemel::stream::adapters::StringEventReader;
use libloading::{Library, Symbol};
use libxml2_requirement::libxml2_unavailable;
use std::ffi::c_void;
use std::fs;
use std::os::raw::{c_char, c_int};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Barrier, OnceLock};
use std::thread;

static INITIALIZATIONS: AtomicUsize = AtomicUsize::new(0);

/// `xmlDocPtr xmlReadMemory(const char *buffer, int size, const char *URL, const char *encoding,
/// int options)` — parses an in-memory document, returning a non-null `xmlDocPtr` on success or
/// null when the input is not well-formed.
type XmlReadMemory =
    unsafe extern "C" fn(*const c_char, c_int, *const c_char, *const c_char, c_int) -> *mut c_void;
/// `void xmlFreeDoc(xmlDocPtr)`.
type XmlFreeDoc = unsafe extern "C" fn(*mut c_void);
type XmlInitParser = unsafe extern "C" fn();

/// `XML_PARSE_NOERROR | XML_PARSE_NOWARNING | XML_PARSE_NONET` — suppress libxml2's stderr
/// diagnostics and forbid any network access for external references.
const OPTS: c_int = 32 | 64 | 2048;

/// A dynamically loaded libxml2 exposing just the two entry points the differential needs.
struct LibXml2 {
    lib: Library,
}

impl LibXml2 {
    /// Load the system libxml2, trying the common SONAMEs; returns `None` if none can be opened or
    /// the expected symbols are missing.
    fn load() -> Option<&'static Self> {
        static LIBRARY: OnceLock<Option<LibXml2>> = OnceLock::new();
        LIBRARY.get_or_init(Self::load_once).as_ref()
    }

    fn load_once() -> Option<Self> {
        for name in [
            "libxml2.so.16",
            "libxml2.so.2",
            "libxml2.so",
            "libxml2.dylib",
        ] {
            // SAFETY: this harness runs with trusted system libraries and a trusted loader search
            // path. The selected libxml2's initialization and termination routines are safe
            // in this process. Do not run with an untrusted library on that path.
            let Ok(lib) = (unsafe { Library::new(name) }) else {
                continue;
            };
            // SAFETY: xmlReadMemory has the stable C ABI declared by XmlReadMemory.
            if unsafe { lib.get::<XmlReadMemory>(b"xmlReadMemory\0") }.is_ok() {
                // SAFETY: xmlInitParser is void(void), and OnceLock serializes its only call.
                // The static library handle remains loaded for the rest of the process.
                unsafe { lib.get::<XmlInitParser>(b"xmlInitParser\0").unwrap()() };
                INITIALIZATIONS.fetch_add(1, Ordering::SeqCst);
                return Some(Self { lib });
            }
        }
        None
    }

    /// Whether libxml2 parses `xml` as a well-formed document.
    fn accepts(&self, xml: &str) -> bool {
        let len = c_int::try_from(xml.len()).unwrap_or(c_int::MAX);
        // SAFETY: `xmlReadMemory` reads exactly `len` bytes from `xml`'s buffer (no NUL required)
        // and returns an owning `xmlDocPtr` or null; a non-null result is freed with `xmlFreeDoc`.
        // Both symbols were resolved from the same library and match libxml2's stable ABI.
        unsafe {
            let read: Symbol<XmlReadMemory> = self.lib.get(b"xmlReadMemory\0").unwrap();
            let free: Symbol<XmlFreeDoc> = self.lib.get(b"xmlFreeDoc\0").unwrap();
            let doc = read(xml.as_ptr().cast(), len, ptr::null(), ptr::null(), OPTS);
            if doc.is_null() {
                false
            } else {
                free(doc);
                true
            }
        }
    }
}

#[test]
fn concurrent_native_readers_initialize_libxml2_once() {
    let barrier = Barrier::new(2);
    let results = thread::scope(|scope| {
        let workers: [_; 2] = array::from_fn(|_| {
            scope.spawn(|| {
                barrier.wait();
                LibXml2::load().map(|library| library.accepts("<r/>"))
            })
        });
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    if results.iter().all(Option::is_none) {
        libxml2_unavailable("native initialization control");
        return;
    }
    assert_eq!(results, [Some(true), Some(true)]);
    assert_eq!(INITIALIZATIONS.load(Ordering::SeqCst), 1);
}

/// Whether exemel parses `xml` to EOF without reporting any error.
fn exemel_accepts(xml: &str) -> bool {
    let mut r = StringEventReader::from_str(xml);
    while let Some(ev) = r.next_event() {
        if ev.is_err() {
            return false;
        }
    }
    true
}

/// Build an always-well-formed XML document from arbitrary bytes (a stack-balanced element tree
/// under a fixed root that binds the `ns` prefix, interspersed with text/comments/PIs).
fn build_well_formed(bytes: &[u8]) -> String {
    const NAMES: [&str; 5] = ["a", "b", "c", "ns:d", "e"];
    let mut s = String::from("<root xmlns:ns=\"urn:x\">");
    let mut stack: Vec<&str> = vec!["root"];
    for &b in bytes {
        match b % 5 {
            0 if stack.len() < 40 => {
                let n = NAMES[(usize::from(b) / 5) % NAMES.len()];
                s.push('<');
                s.push_str(n);
                s.push('>');
                stack.push(n);
            }
            1 if stack.len() > 1 => {
                let n = stack.pop().unwrap();
                s.push_str("</");
                s.push_str(n);
                s.push('>');
            }
            2 => s.push_str("text"),
            3 => s.push_str("<!-- c -->"),
            _ => s.push_str("<?pi d?>"),
        }
    }
    while let Some(n) = stack.pop() {
        s.push_str("</");
        s.push_str(n);
        s.push('>');
    }
    s
}

/// Every generated well-formed document must be accepted by *both* exemel and libxml2 — a reference
/// parser confirms exemel never wrongly rejects valid XML (guards against over-strictness).
#[test]
fn generated_well_formed_xml_accepted_by_both() {
    let Some(lx) = LibXml2::load() else {
        libxml2_unavailable("libxml2 differential");
        return;
    };
    bolero::check!()
        .with_type::<Vec<u8>>()
        .for_each(|data: &Vec<u8>| {
            let xml = build_well_formed(data);
            assert!(
                exemel_accepts(&xml),
                "exemel rejected well-formed XML:\n{xml}"
            );
            assert!(lx.accepts(&xml), "libxml2 rejected well-formed XML:\n{xml}");
        });
}

/// On the curated seed corpus, exemel and libxml2 agree on the well-formedness verdict (the samples
/// are unambiguously well-formed or not, so both strict parsers must return the same answer).
#[test]
fn seed_corpus_wellformedness_agrees_with_libxml2() {
    let Some(lx) = LibXml2::load() else {
        libxml2_unavailable("libxml2 differential");
        return;
    };
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reader/data/corpus");
    let mut checked = 0usize;
    for entry in fs::read_dir(dir).expect("corpus dir") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("xml") {
            continue;
        }
        let xml = fs::read_to_string(&path).unwrap();
        checked += 1;
        assert_eq!(
            exemel_accepts(&xml),
            lx.accepts(&xml),
            "well-formedness verdict disagreement in {}",
            path.display()
        );
    }
    assert!(checked > 0, "no corpus files were found");
}
