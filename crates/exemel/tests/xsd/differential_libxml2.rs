//! Differential validation against **libxml2's** XSD engine — a second, independent schema validator
//! beyond the (authoritative) W3C XSTS conformance run. libxml2 is loaded at runtime via `dlopen`
//! (`libloading`); when it (or its schema support) is absent the whole suite skips, so it never
//! blocks a machine without libxml2. `EXEMEL_REQUIRE_LIBXML2` turns that skip into a failure. The check is intentionally scoped to inputs where XSD 1.0
//! semantics are unambiguous (single-element schemas over built-in datatypes), so a disagreement
//! signals a real exemel bug rather than one of the many documented libxml2/exemel divergences on
//! exotic constructs.
//!
//! (An analogous libxslt runtime differential for XSLT was considered, but libxslt is not part of
//! the standard toolchain here and the OASIS suite + pinned Saxon outputs already anchor XSLT; it is
//! left as an env-gated follow-up.)
#![expect(
    clippy::unwrap_used,
    clippy::multiple_unsafe_ops_per_block,
    reason = "dev-only FFI differential-test harness"
)]

#[path = "../support/libxml2_requirement.rs"]
mod libxml2_requirement;

use super::support::compile_and_validate;
use core::ptr;
use libxml2_requirement::libxml2_unavailable;
use std::env;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Barrier, OnceLock};

use std::os::raw::{c_char, c_int, c_void};

use core::array;
use libloading::{Library, Symbol};
use std::thread;

const OPTS: c_int = 1 << 5 | 1 << 6 | 1 << 11; // NOERROR | NOWARNING | NONET
static INITIALIZATIONS: AtomicUsize = AtomicUsize::new(0);

type XmlReadMemory =
    unsafe extern "C" fn(*const c_char, c_int, *const c_char, *const c_char, c_int) -> *mut c_void;
type XmlFreeDoc = unsafe extern "C" fn(*mut c_void);
type XmlInitParser = unsafe extern "C" fn();
type NewMemParserCtxt = unsafe extern "C" fn(*const c_char, c_int) -> *mut c_void;
type SchemaParse = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FreeParserCtxt = unsafe extern "C" fn(*mut c_void);
type NewValidCtxt = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type ValidateDoc = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type FreeValidCtxt = unsafe extern "C" fn(*mut c_void);
type SchemaFree = unsafe extern "C" fn(*mut c_void);
type SetStructuredErrorFunc =
    unsafe extern "C" fn(*mut c_void, Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>);

/// A no-op structured-error sink so libxml2 does not print schema diagnostics to stderr.
///
/// # Safety
/// Both pointers can be null or dangling: this callback neither dereferences nor retains them.
/// Callers must use the declared C ABI. There are no additional pointer-validity requirements.
unsafe extern "C" fn silence(_ctx: *mut c_void, _err: *mut c_void) {}

/// A dynamically loaded libxml2 exposing the XSD parse/validate entry points.
struct LibXml2 {
    lib: Library,
}

impl LibXml2 {
    fn load() -> Option<&'static Self> {
        static LIBRARY: OnceLock<Option<LibXml2>> = OnceLock::new();
        LIBRARY.get_or_init(Self::load_once).as_ref()
    }

    fn load_once() -> Option<Self> {
        let defaults = [
            "libxml2.so.16",
            "libxml2.so.2",
            "libxml2.so",
            "libxml2.dylib",
        ];
        let override_name = env::var("EXEMEL_LIBXML2_LIBRARY").ok();
        let names = override_name
            .as_deref()
            .map_or_else(|| defaults.to_vec(), |name| vec![name]);
        for name in names {
            // SAFETY: the system search path and EXEMEL_LIBXML2_LIBRARY are trusted test inputs.
            // The chosen libxml2's initialization and termination routines are safe in this
            // process. Never point the override or loader path at an untrusted library.
            let Ok(lib) = (unsafe { Library::new(name) }) else {
                continue;
            };
            // SAFETY: xmlSchemaParse has the stable C ABI declared by SchemaParse.
            if unsafe { lib.get::<SchemaParse>(b"xmlSchemaParse\0") }.is_ok() {
                // SAFETY: xmlInitParser is void(void), and OnceLock serializes its only call.
                // The static library handle remains loaded for the rest of the process.
                unsafe { lib.get::<XmlInitParser>(b"xmlInitParser\0").unwrap()() };
                INITIALIZATIONS.fetch_add(1, Ordering::SeqCst);
                if let Ok(set) =
                    // SAFETY: the symbol's stable C signature matches SetStructuredErrorFunc.
                    unsafe {
                        lib.get::<SetStructuredErrorFunc>(b"xmlSetStructuredErrorFunc\0")
                    }
                {
                    // SAFETY: silence uses the declared ABI, retains no pointers, and lives for
                    // the process lifetime. Its ignored context is permitted to be null.
                    unsafe { set(ptr::null_mut(), Some(silence)) };
                }
                return Some(Self { lib });
            }
        }
        None
    }

    /// libxml2's verdict for `instance` against `schema`: `Some(true)` valid, `Some(false)` invalid,
    /// `None` when libxml2 cannot compile the schema or the run is inconclusive (kept out of the
    /// comparison rather than counted as a disagreement).
    fn validates(&self, schema: &str, instance: &str) -> Option<bool> {
        let slen = c_int::try_from(schema.len()).ok()?;
        let ilen = c_int::try_from(instance.len()).ok()?;
        // SAFETY: every symbol is resolved from the same libxml2 and matches its stable C ABI. We
        // own each returned pointer and free it exactly once; buffers outlive the calls that read
        // them; a null return short-circuits before use.
        unsafe {
            let new_parser: Symbol<NewMemParserCtxt> =
                self.lib.get(b"xmlSchemaNewMemParserCtxt\0").ok()?;
            let parse: Symbol<SchemaParse> = self.lib.get(b"xmlSchemaParse\0").ok()?;
            let free_parser: Symbol<FreeParserCtxt> =
                self.lib.get(b"xmlSchemaFreeParserCtxt\0").ok()?;
            let new_valid: Symbol<NewValidCtxt> = self.lib.get(b"xmlSchemaNewValidCtxt\0").ok()?;
            let validate_doc: Symbol<ValidateDoc> = self.lib.get(b"xmlSchemaValidateDoc\0").ok()?;
            let free_valid: Symbol<FreeValidCtxt> =
                self.lib.get(b"xmlSchemaFreeValidCtxt\0").ok()?;
            let free_schema: Symbol<SchemaFree> = self.lib.get(b"xmlSchemaFree\0").ok()?;
            let read: Symbol<XmlReadMemory> = self.lib.get(b"xmlReadMemory\0").ok()?;
            let free_doc: Symbol<XmlFreeDoc> = self.lib.get(b"xmlFreeDoc\0").ok()?;

            let pctxt = new_parser(schema.as_ptr().cast(), slen);
            if pctxt.is_null() {
                return None;
            }
            let sch = parse(pctxt);
            free_parser(pctxt);
            if sch.is_null() {
                return None; // libxml2 could not compile the schema
            }
            let vctxt = new_valid(sch);
            if vctxt.is_null() {
                free_schema(sch);
                return None;
            }
            let doc = read(
                instance.as_ptr().cast(),
                ilen,
                ptr::null(),
                ptr::null(),
                OPTS,
            );
            if doc.is_null() {
                free_valid(vctxt);
                free_schema(sch);
                return None;
            }
            let rc = validate_doc(vctxt, doc);
            free_doc(doc);
            free_valid(vctxt);
            free_schema(sch);
            match rc {
                0 => Some(true),
                r if r > 0 => Some(false),
                _ => None, // libxml2 internal error: inconclusive
            }
        }
    }
}

#[test]
fn concurrent_native_validators_initialize_libxml2_once() {
    let barrier = Barrier::new(2);
    let results = thread::scope(|scope| {
        let workers: [_; 2] = array::from_fn(|_| {
            scope.spawn(|| {
                barrier.wait();
                LibXml2::load().and_then(|library| {
                    library.validates(
                        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                 <xs:element name='r' type='xs:int'/></xs:schema>",
                        "<r>7</r>",
                    )
                })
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

/// Generated valid schema+instance pairs must validate in exemel, and — when libxml2 reaches a
/// conclusive verdict — in libxml2 too. Skips cleanly if libxml2/its schema support is absent.
#[test]
fn generated_valid_pairs_agree_with_libxml2() {
    use bolero::check;
    let Some(xml2) = LibXml2::load() else {
        libxml2_unavailable("generated schema differential");
        return;
    };
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let (schema, instance) = exemel_test_corpus::generate::schema_and_valid_instance(data);
        assert!(
            compile_and_validate(&schema, &instance, |_| None).is_ok(),
            "exemel rejected a valid pair:\n{schema}\n{instance}"
        );
        if let Some(v) = xml2.validates(&schema, &instance) {
            assert!(
                v,
                "libxml2 rejected what exemel accepts:\n{schema}\n{instance}"
            );
        }
    });
}

/// A curated table of built-in-datatype values whose validity is unambiguous. exemel's verdict must
/// match `expected`, and libxml2's (when conclusive) must match exemel's.
#[test]
fn curated_builtin_verdicts_match_libxml2() {
    let xml2 = LibXml2::load();
    if xml2.is_none() {
        libxml2_unavailable("libxml2 half of the built-in datatype comparison");
    }
    let cases: &[(&str, &str, bool)] = &[
        ("xs:integer", "-42", true),
        ("xs:integer", "abc", false),
        ("xs:integer", "3.5", false),
        ("xs:boolean", "true", true),
        ("xs:boolean", "1", true),
        ("xs:boolean", "maybe", false),
        ("xs:decimal", "3.14", true),
        ("xs:decimal", "1e3", false),
        ("xs:date", "2020-02-29", true),
        ("xs:date", "2021-02-29", false),
        ("xs:date", "2020-13-01", false),
        ("xs:double", "1.5E3", true),
        ("xs:double", "NaN", true),
        ("xs:anyURI", "urn:x", true),
        ("xs:string", "anything at all", true),
    ];
    for &(ty, value, expected) in cases {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="doc" type="{ty}"/></xs:schema>"#
        );
        let instance = format!("<doc>{value}</doc>");
        let got = compile_and_validate(&schema, &instance, |_| None).is_ok();
        assert_eq!(got, expected, "exemel verdict for {ty} = {value:?}");
        if let Some(x) = xml2.as_ref().and_then(|l| l.validates(&schema, &instance)) {
            assert_eq!(x, expected, "libxml2 disagrees on {ty} = {value:?}");
        }
    }
}
