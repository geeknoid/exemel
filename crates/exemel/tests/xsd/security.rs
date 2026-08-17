//! Known-XML-exploit regression suite for XSD validation.
//!
//! `xs:import`/`xs:include`/`xs:redefine` carry a `schemaLocation` URI, another retrieval vector.
//! `Schema::compile` must never fetch a local file or remote resource for a `schemaLocation`;
//! multi-document schemas require the caller to provide parsed documents explicitly.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

#[cfg(target_os = "linux")]
use crate::support::ValidateLoadedDocument as _;
use std::fs;
#[cfg(target_os = "linux")]
use std::io::ErrorKind;
use std::net::TcpStream;
use std::path::PathBuf;

use crate::support::{request, schema_with_pattern};
use exemel::ErrorCategory;
use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;
use exemel::xsd::SchemaForStreaming;
use exemel::xsd::ValidationErrorCategory;
use std::ffi::CString;
#[cfg(target_os = "linux")]
use std::io;
#[cfg(target_os = "linux")]
use std::io::Read;
use std::io::Write;
use std::net::{SocketAddr, TcpListener};
#[cfg(target_os = "linux")]
use std::os::fd::FromRawFd;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

#[test]
fn upa_work_is_shared_across_complex_types() {
    use exemel::xsd::{CompilationError, CompilationResource, SchemaOptions};

    let declaration = r#"<xs:choice><xs:element name="x"/><xs:element name="y"/><xs:element name="z"/></xs:choice>"#;
    let one = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="A">{declaration}</xs:complexType></xs:schema>"#
    );
    let two = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="A">{declaration}</xs:complexType><xs:complexType name="B">{declaration}</xs:complexType></xs:schema>"#
    );
    let options = SchemaOptions::new().with_max_upa_work(60);
    crate::support::compile_str_with_options(&one, |_| None, &options).unwrap();
    assert!(matches!(
        crate::support::compile_str_with_options(&two, |_| None, &options),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::UpaWork,
            limit: 60,
            ..
        })
    ));
    let deferred = one.replacen(
        "<xs:complexType",
        r#"<xs:redefine schemaLocation="base.xsd"/><xs:complexType"#,
        1,
    );
    assert!(matches!(
        crate::support::compile_str_with_options(
            deferred,
            |_| Some(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#.to_string()),
            &SchemaOptions::new().with_max_upa_work(0),
        ),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::UpaWork,
            limit: 0,
            ..
        })
    ));
}

#[test]
fn exhausted_aggregate_automaton_budgets_keep_generic_matching() {
    use exemel::dom::ReadOnlyDocument;
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::SchemaOptions;

    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:choice minOccurs="0" maxOccurs="unbounded"><xs:element name="a"/><xs:element name="b"/></xs:choice>
        <xs:element name="c"/>
      </xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    for options in [
        SchemaOptions::new().with_max_automaton_build_work(0),
        SchemaOptions::new().with_max_automaton_table_entries(0),
        SchemaOptions::new(),
    ] {
        let schema = crate::support::compile_str_with_options(xsd, |_| None, &options).unwrap();
        for (xml, valid) in [
            ("<r><c/></r>", true),
            ("<r><a/><b/><a/><c/></r>", true),
            ("<r><a/></r>", false),
            ("<r><c/><a/></r>", false),
        ] {
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
        }
    }
}

#[test]
fn repeated_identity_fields_charge_bytes_entries_and_work_in_both_validators() {
    use exemel::dom::ReadOnlyDocument;
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{AssessmentError, ValidationErrorCategory};

    let source = |count| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="r"><xs:complexType><xs:sequence>
              <xs:element name="i" type="xs:string" maxOccurs="unbounded"/>
            </xs:sequence></xs:complexType><xs:key name="K"><xs:selector xpath="i"/>
            {}</xs:key></xs:element></xs:schema>"#,
            "<xs:field xpath=\".\"/>".repeat(count)
        )
    };
    let xml = format!("<r><i>{}</i></r>", "x".repeat(256));
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    for count in [1, 8] {
        let xsd = source(count);
        for limit in 0..3 {
            let dom = crate::support::compile_str(&xsd, |_| None).unwrap();
            let stream = crate::support::compile_streaming_str(&xsd, |_| None).unwrap();
            let (dom, stream) = match limit {
                0 => (
                    dom.with_max_identity_tuple_bytes(4096),
                    stream.with_max_identity_tuple_bytes(4096),
                ),
                1 => (
                    dom.with_max_identity_tuple_entries(16),
                    stream.with_max_identity_tuple_entries(16),
                ),
                _ => (
                    dom.with_max_validation_work(5000),
                    stream.with_max_validation_work(5000),
                ),
            };
            let result = dom.validate(&doc);
            let stream_result = (|| {
                let mut reader = StringEventReader::from_str(&xml);
                let mut validator = stream.validate_events();
                while let Some(event) = reader.next_event() {
                    validator.push(&event.unwrap())?;
                }
                validator.finish()
            })();
            if count == 1 {
                assert!(result.unwrap().is_valid(), "DOM limit {limit}");
                assert!(stream_result.unwrap().is_valid(), "stream limit {limit}");
            } else {
                assert_eq!(
                    result.unwrap_err().category(),
                    ErrorCategory::ResourceLimit,
                    "DOM limit {limit}"
                );
                assert!(
                    matches!(
                        stream_result,
                        Err(AssessmentError::Processing(ref errors))
                            if errors.iter().any(|e| e.category() == ValidationErrorCategory::ResourceLimit)
                    ),
                    "stream limit {limit}: {stream_result:?}"
                );
            }
        }
    }
}

#[test]
fn shared_schema_expansion_is_charged_even_when_groups_are_empty() {
    use exemel::xsd::{CompilationError, CompilationResource, SchemaOptions};

    for kind in ["group", "attributeGroup", "element"] {
        let mut source = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for i in 0..8 {
            let next = i + 1;
            let reference = format!(r#"<xs:{kind} ref="g{next}"/>"#);
            match kind {
                "group" => source.push_str(&format!(
                    r#"<xs:group name="g{i}"><xs:sequence>{reference}{reference}</xs:sequence></xs:group>"#
                )),
                "attributeGroup" => source.push_str(&format!(
                    r#"<xs:attributeGroup name="g{i}">{reference}{reference}</xs:attributeGroup>"#
                )),
                _ => source.push_str(&format!(
                    r#"<xs:element name="g{i}"><xs:complexType><xs:sequence>{reference}{reference}</xs:sequence></xs:complexType></xs:element>"#
                )),
            }
        }
        match kind {
            "group" => source.push_str(
                r#"<xs:group name="g8"><xs:sequence/></xs:group><xs:element name="root"><xs:complexType><xs:group ref="g0"/></xs:complexType></xs:element>"#,
            ),
            "attributeGroup" => source.push_str(
                r#"<xs:attributeGroup name="g8"/><xs:element name="root"><xs:complexType><xs:attributeGroup ref="g0"/></xs:complexType></xs:element>"#,
            ),
            _ => source.push_str(r#"<xs:element name="g8" type="xs:string"/>"#),
        }
        source.push_str("</xs:schema>");
        let error = crate::support::compile_str_with_options(
            &source,
            |_| None,
            &SchemaOptions::default().with_max_component_expansions(64),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CompilationError::ResourceLimit {
                    resource: CompilationResource::ComponentExpansions,
                    limit: 64,
                    ..
                }
            ),
            "{kind}: {error}"
        );
        crate::support::compile_str(&source, |_| None).unwrap();
    }
}

#[test]
fn component_expansion_budget_is_shared_by_supplied_schema_documents() {
    use exemel::xsd::{CompilationError, CompilationResource, SchemaOptions};

    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:include schemaLocation="child.xsd"/>
      <xs:element name="a" type="xs:string"/></xs:schema>"#;
    let child = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="b" type="xs:string"/></xs:schema>"#;
    let options = SchemaOptions::default().with_max_component_expansions(4);
    crate::support::compile_str_with_options(child, |_| None, &options).unwrap();
    let error =
        crate::support::compile_str_with_options(main, |_| Some(child.to_string()), &options)
            .unwrap_err();
    assert!(matches!(
        error,
        CompilationError::ResourceLimit {
            resource: CompilationResource::ComponentExpansions,
            limit: 4,
            ..
        }
    ));
}

#[test]
fn cumulative_schema_limits_stop_distinct_include_chain() {
    use exemel::xsd::{Schema, SchemaOptions};
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="0.xsd"/></xs:schema>"#;
    let resolved = |location: &str| {
        let level: usize = location.trim_end_matches(".xsd").parse().unwrap();
        Some(format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="{}.xsd"/></xs:schema>"#,
            level + 1
        ))
    };
    let options = SchemaOptions::default().with_max_schema_documents(3);
    let calls = AtomicUsize::new(0);
    let error = crate::support::compile_str_with_options(
        main,
        |location| {
            calls.fetch_add(1, Ordering::SeqCst);
            resolved(location)
        },
        &options,
    )
    .unwrap_err();
    assert!(error.to_string().contains("cumulative schema limit"));
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    let compiler = Schema::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(main)).unwrap(),
        options.with_max_schema_requests(1),
    )
    .unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "0.xsd");
    let answer = if let Some(text) = resolved("0.xsd") {
        pending.provide(ReadOnlyDocument::parse(StringEventReader::from_str(&text)).unwrap())
    } else {
        pending.unavailable()
    };
    assert!(answer.unwrap_err().to_string().contains("request limit"));

    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(main)).unwrap();
    let size = doc.to_xml_string().unwrap().len();
    let compiler = Schema::compile_with_options(
        doc,
        SchemaOptions::default().with_max_schema_serialized_bytes(size + 1),
    )
    .unwrap();
    let pending = request(compiler);
    let text = resolved("0.xsd").unwrap();
    let error = pending
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str(&text)).unwrap())
        .unwrap_err();
    assert!(error.to_string().contains("schema limit"));
}

#[test]
fn dom_main_and_reference_respect_serialized_byte_boundaries() {
    use exemel::xsd::{Schema, SchemaOptions};

    let plain = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="plain" type="xs:string"/></xs:schema>"#,
    ))
    .unwrap();
    let plain_size = plain.to_xml_string().unwrap().len();
    Schema::compile_with_options(
        ReadOnlyDocument::from_document(&plain).unwrap(),
        SchemaOptions::default().with_max_schema_serialized_bytes(plain_size),
    )
    .unwrap()
    .into_result()
    .unwrap()
    .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
        "<plain/>",
    )))
    .unwrap();
    assert!(
        Schema::compile_with_options(
            plain,
            SchemaOptions::default().with_max_schema_serialized_bytes(plain_size - 1)
        )
        .is_err()
    );

    let main = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:include schemaLocation="child.xsd"/></xs:schema>"#,
    ))
    .unwrap();
    let child = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="child" type="xs:string"/></xs:schema>"#,
    ))
    .unwrap();
    let combined_size = main.to_xml_string().unwrap().len() + child.to_xml_string().unwrap().len();
    for (limit, succeeds) in [(combined_size, true), (combined_size - 1, false)] {
        let compiler = Schema::compile_with_options(
            ReadOnlyDocument::from_document(&main).unwrap(),
            SchemaOptions::default().with_max_schema_serialized_bytes(limit),
        )
        .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "child.xsd");
        let answer = pending.provide(ReadOnlyDocument::from_document(&child).unwrap());
        assert_eq!(answer.is_ok(), succeeds);
        if succeeds {
            answer
                .unwrap()
                .into_result()
                .unwrap()
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    "<child/>",
                )))
                .unwrap();
        } else {
            assert!(
                answer
                    .unwrap_err()
                    .to_string()
                    .contains("cumulative schema limit")
            );
        }
    }
}

#[cfg(target_os = "linux")]
struct FileOpenProbe(fs::File);

#[cfg(target_os = "linux")]
impl FileOpenProbe {
    fn watch(path: &Path) -> Self {
        let name = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: inotify_init1 takes only the documented NONBLOCK and CLOEXEC flag bits and no pointers.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0, "inotify_init1: {}", io::Error::last_os_error());
        // SAFETY: fd is a valid, newly created descriptor with no other owner.
        let file = unsafe { fs::File::from_raw_fd(fd) };
        // SAFETY: file keeps fd open and name is a live NUL-terminated path.
        let watch = unsafe { libc::inotify_add_watch(fd, name.as_ptr(), libc::IN_OPEN) };
        assert!(
            watch >= 0,
            "inotify_add_watch: {}",
            io::Error::last_os_error()
        );
        Self(file)
    }

    fn opened(&mut self) -> bool {
        let mut event = [0; 256];
        match self.0.read(&mut event) {
            Ok(n) => n != 0,
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(error) => panic!("inotify read: {error}"),
        }
    }
}

struct LocalSchema {
    path: PathBuf,
    _scratch: crate::scratch_dir::ScratchDir,
}

impl LocalSchema {
    fn new() -> Self {
        let scratch = crate::scratch_dir::ScratchDir::new();
        let path = scratch.path().join("no-fetch.xsd");
        fs::write(&path, b"<xs:schema/>").unwrap();
        Self {
            path,
            _scratch: scratch,
        }
    }
}

struct FetchProbe {
    address: SocketAddr,
    stop: Arc<Mutex<Option<SocketAddr>>>,
    worker: Option<JoinHandle<usize>>,
}

impl FetchProbe {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(Mutex::new(None));
        let stopping = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            let mut requests = 0;
            loop {
                let (mut stream, peer) = listener.accept().unwrap();
                if *stopping.lock().unwrap() == Some(peer) {
                    return requests;
                }
                requests += 1;
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        Self {
            address,
            stop,
            worker: Some(worker),
        }
    }

    fn requests(mut self) -> usize {
        self.finish().unwrap().unwrap()
    }

    fn finish(&mut self) -> Option<thread::Result<usize>> {
        let worker = self.worker.take()?;
        {
            // Hold the lock until the worker can identify the connection that wakes it.
            let mut stop = self.stop.lock().unwrap();
            match TcpStream::connect(self.address) {
                Ok(wake) => *stop = Some(wake.local_addr().unwrap()),
                Err(error) if !worker.is_finished() => {
                    panic!("cannot wake loopback probe: {error}")
                }
                Err(_) => {}
            }
        }
        Some(worker.join())
    }
}

impl Drop for FetchProbe {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[test]
fn loopback_probe_catches_an_ignored_fast_fetch() {
    let probe = FetchProbe::new();
    let _connection = TcpStream::connect(probe.address).unwrap();
    assert_eq!(probe.requests(), 1);
}

#[test]
fn schema_location_import_is_not_fetched_by_default() {
    let probe = FetchProbe::new();
    let local = LocalSchema::new();
    #[cfg(target_os = "linux")]
    let mut file_probe = FileOpenProbe::watch(&local.path);
    #[cfg(target_os = "linux")]
    {
        let _file = fs::File::open(&local.path).unwrap();
        assert!(
            file_probe.opened(),
            "file-open canary failed its positive control"
        );
    };
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:import namespace="urn:x" schemaLocation="file://{}"/>
        <xs:import namespace="urn:y" schemaLocation="http://{}/probe.xsd"/>
        <xs:element name="a" type="xs:string"/>
      </xs:schema>"#,
        local.path.display(),
        probe.address
    );
    let result = crate::support::compile_and_validate(&schema, "<a>hi</a>", |_| None);
    assert!(result.is_ok(), "unexpected error: {result:?}");
    #[cfg(target_os = "linux")]
    assert!(!file_probe.opened(), "schema import opened a local file");
    assert_eq!(probe.requests(), 0, "schema import fetched a URL");
}

#[test]
fn schema_location_ssrf_is_not_fetched_by_default() {
    let probe = FetchProbe::new();
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:include schemaLocation="http://{}/probe.xsd"/>
        <xs:element name="a" type="xs:string"/>
      </xs:schema>"#,
        probe.address
    );
    let result = crate::support::compile_and_validate(&schema, "<a>hi</a>", |_| None);

    assert!(result.is_ok(), "unexpected error: {result:?}");
    assert_eq!(probe.requests(), 0, "schema include fetched a URL");
}

// ---------------------------------------------------------------------------
// Recursive-schema denial of service (stack exhaustion)
// ---------------------------------------------------------------------------

#[test]
fn recursive_element_schema_does_not_overflow_the_stack() {
    // A self-referential element tree must compile and validate without unbounded recursion.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="node">
          <xs:complexType>
            <xs:sequence>
              <xs:element ref="node" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:schema>"#;
    // Deeply-nested recursive instance: must not crash, and should validate.
    let mut inst = String::new();
    for _ in 0..400 {
        inst.push_str("<node>");
    }
    inst.push_str("<node/>");
    for _ in 0..400 {
        inst.push_str("</node>");
    }
    assert!(crate::support::compile_and_validate(schema, &inst, |_| None).is_ok());
}

#[test]
fn deep_non_fast_path_validation_fails_closed_without_stack_overflow() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="node">
          <xs:complexType mixed="true">
            <xs:sequence>
              <xs:element ref="node" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:schema>"#;
    let mut inst = String::new();
    for _ in 0..400 {
        inst.push_str("<node>");
    }
    inst.push_str("<node/>");
    for _ in 0..400 {
        inst.push_str("</node>");
    }
    let errors = crate::support::compile_and_validate(schema, &inst, |_| None).unwrap_err();
    assert!(
        errors.to_string().contains("maximum element nesting depth"),
        "{errors:?}"
    );
}

#[test]
fn self_referential_type_derivation_does_not_overflow_the_stack() {
    // A complex type that extends itself (a pathological but legal-to-parse cycle) must be bounded
    // by the compile recursion guard rather than exhausting the stack.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="t">
          <xs:complexContent>
            <xs:extension base="t"><xs:sequence><xs:element name="x" type="xs:string"/></xs:sequence></xs:extension>
          </xs:complexContent>
        </xs:complexType>
        <xs:element name="e" type="t"/>
      </xs:schema>"#;
    assert!(
        crate::support::compile_and_validate(schema, "<e><x>hi</x></e>", |_| None)
            .is_err_and(crate::support::is_schema_error),
        "a self-extension cycle must not compile to a permissive type"
    );
}

// ---------------------------------------------------------------------------
// Regular-expression denial of service (catastrophic backtracking / ReDoS)
// ---------------------------------------------------------------------------
//
// `xs:pattern` facets compile a caller-supplied regular expression that is then matched against
// caller-supplied instance data — both attacker-controlled in a hostile schema. exemel compiles
// the pattern to a Thompson NFA and simulates it with a sparse active-state set, giving
// *guaranteed linear-time* matching with no backtracking. That makes the classic catastrophic
// backtracking (ReDoS) attacks that cripple PCRE/.NET/Java/JS regex engines structurally
// impossible here. These tests pin that guarantee through schema compilation and validation.

#[test]
fn pattern_facet_is_immune_to_catastrophic_backtracking() {
    // Every pattern below triggers exponential-time catastrophic backtracking on a naive
    // recursive/backtracking matcher. exemel's NFA simulation charges its validation work budget
    // for every matching step, so the exact work charged for a 4x longer value must grow about 4x;
    // a backtracking regression would grow it by orders of magnitude.
    let killers = [
        "(a+)+",       // classic nested-plus
        "(a*)*",       // nested-star
        "(a|a)+",      // ambiguous alternation
        "(a|aa)+",     // overlapping alternation
        "(.*a){1,30}", // repeated greedy wildcard
        "([a-z]+)+",   // nested class-plus
    ];
    for pat in killers {
        assert_pattern_work_is_linear(pat, 64);
    }
}

/// The exact validation work charged for a value of `len` `a`s followed by a non-matching `!`,
/// which forces maximal backtracking on a backtracking matcher.
fn rejected_value_work(pattern: &str, len: usize) -> u64 {
    let mut schema = Some(
        crate::support::compile_str(schema_with_pattern(pattern), |_| None)
            .unwrap_or_else(|error| panic!("pattern {pattern:?} must compile: {error:?}")),
    );
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&format!(
        "<v>{}!</v>",
        "a".repeat(len)
    )))
    .unwrap();
    let mut admits = |limit| {
        let limited = schema.take().unwrap().with_max_validation_work(limit);
        let outcome = limited.validate(&doc);
        schema = Some(limited);
        outcome.map(|report| {
            assert!(
                !report.is_valid(),
                "pattern {pattern:?} must reject the value"
            );
        })
    };
    let work = crate::work_budget::exact_work(10_000_000, |limit| admits(limit).is_ok());
    let error = admits(work - 1).expect_err("one unit less than the exact work must fail");
    assert!(
        error
            .to_string()
            .contains("XSD validation work limit exceeded"),
        "pattern {pattern:?} refused for the wrong reason: {error}"
    );
    work
}

/// Asserts that a 4x longer value costs less than 8x the validation work for `pattern`.
fn assert_pattern_work_is_linear(pattern: &str, len: usize) {
    let small = rejected_value_work(pattern, len);
    let large = rejected_value_work(pattern, 4 * len);
    assert!(
        large < 8 * small,
        "pattern {pattern:?} charged {large} work for {} characters against {small} for {len}          — possible ReDoS regression (backtracking engine?)",
        4 * len
    );
}

#[test]
fn pattern_facet_matching_is_linear_in_input_length() {
    // Linear-time guarantee: quadrupling the instance length against a catastrophic pattern must
    // not explode. A backtracking engine would charge astronomically more work on the 4x input.
    assert_pattern_work_is_linear("(a+)+", 256);
}

#[test]
fn nested_bounded_repetition_pattern_is_capped_not_exploded() {
    // Nested bounded quantifiers such as `(a{1000}){1000}` describe a one-million-state automaton.
    // Unrolling that naively would exhaust memory; exemel caps the compiled program length
    // (`MAX_PROGRAM_LEN`) and fails closed. Compilation and validation must return promptly.
    assert_pattern_exceeds_program_cap("(a{1000}){1000}");
}

fn assert_pattern_exceeds_program_cap(pattern: &str) {
    let schema = schema_with_pattern(pattern);
    let result = crate::support::compile_and_validate(schema, "<v>aaaa</v>", |_| None);
    assert!(
        matches!(result, Err(crate::support::TestXsdError::Schema(_))),
        "{pattern} must be a schema error: {result:?}"
    );
}

#[test]
fn huge_quantifier_pattern_does_not_overflow_or_hang() {
    // A single enormous quantifier (`a{100000000}`) must not overflow integer arithmetic during
    // compilation nor attempt to allocate/unroll 100M states: checked arithmetic plus the program
    // cap make it fail closed and return immediately.
    assert_pattern_exceeds_program_cap("a{100000000}");
}

#[test]
fn character_class_subtraction_nesting_is_capped() {
    // Character-class subtraction (`[a-[b]]`) is a recursion axis distinct from grouping depth,
    // so it needs its own cap.
    let depth = 5_000;
    let mut pattern = String::with_capacity(6 * depth + 1);
    for _ in 0..depth {
        pattern.push_str("[a-[");
    }
    pattern.push('a');
    for _ in 0..depth {
        pattern.push_str("]]");
    }
    let schema = schema_with_pattern(&pattern);
    // Without the cap the recursive parse would exhaust the native stack instead of returning.
    let result = crate::support::compile_and_validate(&schema, "<v>a</v>", |_| None);
    assert!(
        matches!(result, Err(crate::support::TestXsdError::Schema(_))),
        "{depth}-deep class subtraction must be rejected as a schema error: {result:?}"
    );
}

#[test]
fn pattern_and_input_axes_are_both_bounded() {
    // Matching costs `O(program_len x value_len)`. The validation work budget charges every
    // matching step, so each axis charges linearly, and a low allowance fails closed.
    let ordinary = |repeats: usize| "a*".repeat(repeats);
    assert_pattern_work_is_linear(&ordinary(8), 16);
    let (small, large) = (
        rejected_value_work(&ordinary(8), 16),
        rejected_value_work(&ordinary(32), 16),
    );
    assert!(
        large < 8 * small,
        "a 4x longer pattern charged {large} work against {small}"
    );

    for pattern_repeats in [8usize, 32] {
        let schema =
            crate::support::compile_str(schema_with_pattern(&ordinary(pattern_repeats)), |_| None)
                .expect("pattern under the program-length cap");
        for value_len in [16usize, 64] {
            let parse =
                |xml: &str| ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            let good = parse(&format!("<v>{}</v>", "a".repeat(value_len)));
            let report = schema.validate(&good).unwrap();
            assert!(report.is_valid(), "{:?}", report.findings());
            let bad = parse(&format!("<v>{}!</v>", "a".repeat(value_len)));
            let report = schema.validate(&bad).unwrap();
            assert!(!report.is_valid(), "a non-matching value must be rejected");
            assert!(
                report
                    .findings()
                    .iter()
                    .any(|finding| { finding.category() == ValidationErrorCategory::Value })
            );
        }
    }
    let limited = crate::support::compile_str(schema_with_pattern(&ordinary(32)), |_| None)
        .unwrap()
        .with_max_validation_work(512);
    let xml = format!("<v>{}</v>", "a".repeat(64));
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    let error = limited.validate(&doc).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert!(
        error
            .to_string()
            .contains("XSD validation work limit exceeded"),
        "{error}"
    );
}

#[test]
fn unrolled_quantifier_over_large_classes_rejects_a_short_value() {
    let class = "[a-zA-Z0-9_.:;,!?@#$%^&amp;*()+=-]";
    let schema = schema_with_pattern(&format!("({}){{128}}", class.repeat(8)));
    let compiled = crate::support::compile_str(&schema, |_| None).expect("unrolled pattern");
    let valid = format!("<v>{}</v>", "a".repeat(1024));
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(&valid)).expect("document");
    assert!(compiled.validate(&document).expect("assessment").is_valid());
    let result = crate::support::compile_and_validate(schema, "<v>abc</v>", |_| None);
    assert!(
        matches!(result, Err(crate::support::TestXsdError::Invalid(_))),
        "{result:?}"
    );
}

#[test]
fn streaming_preflight_handles_deep_element_type_chain_without_stack_overflow() {
    use exemel::stream::adapters::StringEventReader;

    let build_chain = |with_assert_at_leaf: bool| {
        let depth = 160usize;
        let mut xsd = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        xsd.push_str(r#"<xs:element name="root" type="t0"/>"#);
        for i in 0..depth {
            let next = i + 1;
            xsd.push_str(&format!(
                r#"<xs:complexType name="t{i}"><xs:sequence><xs:element name="n" type="t{next}" minOccurs="0"/></xs:sequence></xs:complexType>"#
            ));
        }
        if with_assert_at_leaf {
            xsd.push_str(&format!(
                r#"<xs:complexType name="t{depth}"><xs:sequence/><xs:assert test="true()"/></xs:complexType></xs:schema>"#
            ));
        } else {
            xsd.push_str(&format!(
                r#"<xs:complexType name="t{depth}"><xs:sequence/></xs:complexType></xs:schema>"#
            ));
        }
        xsd
    };

    let streamable = build_chain(false);
    let non_streamable = build_chain(true);
    // Run on a small stack so recursive preflight would overflow while iterative preflight succeeds.
    thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || {
            let prepared = crate::support::compile_streaming_str(&streamable, |_| None).unwrap();
            let mut validator = prepared.validate_events();
            let mut reader = StringEventReader::from_str("<root><n/></root>");
            while let Some(event) = reader.next_event() {
                validator.push(&event.unwrap()).unwrap();
            }
            assert!(validator.finish().is_ok());
            assert!(crate::support::compile_streaming_str(&non_streamable, |_| None).is_err());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn name_nfa_builder_aborts_immediately_on_nested_max_occurs_restriction() {
    // Four nested minOccurs="0" maxOccurs="16" sequences would unroll to 16^4 = 65,536
    // positions and billions of follow edges unless NameNfaBuilder bails out as soon as
    // its position/edge/step budget trips.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base">
        <xs:sequence minOccurs="0" maxOccurs="16">
          <xs:sequence minOccurs="0" maxOccurs="16">
            <xs:sequence minOccurs="0" maxOccurs="16">
              <xs:sequence minOccurs="0" maxOccurs="16">
                <xs:element name="a" type="xs:string" minOccurs="0"/>
              </xs:sequence>
            </xs:sequence>
          </xs:sequence>
        </xs:sequence>
      </xs:complexType>
      <xs:complexType name="Sub">
        <xs:complexContent>
          <xs:restriction base="Base">
            <xs:sequence minOccurs="0" maxOccurs="16">
              <xs:sequence minOccurs="0" maxOccurs="16">
                <xs:sequence minOccurs="0" maxOccurs="16">
                  <xs:sequence minOccurs="0" maxOccurs="16">
                    <xs:element name="a" type="xs:string" minOccurs="0"/>
                  </xs:sequence>
                </xs:sequence>
              </xs:sequence>
            </xs:sequence>
          </xs:restriction>
        </xs:complexContent>
      </xs:complexType>
      <xs:element name="root" type="Sub"/>
    </xs:schema>"#;

    let schema = crate::support::compile_str(xsd, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<root><a/></root>")).unwrap();
    assert!(schema.validate(&doc).unwrap().is_valid());
}

#[test]
fn union_dag_traversals_are_memoized_in_compile_and_validation() {
    // 28-level binary union DAG: 2^28 (~268M) paths if unmemoized, only 56 nodes if memoized
    // across simple_derives_from_union_member, element_restriction_type_ok, and
    // simple_type_is_namespace_sensitive.
    let levels = 28usize;
    let mut dag_types = String::from(
        r#"<xs:simpleType name="a0"><xs:restriction base="xs:integer"/></xs:simpleType>
           <xs:simpleType name="b0"><xs:restriction base="xs:boolean"/></xs:simpleType>"#,
    );
    for i in 1..=levels {
        let prev = i - 1;
        dag_types.push_str(&format!(
            r#"<xs:simpleType name="a{i}"><xs:union memberTypes="a{prev} b{prev}"/></xs:simpleType>
               <xs:simpleType name="b{i}"><xs:union memberTypes="a{prev} b{prev}"/></xs:simpleType>"#
        ));
    }

    // 1. element_restriction_type_ok + simple_type_is_namespace_sensitive (with xs:assertion so
    //    enumeration is evaluated at validation time rather than precomputed).
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          {dag_types}
          <xs:complexType name="Base">
            <xs:sequence><xs:element name="x" type="a{levels}"/></xs:sequence>
          </xs:complexType>
          <xs:complexType name="Sub">
            <xs:complexContent><xs:restriction base="Base">
              <xs:sequence><xs:element name="x" type="a0"/></xs:sequence>
            </xs:restriction></xs:complexContent>
          </xs:complexType>
          <xs:element name="v">
            <xs:simpleType>
              <xs:restriction base="a{levels}">
                <xs:enumeration value="42"/>
                <xs:assertion test="true()"/>
              </xs:restriction>
            </xs:simpleType>
          </xs:element>
        </xs:schema>"#
    );
    let schema = crate::support::compile_str(xsd, |_| None).unwrap();
    let ok_doc = ReadOnlyDocument::parse(StringEventReader::from_str("<v>42</v>")).unwrap();
    assert!(schema.validate(&ok_doc).unwrap().is_valid());
    let bad_doc = ReadOnlyDocument::parse(StringEventReader::from_str("<v>99</v>")).unwrap();
    assert!(!schema.validate(&bad_doc).unwrap().is_valid());

    // 2. simple_derives_from_union_member and element_restriction_type_ok on non-member type
    //    (forces exhaustive DAG traversal without early exit).
    let subst_xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          {dag_types}
          <xs:element name="head" type="a{levels}"/>
          <xs:element name="member" type="xs:string" substitutionGroup="head"/>
          <xs:complexType name="Base">
            <xs:sequence><xs:element name="x" type="a{levels}"/></xs:sequence>
          </xs:complexType>
          <xs:complexType name="BadSub">
            <xs:complexContent><xs:restriction base="Base">
              <xs:sequence><xs:element name="x" type="xs:string"/></xs:sequence>
            </xs:restriction></xs:complexContent>
          </xs:complexType>
        </xs:schema>"#
    );
    assert!(crate::support::compile_str(subst_xsd, |_| None).is_err());
}

#[test]
fn big_decimal_range_checks_avoid_pow10_blowup_and_charge_validation_work() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{AssessmentError, ValidationErrorCategory};

    let zeros = "0".repeat(20_000);
    let min_val = format!("0.{zeros}1");
    let max_val = format!("1{zeros}");
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="v"><xs:simpleType><xs:restriction base="xs:decimal">
            <xs:minInclusive value="{min_val}"/>
            <xs:maxInclusive value="{max_val}"/>
          </xs:restriction></xs:simpleType></xs:element>
        </xs:schema>"#
    );
    let schema = crate::support::compile_str(&xsd, |_| None).unwrap();
    let streaming = crate::support::compile_streaming_str(&xsd, |_| None).unwrap();

    let validate_dom = |s: &Schema, xml: &str| {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        s.validate(&doc)
    };
    let validate_stream = |s: &SchemaForStreaming, xml: &str| {
        let mut validator = s.validate_events();
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            validator.push(&event.unwrap())?;
        }
        validator.finish()
    };

    assert!(validate_dom(&schema, "<v>1</v>").unwrap().is_valid());
    assert!(validate_stream(&streaming, "<v>1</v>").unwrap().is_valid());
    assert!(
        !validate_dom(&schema, &format!("<v>0.{zeros}01</v>"))
            .unwrap()
            .is_valid()
    );
    assert!(
        !validate_stream(&streaming, &format!("<v>0.{zeros}01</v>"))
            .unwrap()
            .is_valid()
    );
    assert!(
        !validate_dom(&schema, &format!("<v>1{zeros}1</v>"))
            .unwrap()
            .is_valid()
    );

    // Tight work budget must reject huge-digit decimal range comparisons in both DOM and streaming.
    let tight_dom = schema.with_max_validation_work(50);
    let tight_stream = streaming.with_max_validation_work(50);
    let huge = format!("<v>0.{zeros}2</v>");
    assert_eq!(
        validate_dom(&tight_dom, &huge).unwrap_err().category(),
        ErrorCategory::ResourceLimit
    );
    let stream_err = validate_stream(&tight_stream, &huge).unwrap_err();
    assert!(
        matches!(
            stream_err,
            AssessmentError::Processing(ref errs)
                if errs.iter().any(|e| e.category() == ValidationErrorCategory::ResourceLimit)
        ),
        "expected ResourceLimit in streaming, got {stream_err:?}"
    );
}

#[test]
fn streaming_atomic_enumeration_normalizes_whitespace_and_avoids_linear_fallback() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{CompilationError, CompilationResource, SchemaOptions};

    // Whitespace-normalized enumeration entries on xs:token must match without falling back to a
    // linear scan over all 500 enumeration literals.
    let mut xsd = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="v"><xs:simpleType><xs:restriction base="xs:token">"#,
    );
    xsd.push_str(r#"<xs:enumeration value="  alpha   beta  "/>"#);
    for i in 0..500 {
        xsd.push_str(&format!(r#"<xs:enumeration value="item-{i}"/>"#));
    }
    xsd.push_str("</xs:restriction></xs:simpleType></xs:element></xs:schema>");
    let prepared = crate::support::compile_streaming_str(xsd, |_| None)
        .unwrap()
        .with_max_validation_work(64);

    for (xml, expected_valid) in [
        ("<v>alpha beta</v>", true),
        ("<v>  alpha\t\nbeta </v>", true),
        ("<v>not-present</v>", false),
    ] {
        let mut validator = prepared.validate_events();
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            validator.push(&event.unwrap()).unwrap();
        }
        let report = validator.finish().unwrap();
        assert_eq!(report.is_valid(), expected_valid, "{xml}: {report:?}");
    }

    // Union enumeration preparation must enforce max_component_expansions.
    let mut union_enum = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    let mut members = String::new();
    for i in 0..20 {
        union_enum.push_str(&format!(
            r#"<xs:simpleType name="m{i}"><xs:restriction base="xs:string"/></xs:simpleType>"#
        ));
        if i > 0 {
            members.push(' ');
        }
        members.push_str(&format!("m{i}"));
    }
    union_enum.push_str(&format!(
        r#"<xs:simpleType name="U"><xs:union memberTypes="{members}"/></xs:simpleType>
          <xs:element name="v"><xs:simpleType><xs:restriction base="U">"#
    ));
    for i in 0..40 {
        union_enum.push_str(&format!(r#"<xs:enumeration value="v{i}"/>"#));
    }
    union_enum.push_str("</xs:restriction></xs:simpleType></xs:element></xs:schema>");
    let error = crate::support::compile_str_with_options(
        union_enum,
        |_| None,
        &SchemaOptions::default().with_max_component_expansions(100),
    )
    .unwrap_err();
    assert!(
        matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::ComponentExpansions,
                ..
            }
        ),
        "expected ComponentExpansions limit error, got {error:?}"
    );
}

#[test]
fn wide_attribute_types_index_namespaced_attrs_and_charge_sparse_work() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{AssessmentError, ValidationErrorCategory};

    // 180 qualified attributes (crossing MIN_INDEXED_ATTRIBUTES=32 and streaming's 128-bit mask),
    // with one required attribute at slot 160.
    let mut base_xsd = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           targetNamespace="urn:wide" xmlns:tns="urn:wide" attributeFormDefault="qualified">
          <xs:complexType name="Base"><xs:sequence/>"#,
    );
    for i in 0..180 {
        let req = if i == 160 { r#" use="required""# } else { "" };
        base_xsd.push_str(&format!(
            r#"<xs:attribute name="a{i}" type="xs:integer"{req}/>"#
        ));
    }
    let stream_xsd = format!(
        r#"{base_xsd}</xs:complexType>
          <xs:element name="root" type="tns:Base"/>
        </xs:schema>"#
    );
    let mut dom_xsd = format!(
        r#"{base_xsd}</xs:complexType>
          <xs:complexType name="Sub"><xs:complexContent><xs:restriction base="tns:Base"><xs:sequence/>"#
    );
    for i in 0..180 {
        let req = if i == 160 { r#" use="required""# } else { "" };
        dom_xsd.push_str(&format!(
            r#"<xs:attribute name="a{i}" type="xs:int"{req}/>"#
        ));
    }
    dom_xsd.push_str(
        r#"</xs:restriction></xs:complexContent></xs:complexType>
          <xs:element name="root" type="tns:Sub"/>
        </xs:schema>"#,
    );

    let schema = crate::support::compile_str(&dom_xsd, |_| None).unwrap();
    let streaming = crate::support::compile_streaming_str(&stream_xsd, |_| None).unwrap();
    // 12 qualified attributes (crossing the former DOM 8-attribute cutoff) including required a160.
    let mut attrs = String::from(r#"w:a160="160""#);
    for i in 0..11 {
        attrs.push_str(&format!(r#" w:a{i}="{i}""#));
    }
    let valid_xml = format!(r#"<w:root xmlns:w="urn:wide" {attrs}/>"#);
    let missing_req_xml = r#"<w:root xmlns:w="urn:wide" w:a0="0"/>"#;

    let run_dom = |s: &Schema, xml: &str| {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        s.validate(&doc)
    };
    let run_stream = |s: &SchemaForStreaming, xml: &str| {
        let mut validator = s.validate_events();
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            validator.push(&event.unwrap())?;
        }
        validator.finish()
    };

    assert!(run_dom(&schema, &valid_xml).unwrap().is_valid());
    assert!(run_stream(&streaming, &valid_xml).unwrap().is_valid());
    assert!(!run_dom(&schema, missing_req_xml).unwrap().is_valid());
    assert!(!run_stream(&streaming, missing_req_xml).unwrap().is_valid());

    // Sparse attribute checking must charge validation_work in both DOM and streaming.
    let tight_dom = schema.with_max_validation_work(5);
    let tight_stream = streaming.with_max_validation_work(5);
    assert_eq!(
        run_dom(&tight_dom, &valid_xml).unwrap_err().category(),
        ErrorCategory::ResourceLimit
    );
    let stream_err = run_stream(&tight_stream, &valid_xml).unwrap_err();
    assert!(
        matches!(
            stream_err,
            AssessmentError::Processing(ref errs)
                if errs.iter().any(|e| e.category() == ValidationErrorCategory::ResourceLimit)
        ),
        "expected ResourceLimit in streaming, got {stream_err:?}"
    );
}

#[test]
fn schema_location_resolves_xml_base_and_deduplicates_normalized_uri_aliases() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{Schema, SchemaOptions};

    // 1. Relative `../` under xml:base must resolve before reaching DocumentRequest::location().
    let escaping = Document::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xml:base="https://attacker.example/dir/">
          <xs:include schemaLocation="../secret.xsd"/>
        </xs:schema>"#,
    ))
    .unwrap();
    let pending = request(Schema::compile(escaping).unwrap());
    assert_eq!(pending.location(), "https://attacker.example/secret.xsd");
    assert!(!pending.location().contains(".."));

    // 2. Case, dot-segment, and unreserved percent-encoding aliases must deduplicate to 1 request.
    let aliases = Document::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:include schemaLocation="HTTPS://EXAMPLE.ORG/dir/a.xsd"/>
          <xs:include schemaLocation="https://example.org/dir/sub/../a.xsd"/>
          <xs:include schemaLocation="https://example.org/dir/%61.xsd"/>
        </xs:schema>"#,
    ))
    .unwrap();
    let step = Schema::compile_with_options(
        aliases,
        SchemaOptions::default().with_max_schema_requests(1),
    )
    .unwrap();
    let pending = request(step);
    assert_eq!(pending.location(), "https://example.org/dir/a.xsd");
    let schema = pending
        .provide(
            Document::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="a" type="xs:string"/>
                </xs:schema>"#,
            ))
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
    let doc = Document::parse(StringEventReader::from_str("<a>ok</a>")).unwrap();
    assert!(schema.validate(&doc).unwrap().is_valid());

    // 3. Same relative schemaLocation under two different bases must NOT collide.
    let split = Document::parse(
        StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:include schemaLocation="a/sub.xsd"/>
              <xs:include schemaLocation="b/sub.xsd"/>
            </xs:schema>"#,
        )
        .with_base_uri("https://trusted.test/main.xsd"),
    )
    .unwrap();
    let mut step = Schema::compile(split).unwrap();
    let mut seen = Vec::new();
    while let CompilationStep::Document(pending) = step {
        let loc = pending.location().to_owned();
        seen.push(loc.clone());
        let xml = match loc.as_str() {
            "https://trusted.test/a/sub.xsd" | "https://trusted.test/b/sub.xsd" => {
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:include schemaLocation="common.xsd"/>
                </xs:schema>"#
                    .to_owned()
            }
            "https://trusted.test/a/common.xsd" => {
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="fromA" type="xs:string"/>
                </xs:schema>"#
                    .to_owned()
            }
            "https://trusted.test/b/common.xsd" => {
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="fromB" type="xs:string"/>
                </xs:schema>"#
                    .to_owned()
            }
            other => panic!("unexpected schema request: {other}"),
        };
        step = pending
            .provide(Document::parse(StringEventReader::from_str(&xml)).unwrap())
            .unwrap();
    }
    assert_eq!(
        seen,
        [
            "https://trusted.test/a/sub.xsd",
            "https://trusted.test/b/sub.xsd",
            "https://trusted.test/a/common.xsd",
            "https://trusted.test/b/common.xsd",
        ]
    );
    let schema = step.into_result().unwrap();
    for xml in ["<fromA>ok</fromA>", "<fromB>ok</fromB>"] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        assert!(schema.validate(&doc).unwrap().is_valid());
    }
}

#[test]
fn xsi_type_is_rejected_on_inline_simple_and_complex_types() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Wide">
        <xs:sequence><xs:any minOccurs="0" maxOccurs="unbounded" processContents="lax"/></xs:sequence>
      </xs:complexType>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="inlineSimple" minOccurs="0">
              <xs:simpleType>
                <xs:restriction base="xs:string">
                  <xs:enumeration value="allowed"/>
                </xs:restriction>
              </xs:simpleType>
            </xs:element>
            <xs:element name="inlineComplex" minOccurs="0">
              <xs:complexType>
                <xs:sequence><xs:element name="only" type="xs:integer"/></xs:sequence>
              </xs:complexType>
            </xs:element>
            <xs:element name="untyped" minOccurs="0"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;

    let bad_simple = crate::support::compile_and_validate(
        xsd,
        format!(
            r#"<root {xsi}><inlineSimple xsi:type="xs:string">forbidden</inlineSimple></root>"#
        ),
        |_| None,
    );
    assert!(
        bad_simple.is_err(),
        "inline simpleType must reject xsi:type"
    );

    let bad_complex = crate::support::compile_and_validate(
        xsd,
        format!(r#"<root {xsi}><inlineComplex xsi:type="Wide"><anything/></inlineComplex></root>"#),
        |_| None,
    );
    assert!(
        bad_complex.is_err(),
        "inline complexType must reject xsi:type"
    );

    let ok_untyped = crate::support::compile_and_validate(
        xsd,
        format!(r#"<root {xsi}><untyped xsi:type="xs:string">ok</untyped></root>"#),
        |_| None,
    );
    assert!(
        ok_untyped.is_ok(),
        "implicit anyType must still accept xsi:type: {ok_untyped:?}"
    );
}

#[test]
fn cta_runs_before_xsi_type_and_rejects_bypass() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Strict">
        <xs:simpleContent>
          <xs:extension base="xs:integer">
            <xs:attribute name="role" type="xs:string"/>
          </xs:extension>
        </xs:simpleContent>
      </xs:complexType>
      <xs:element name="item" type="xs:anyType">
        <xs:alternative test="@role = 'guest'" type="xs:error"/>
        <xs:alternative test="@role = 'num'" type="Strict"/>
        <xs:alternative type="xs:anyType"/>
      </xs:element>
    </xs:schema>"#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;

    let guest_bypass = crate::support::compile_and_validate(
        xsd,
        format!(r#"<item {xsi} role="guest" xsi:type="xs:string">smuggled</item>"#),
        |_| None,
    );
    assert!(
        guest_bypass.is_err(),
        "xsi:type must not bypass CTA xs:error"
    );

    let unrelated_override = crate::support::compile_and_validate(
        xsd,
        format!(r#"<item {xsi} role="num" xsi:type="xs:string">not-a-number</item>"#),
        |_| None,
    );
    assert!(
        unrelated_override.is_err(),
        "xsi:type must derive from the CTA-selected type"
    );

    let derived_override = crate::support::compile_and_validate(
        xsd,
        format!(r#"<item {xsi} role="num" xsi:type="Strict">42</item>"#),
        |_| None,
    );
    assert!(
        derived_override.is_ok(),
        "matching CTA-selected type should validate: {derived_override:?}"
    );
}

#[test]
fn nilled_element_enforces_cta_asserts_and_identity_constraints() {
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;

    let cta_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="item" nillable="true" type="xs:anyType">
        <xs:alternative test="@deny = '1'" type="xs:error"/>
        <xs:alternative type="xs:anyType"/>
      </xs:element>
    </xs:schema>"#;
    assert!(
        crate::support::compile_and_validate(
            cta_xsd,
            format!(r#"<item {xsi} deny="1" xsi:nil="true"/>"#),
            |_| None,
        )
        .is_err(),
        "xsi:nil=true must still evaluate CTA xs:error"
    );

    let assert_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="item" nillable="true">
        <xs:complexType>
          <xs:sequence/>
          <xs:attribute name="token" type="xs:string"/>
          <xs:assert test="@token = 'ok'"/>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    assert!(
        crate::support::compile_and_validate(
            assert_xsd,
            format!(r#"<item {xsi} token="bad" xsi:nil="true"/>"#),
            |_| None,
        )
        .is_err(),
        "xsi:nil=true must enforce complexType xs:assert"
    );
    assert!(
        crate::support::compile_and_validate(
            assert_xsd,
            format!(r#"<item {xsi} token="ok" xsi:nil="true"/>"#),
            |_| None,
        )
        .is_ok(),
        "valid nilled element meeting xs:assert must pass"
    );

    let idc_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="item" nillable="true">
        <xs:complexType>
          <xs:sequence/>
          <xs:attribute name="id" type="xs:string"/>
        </xs:complexType>
        <xs:key name="MustHaveId">
          <xs:selector xpath="."/>
          <xs:field xpath="@id"/>
        </xs:key>
      </xs:element>
    </xs:schema>"#;
    assert!(
        crate::support::compile_and_validate(
            idc_xsd,
            format!(r#"<item {xsi} xsi:nil="true"/>"#),
            |_| None,
        )
        .is_err(),
        "xsi:nil=true must still enforce xs:key identity constraints"
    );
    assert!(
        crate::support::compile_and_validate(
            idc_xsd,
            format!(r#"<item {xsi} id="k1" xsi:nil="true"/>"#),
            |_| None,
        )
        .is_ok(),
        "nilled element satisfying xs:key must pass"
    );
}

#[test]
fn assertion_restricted_union_blocks_member_xsi_type_bypass() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="RawUnion">
        <xs:union memberTypes="xs:integer xs:boolean"/>
      </xs:simpleType>
      <xs:simpleType name="PositiveOnly">
        <xs:restriction base="RawUnion">
          <xs:assertion test="($value castable as xs:integer and xs:integer($value) gt 0) or $value = 'true'"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="v" type="PositiveOnly"/>
    </xs:schema>"#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;

    assert!(
        crate::support::compile_and_validate(xsd, "<v>5</v>", |_| None).is_ok(),
        "valid assertion-restricted union value must pass"
    );
    assert!(
        crate::support::compile_and_validate(xsd, "<v>-5</v>", |_| None).is_err(),
        "value failing union xs:assertion must fail"
    );
    assert!(
        crate::support::compile_and_validate(
            xsd,
            format!(r#"<v {xsi} xsi:type="xs:integer">-5</v>"#),
            |_| None,
        )
        .is_err(),
        "xsi:type naming union member must not bypass union xs:assertion"
    );
}

#[test]
fn union_dag_xsi_type_is_memoized_and_work_budgeted() {
    use exemel::stream::adapters::StringEventReader;

    let levels = 28usize;
    let mut xsd = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="a0"><xs:restriction base="xs:integer"/></xs:simpleType>
          <xs:simpleType name="b0"><xs:restriction base="xs:boolean"/></xs:simpleType>"#,
    );
    for i in 1..=levels {
        let prev = i - 1;
        xsd.push_str(&format!(
            r#"<xs:simpleType name="a{i}"><xs:union memberTypes="a{prev} b{prev}"/></xs:simpleType>
               <xs:simpleType name="b{i}"><xs:union memberTypes="a{prev} b{prev}"/></xs:simpleType>"#
        ));
    }
    xsd.push_str(&format!(
        r#"<xs:element name="v" type="a{levels}"/></xs:schema>"#
    ));
    let schema = crate::support::compile_str(&xsd, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<v xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:type="xs:string">hello</v>"#,
    ))
    .unwrap();
    // Memoization keeps traversal linear (56 nodes instead of 2^28 paths).
    let report = schema.validate(&doc).unwrap();
    assert!(
        !report.is_valid(),
        "xs:string is not a member of the union DAG"
    );

    // Exhausting validation_work during union-DAG traversal fails closed with ResourceLimit.
    let tight = schema.with_max_validation_work(10);
    let err = tight.validate(&doc).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn attribute_index_handles_many_same_local_name_distinct_namespace_attributes() {
    use exemel::stream::adapters::StringEventReader;

    let count = 64usize;
    let mut main = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           targetNamespace="urn:main" xmlns:m="urn:main""#,
    );
    for i in 0..count {
        main.push_str(&format!(r#" xmlns:p{i}="urn:ns{i}""#));
    }
    main.push('>');
    for i in 0..count {
        main.push_str(&format!(
            r#"<xs:import namespace="urn:ns{i}" schemaLocation="ns{i}.xsd"/>"#
        ));
    }
    main.push_str(r#"<xs:element name="root"><xs:complexType><xs:sequence/>"#);
    for i in 0..count {
        main.push_str(&format!(r#"<xs:attribute ref="p{i}:a" use="optional"/>"#));
    }
    main.push_str("</xs:complexType></xs:element></xs:schema>");

    let schema = crate::support::compile_str(&main, |loc| {
        let idx = loc.strip_prefix("ns")?.strip_suffix(".xsd")?;
        Some(format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:ns{idx}">
              <xs:attribute name="a" type="xs:integer"/>
            </xs:schema>"#
        ))
    })
    .unwrap();

    let mut xml = String::from(r#"<m:root xmlns:m="urn:main""#);
    for i in 0..count {
        xml.push_str(&format!(r#" xmlns:p{i}="urn:ns{i}" p{i}:a="{i}""#));
    }
    xml.push_str("/>");
    let valid_doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    assert!(schema.validate(&valid_doc).unwrap().is_valid());

    let bad_xml = xml.replace(r#"p63:a="63""#, r#"p63:a="not-an-int""#);
    let bad_doc = ReadOnlyDocument::parse(StringEventReader::from_str(&bad_xml)).unwrap();
    assert!(!schema.validate(&bad_doc).unwrap().is_valid());
}

#[test]
fn dom_diagnostics_are_capped_and_idref_walks_charge_work() {
    use exemel::stream::adapters::StringEventReader;

    // 1. Diagnostic count is capped without flipping an invalid document to valid.
    let list_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="n" type="xs:integer" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = crate::support::compile_str(list_xsd, |_| None).unwrap();
    let mut xml = String::from("<root>");
    for _ in 0..2_500 {
        xml.push_str("<n>bad</n>");
    }
    xml.push_str("</root>");
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    let report = schema.validate(&doc).unwrap();
    assert!(!report.is_valid(), "capped diagnostics must remain invalid");
    assert!(
        report.findings().len() <= 1_025,
        "expected capped findings, got {}",
        report.findings().len()
    );

    // 2. check_id_references charges validation_work across deep ancestor walks.
    let idref_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="node">
        <xs:complexType>
          <xs:sequence>
            <xs:element ref="node" minOccurs="0" maxOccurs="unbounded"/>
          </xs:sequence>
          <xs:attribute name="refs" type="xs:IDREFS"/>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    let idref_schema = crate::support::compile_str(idref_xsd, |_| None)
        .unwrap()
        .with_max_validation_work(80);
    let mut deep = String::new();
    for _ in 0..40 {
        deep.push_str("<node>");
    }
    for i in 0..5 {
        deep.push_str(&format!(r#"<node refs="m{i}"/>"#));
    }
    for _ in 0..40 {
        deep.push_str("</node>");
    }
    let deep_doc = ReadOnlyDocument::parse(StringEventReader::from_str(&deep)).unwrap();
    let err = idref_schema.validate(&deep_doc).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn content_model_particle_scans_charge_validation_work_in_dom_and_streaming() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{AssessmentError, ValidationErrorCategory};

    let particles = 300usize;
    let mut xsd = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="item" minOccurs="0" maxOccurs="unbounded"><xs:complexType><xs:sequence>"#,
    );
    for i in 0..particles {
        xsd.push_str(&format!(
            r#"<xs:element name="p{i}" type="xs:string" minOccurs="0"/>"#
        ));
    }
    xsd.push_str(
        "</xs:sequence></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>",
    );

    let dom_schema = crate::support::compile_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(150);
    let stream_schema = crate::support::compile_streaming_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(150);

    // DOM: scanning 300 optional particles on an empty <item/> exceeds a 150-unit work budget.
    let empty_item =
        ReadOnlyDocument::parse(StringEventReader::from_str("<root><item/></root>")).unwrap();
    let dom_err = dom_schema.validate(&empty_item).unwrap_err();
    assert_eq!(dom_err.category(), ErrorCategory::ResourceLimit);

    // Streaming: empty <item/> finishes in O(1) via GroupPlan, while <p299/> skipping 299
    // optional particles exceeds the 150-unit work budget.
    let run_stream = |xml: &str| {
        let mut validator = stream_schema.validate_events();
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            validator.push(&event.unwrap())?;
        }
        validator.finish()
    };
    assert!(run_stream("<root><item/></root>").unwrap().is_valid());
    let stream_err = run_stream("<root><item><p299/></item></root>").unwrap_err();
    assert!(
        matches!(
            stream_err,
            AssessmentError::Processing(ref errs)
                if errs.iter().any(|e| e.category() == ValidationErrorCategory::ResourceLimit)
        ),
        "expected ResourceLimit in streaming particle scan, got {stream_err:?}"
    );
}

#[test]
fn chameleon_copy_charges_schema_bytes_and_choice_keyref_checks_remain_exact() {
    use exemel::xsd::{CompilationError, CompilationResource, SchemaOptions};

    // A chameleon schema included into 5 namespaces via supply_copy() must charge each copy
    // against max_schema_bytes rather than adding 0 bytes per copy.
    let padding = "x".repeat(400);
    let chameleon = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="item" type="xs:string" fixed="{padding}"/>
        </xs:schema>"#
    );
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:main">
      <xs:import namespace="urn:a" schemaLocation="a.xsd"/>
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:import namespace="urn:c" schemaLocation="c.xsd"/>
      <xs:import namespace="urn:d" schemaLocation="d.xsd"/>
    </xs:schema>"#;
    let wrapper = |ns: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{ns}">
              <xs:include schemaLocation="shared.xsd"/>
            </xs:schema>"#
        )
    };
    let resolve = |loc: &str| match loc {
        "a.xsd" => Some(wrapper("urn:a")),
        "b.xsd" => Some(wrapper("urn:b")),
        "c.xsd" => Some(wrapper("urn:c")),
        "d.xsd" => Some(wrapper("urn:d")),
        "shared.xsd" => Some(chameleon.clone()),
        _ => None,
    };
    // Without copy charging, 6 unique docs (~1700 bytes total) would pass a 2400-byte limit;
    // with 3 chameleon copies (~1500 extra bytes), 2400 bytes must fail with SchemaSerializedBytes.
    let err = crate::support::compile_str_with_options(
        main,
        resolve,
        &SchemaOptions::new().with_max_schema_serialized_bytes(2_400),
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            CompilationError::ResourceLimit {
                resource: CompilationResource::SchemaSerializedBytes,
                ..
            }
        ),
        "expected SchemaSerializedBytes on chameleon copies, got {err:?}"
    );
    // Larger limit still compiles cleanly.
    assert!(
        crate::support::compile_str_with_options(
            main,
            resolve,
            &SchemaOptions::new().with_max_schema_serialized_bytes(16_384),
        )
        .is_ok()
    );

    // Wide choice wildcard UPA check detects overlap in linear time and rejects it.
    let mut choice_xsd = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:t">
          <xs:element name="r"><xs:complexType><xs:choice>"#,
    );
    for i in 0..80 {
        choice_xsd.push_str(&format!(r#"<xs:any namespace="urn:u{i}"/>"#));
    }
    choice_xsd.push_str(r#"<xs:any namespace="urn:u0"/>"#);
    choice_xsd.push_str("</xs:choice></xs:complexType></xs:element></xs:schema>");
    assert!(
        crate::support::compile_str(&choice_xsd, |_| None).is_err(),
        "overlapping wildcard branch in wide xs:choice must be rejected"
    );
}

#[test]
fn duration_and_xsi_type_reject_non_xml_unicode_whitespace() {
    let dur_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="d">
        <xs:simpleType>
          <xs:restriction base="xs:duration">
            <xs:minInclusive value="P1D"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;

    assert!(
        crate::support::compile_and_validate(dur_xsd, "<d> \tP2D\n </d>", |_| None).is_ok(),
        "XML 1.0 whitespace around xs:duration must remain valid"
    );
    assert!(
        crate::support::compile_and_validate(dur_xsd, "<d>\u{00A0}P2D</d>", |_| None).is_err(),
        "NBSP around xs:duration must be rejected"
    );
    assert!(
        crate::support::compile_and_validate(dur_xsd, "<d>\u{2003}P2D\u{2003}</d>", |_| None)
            .is_err(),
        "Unicode EM SPACE around xs:duration must be rejected"
    );

    let xsi_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v"/>
    </xs:schema>"#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    assert!(
        crate::support::compile_and_validate(
            xsi_xsd,
            format!(r#"<v {xsi} xsi:type=" &#x9;xs:string&#xA; ">ok</v>"#),
            |_| None,
        )
        .is_ok(),
        "XML 1.0 whitespace around xsi:type must remain valid"
    );
    assert!(
        crate::support::compile_and_validate(
            xsi_xsd,
            format!(r#"<v {xsi} xsi:type="&#x2003;xs:string&#x2003;">ok</v>"#),
            |_| None,
        )
        .is_err(),
        "Unicode EM SPACE around xsi:type must be rejected"
    );
}
