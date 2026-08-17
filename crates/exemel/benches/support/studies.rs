//! Matched compiler, validation, sorting, and derive-expansion studies.

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::hint::black_box;

use bytesbuf::mem::GlobalPool;
use exemel::compile::CompilationStep;
use exemel::dom::Document;
use exemel::schematron::{Schematron, ValidationItem};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Context, Value, XPath};
use exemel::xsd::Schema;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use proc_macro2::TokenStream;
use serde_json::json;

use super::alloc;

#[path = "../xsd/support/pattern_inputs.rs"]
mod pattern_inputs;

#[path = "../xsd/support/simple_content_inputs.rs"]
mod simple_content_inputs;

#[path = "../reader/support/byte_inputs.rs"]
mod byte_inputs;

#[path = "../reader/support/io_inputs.rs"]
mod io_inputs;

#[path = "../reader/support/chunked_bytes.rs"]
mod chunked_bytes;

#[path = "../xslt/support/entry_inputs.rs"]
mod entry_inputs;

#[path = "../xslt/support/text_inputs.rs"]
mod text_inputs;

#[path = "../xslt/support/body_inputs.rs"]
mod body_inputs;

#[path = "../xslt/support/record_inputs.rs"]
mod record_inputs;

#[path = "../xslt/support/interpreter_inputs.rs"]
mod interpreter_inputs;

#[path = "../xslt/support/namespace_inputs.rs"]
mod namespace_inputs;

#[path = "../xslt/support/load_inputs.rs"]
mod load_inputs;

#[path = "../xslt/support/representative_inputs.rs"]
mod representative_inputs;

#[path = "../xslt/support/document_inputs.rs"]
mod document_inputs;

#[path = "../xslt/support/dispatch_inputs.rs"]
mod dispatch_inputs;

#[path = "../xslt/support/shared_style_inputs.rs"]
mod shared_style_inputs;

#[path = "byte_text_inputs.rs"]
mod byte_text_inputs;

#[path = "dom_index_inputs.rs"]
mod dom_index_inputs;

#[path = "../dom/support/copy_inputs.rs"]
mod copy_inputs;

#[path = "key_inputs.rs"]
mod key_inputs;

#[path = "global_inputs.rs"]
mod global_inputs;

#[path = "xsd_generic_inputs.rs"]
mod xsd_generic_inputs;

#[path = "../xsd/support/fallback_inputs.rs"]
mod fallback_inputs;

#[path = "schematron_stream_inputs.rs"]
mod schematron_stream_inputs;

#[path = "../schematron/support/rule_inputs.rs"]
mod rule_inputs;

#[path = "../dsig/support/stream_inputs.rs"]
mod stream_inputs;

#[path = "../dsig/support/stream_caller.rs"]
mod stream_caller;

#[path = "../dsig/support/saml_inputs.rs"]
mod saml_inputs;

#[path = "../serialization/support/dispatch_inputs.rs"]
mod derive_dispatch_inputs;

#[path = "canon_walk_inputs.rs"]
mod canon_walk_inputs;

#[path = "canon_event_inputs.rs"]
mod canon_event_inputs;

#[path = "inference_inputs.rs"]
mod inference_inputs;

#[path = "xsd_parity_inputs.rs"]
mod xsd_parity_inputs;

#[path = "resumable_inputs.rs"]
mod resumable_inputs;

#[path = "svrl_inputs.rs"]
mod svrl_inputs;

#[path = "../xpath/support/predicated_inputs.rs"]
mod predicated_inputs;

#[path = "../schematron/support/representative_inputs.rs"]
mod schematron_representative_inputs;

use byte_inputs::corpus;
use exemel::dom::NamespaceAxisView;
use exemel::xsd;
use std::cmp::Ordering;

#[path = "../dom/support/shape_inputs.rs"]
#[expect(
    dead_code,
    reason = "native DOM benchmarks also use default-size constructors"
)]
mod shape_inputs;

struct Study {
    case: String,
    size: usize,
    detail: String,
    calls: usize,
    allocations: bool,
    phase: Option<String>,
}

// Callgrind collects only this boundary, not fixture construction or result checks.
#[inline(never)]
fn runtime_evaluation<T>(operation: impl FnOnce() -> T) -> T {
    black_box(operation())
}

impl Study {
    fn derive_dispatch(&self) {
        let fixture = derive_dispatch_inputs::DispatchInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn signature_saml(&self) {
        let fixture = saml_inputs::SamlInputs::new(self.size, &self.detail);
        fixture.preflight();
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.check(result);
        }
    }

    fn canon_drain(&self) {
        let fixture = if self.case == "canon-siblings" {
            canon_event_inputs::CanonEventInputs::new(self.size, &self.detail)
        } else {
            canon_event_inputs::CanonEventInputs::scaled(self.size, &self.detail)
        };
        fixture.verify(&fixture.output());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(fixture.drain());
            }
        });
        for result in results {
            fixture.verify_drain(&result);
            println!(
                "{}",
                json!({
                    "kind": "canonical-delivery", "case": self.case, "size": self.size,
                    "detail": self.detail, "input_bytes": fixture.input_bytes(),
                    "events": fixture.events(), "output_bytes": result.bytes,
                    "views": result.views, "max_view_bytes": result.max_view,
                    "pushes": result.pushes,
                })
            );
        }
    }

    fn signature_stream(&self) {
        let fixture = stream_inputs::StreamInputs::new(self.size, &self.detail);
        fixture.preflight();
        let mut results = Vec::with_capacity(self.calls);
        if self.detail.split('-').nth(1) == Some("sign") {
            let mut options = (0..self.calls)
                .map(|_| fixture.signing_options())
                .collect::<Vec<_>>()
                .into_iter();
            self.record("warm", self.calls, || {
                for options in options.by_ref() {
                    results.push(black_box(
                        black_box(&fixture).run_with_options(black_box(options)),
                    ));
                }
            });
        } else {
            self.record("warm", self.calls, || {
                for _ in 0..self.calls {
                    results.push(black_box(black_box(&fixture).run()));
                }
            });
        }
        for result in results {
            fixture.check(result);
        }
    }

    fn inference(&self) {
        let fixture = inference_inputs::InferenceInputs::new(self.size);
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(xsd::infer(black_box(&fixture.document)).unwrap()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xsd_parity(&self) {
        let (shape, route) = self.detail.rsplit_once('-').unwrap();
        let fixture = xsd_parity_inputs::XsdParityInputs::new(shape, self.size);
        let run = match route {
            "dom" => xsd_parity_inputs::XsdParityInputs::dom,
            "events" => xsd_parity_inputs::XsdParityInputs::events,
            "bytes" => xsd_parity_inputs::XsdParityInputs::bytes,
            _ => panic!("unknown XSD parity route"),
        };
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(run(black_box(&fixture))));
            }
        });
        assert!(results.into_iter().all(|valid| valid));
    }

    fn xpath_calls(&self) {
        match self.detail.as_str() {
            "host" => {
                let fixture = resumable_inputs::CallInputs::new(self.size);
                let mut results = Vec::with_capacity(self.calls);
                self.record("warm", self.calls, || {
                    for _ in 0..self.calls {
                        results.push(black_box(black_box(&fixture).run()));
                    }
                });
                for result in results {
                    fixture.verify(&result);
                }
            }
            "documents" => {
                let mut fixtures: Vec<_> = (0..self.calls)
                    .map(|_| resumable_inputs::DocumentCallInputs::new(self.size))
                    .collect();
                let mut results = Vec::with_capacity(self.calls);
                self.record("warm", self.calls, || {
                    for fixture in &mut fixtures {
                        results.push(black_box(black_box(fixture).run()));
                    }
                });
                for (fixture, result) in fixtures.iter().zip(results) {
                    fixture.verify(&result);
                }
            }
            _ => panic!("unknown call-bearing XPath fixture"),
        }
    }

    fn predicated_xpath(&self) {
        use predicated_inputs::PredicatedInputs;

        let fixture = predicated_inputs::PredicatedInputs::new(self.size);
        let readonly = match self.detail.as_str() {
            "mutable" => false,
            "readonly" => true,
            _ => panic!("unknown predicated XPath store"),
        };
        let run: fn(&PredicatedInputs) -> Value = if readonly {
            PredicatedInputs::readonly
        } else {
            PredicatedInputs::mutable
        };
        let verify: fn(&PredicatedInputs, &Value) = if readonly {
            PredicatedInputs::verify_readonly
        } else {
            PredicatedInputs::verify_mutable
        };
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(run(black_box(&fixture))));
            }
        });
        for result in results {
            verify(&fixture, &result);
        }
    }

    fn svrl(&self) {
        let fixture = svrl_inputs::SvrlInputs::new(self.size);
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn schematron_representative(&self) {
        let fixture = schematron_representative_inputs::RepresentativeInputs::new(self.size);
        let run = match self.detail.as_str() {
            "mutable" => schematron_representative_inputs::RepresentativeInputs::mutable,
            "readonly" => schematron_representative_inputs::RepresentativeInputs::readonly,
            _ => panic!("unknown representative Schematron store"),
        };
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(run(black_box(&fixture))));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn dom_shapes(&self) {
        let (shape, operation) = self.detail.split_once('-').unwrap();
        let shape = corpus::Shape::ALL
            .into_iter()
            .find(|candidate| candidate.name() == shape)
            .unwrap();
        let fixture =
            shape_inputs::ShapeInputs::scaled(shape, operation.starts_with("pretty-"), self.size);
        match operation {
            "bytes" | "pretty-bytes" => {
                let expected = fixture.readonly_bytes();
                let mut results = Vec::with_capacity(self.calls);
                self.record("warm", self.calls, || {
                    for _ in 0..self.calls {
                        results.push(black_box(black_box(&fixture).readonly_bytes()));
                    }
                });
                assert!(results.into_iter().all(|result| result == expected));
            }
            "string" | "pretty-string" => {
                let expected = fixture.readonly_string();
                let mut results = Vec::with_capacity(self.calls);
                self.record("warm", self.calls, || {
                    for _ in 0..self.calls {
                        results.push(black_box(black_box(&fixture).readonly_string()));
                    }
                });
                assert!(results.into_iter().all(|result| result == expected));
            }
            "mutable" | "readonly" => {
                let run = if operation == "mutable" {
                    shape_inputs::ShapeInputs::mutable_walk
                } else {
                    shape_inputs::ShapeInputs::readonly_walk
                };
                let expected = fixture.mutable_walk();
                let mut results = Vec::with_capacity(self.calls);
                self.record("warm", self.calls, || {
                    for _ in 0..self.calls {
                        results.push(black_box(run(black_box(&fixture))));
                    }
                });
                assert!(results.into_iter().all(|result| result == expected));
            }
            _ => panic!("unknown DOM shape operation"),
        }
    }

    fn dom_axes(&self) {
        let mut parts = self.detail.split('-');
        let shape_name = parts.next().unwrap();
        let shape = corpus::Shape::ALL
            .into_iter()
            .find(|candidate| candidate.name() == shape_name)
            .unwrap();
        let operation = parts.next().unwrap();
        let position = parts.next().unwrap().parse().unwrap();
        assert!(parts.next().is_none());
        let fixture = shape_inputs::AxisInputs::scaled(shape, position, self.size);
        if operation == "first" {
            let expected = fixture.following_first();
            let mut results = Vec::with_capacity(self.calls);
            self.record("warm", self.calls, || {
                for _ in 0..self.calls {
                    results.push(black_box(black_box(&fixture).following_first()));
                }
            });
            assert!(results.into_iter().all(|result| result == expected));
        } else {
            let run = match operation {
                "following" => shape_inputs::AxisInputs::following_count,
                "preceding" => shape_inputs::AxisInputs::preceding_count,
                _ => panic!("unknown DOM axis"),
            };
            let expected = run(&fixture);
            let mut results = Vec::with_capacity(self.calls);
            self.record("warm", self.calls, || {
                for _ in 0..self.calls {
                    results.push(black_box(run(black_box(&fixture))));
                }
            });
            assert!(results.into_iter().all(|result| result == expected));
        }
    }

    fn canon_scale(&self) {
        let fixture = canon_event_inputs::CanonEventInputs::scaled(self.size, &self.detail);
        fixture.verify(&fixture.output());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).output()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn schematron_rules(&self) {
        let fixture = rule_inputs::RuleInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xsd_forward(&self) {
        let fixture = fallback_inputs::FallbackInputs::new(self.size, &self.detail);
        assert!(fixture.children > 0);
        fixture.verify(fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(result);
        }
    }

    fn xslt_load(&self) {
        let fixture = load_inputs::LoadInputs::new(self.size, &self.detail);
        fixture.verify(&load_inputs::LoadInputs::compile(fixture.document()));
        let prepared: Vec<_> = (0..self.calls).map(|_| fixture.document()).collect();
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for document in prepared {
                results.push(black_box(load_inputs::LoadInputs::compile(black_box(
                    document,
                ))));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xslt_namespaces(&self) {
        let fixture = namespace_inputs::NamespaceInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xslt_interpreter(&self) {
        let fixture = interpreter_inputs::InterpreterInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xslt_records(&self) {
        let fixture = record_inputs::RecordInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xslt_stream(&self) {
        let fixture = record_inputs::RecordInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run());
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                black_box(black_box(&fixture).run_streamed());
            }
        });
    }

    fn ro_copy(&self) {
        let fixture = copy_inputs::CopyInputs::new(self.size, &self.detail);
        assert!(fixture.source_bytes > 0);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xslt_dispatch(&self) {
        let fixture = dispatch_inputs::DispatchInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xslt_documents(&self) {
        let fixture = document_inputs::DocumentInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run(fixture.documents()));
        let prepared: Vec<_> = (0..self.calls).map(|_| fixture.documents()).collect();
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for documents in prepared {
                results.push(black_box(black_box(&fixture).run(black_box(documents))));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xslt_representative(&self) {
        let fixture = match self.detail.as_str() {
            "business" => representative_inputs::RepresentativeInputs::new(self.size),
            "business-readonly" => {
                representative_inputs::RepresentativeInputs::new_readonly(self.size)
            }
            _ => panic!("unknown representative source store"),
        };
        assert!(fixture.source_bytes >= self.size);
        assert!(fixture.stylesheet_lines >= 300);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn xslt_body(&self) {
        let fixture = body_inputs::BodyInputs::new(self.size, &self.detail);
        fixture.verify(&fixture.run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(black_box(&fixture).run()));
            }
        });
        for result in results {
            fixture.verify(&result);
        }
    }

    fn schematron_stream(&self) {
        let (detail, driver) = self
            .detail
            .split_once('-')
            .unwrap_or((&self.detail, "bytes"));
        let fixture = schematron_stream_inputs::SchematronStreamInputs::new(self.size, detail);
        let chunk_size = match driver {
            "events" => None,
            "bytes" => Some(usize::MAX),
            driver => Some(
                driver
                    .strip_prefix("bytes")
                    .expect("streaming driver must be events or bytesSIZE")
                    .parse::<usize>()
                    .expect("byte chunk size"),
            ),
        };
        let run = || match chunk_size {
            Some(size) => black_box(&fixture).run_bytes(black_box(size)),
            None => black_box(&fixture).run_events(),
        };
        fixture.verify(detail, &fixture.run());
        fixture.verify(detail, &run());
        let mut results = Vec::with_capacity(self.calls);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                results.push(black_box(run()));
            }
        });
        for result in results {
            fixture.verify(detail, &result);
        }
    }

    fn xsd_generic(&self) {
        let fixture = xsd_generic_inputs::XsdGenericInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn canon_event(&self) {
        let fixture = canon_event_inputs::CanonEventInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn canon_walk(&self) {
        let fixture = canon_walk_inputs::CanonWalkInputs::new(self.size, &self.detail);
        let source = NamespaceAxisView::new(fixture.source()).unwrap();
        let selected = fixture.selection(&source);
        fixture.run(&source, &selected);
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run(&source, &selected);
            }
        });
    }

    fn globals(&self) {
        let fixture = global_inputs::GlobalInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn key(&self) {
        let fixture = key_inputs::KeyInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn dom_index(&self) {
        let fixture = dom_index_inputs::DomIndexInputs::new(self.size, &self.detail, self.calls);
        self.record("warm", self.calls, || {
            for call in 0..self.calls {
                fixture.run(call);
            }
        });
    }

    fn byte_text(&self) {
        let fixture = byte_text_inputs::ByteTextInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn shared_stylesheet(&self) {
        assert!(
            !self.allocations,
            "shared stylesheet instruction studies require the system allocator"
        );
        let fixture = shared_style_inputs::SharedStyleInputs::new(self.size, &self.detail);
        fixture.run(self.calls);
        println!(
            "{}",
            json!({
                "case": self.case, "size": self.size, "detail": self.detail,
                "phase": "warm", "calls": self.calls,
                "allocator": "system",
                "scope": "sequential_transform_operations",
                "study_protocol": "EXEMEL_INSTRUCTION_ONLY_STUDY_V1",
            })
        );
    }

    fn xslt_text(&self) {
        let fixture = text_inputs::TextInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn xslt_entry(&self) {
        let fixture = entry_inputs::EntryInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn io_inputs(&self) {
        let fixture = io_inputs::IoInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn byte_inputs(&self) {
        let fixture = byte_inputs::ByteInputs::new(self.size, &self.detail);
        fixture.run();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn simple_content(&self) {
        let fixture = simple_content_inputs::SimpleContentInputs::new(self.size, &self.detail);
        self.record("first", 1, || fixture.run());
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                fixture.run();
            }
        });
    }

    fn patterns(&self) {
        let (kind, mode) = self.detail.rsplit_once('-').expect("pattern kind and mode");
        let fixture = pattern_inputs::PatternInputs::new(kind, self.size, mode);
        self.record("first", 1, || fixture.run());
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                black_box(fixture.run());
            }
        });
    }

    fn record<T>(&self, phase: &str, calls: usize, operation: impl FnOnce() -> T) -> T {
        if self
            .phase
            .as_deref()
            .is_some_and(|selected| selected != phase)
        {
            return operation();
        }
        let (output, stats) = if self.allocations {
            let (output, stats) = alloc::measure(|| runtime_evaluation(operation));
            (output, Some(stats))
        } else {
            (runtime_evaluation(operation), None)
        };
        println!(
            "{}",
            json!({
                "case": self.case, "size": self.size, "detail": self.detail,
                "phase": phase, "calls": calls,
                "study_protocol": "EXEMEL_INSTRUCTION_ONLY_STUDY_V1",
                "allocator": if self.allocations { "tracking-system" } else { "system" },
                "allocations": stats.map(|s| s.allocations),
                "allocated_bytes": stats.map(|s| s.total),
                "peak_bytes": stats.map(|s| s.peak),
                "retained_bytes": stats.map(|s| s.live),
            })
        );
        output
    }

    fn xsd(&self) {
        let (source, input, modules) = self.xsd_fixture();
        let source = self.record("xml_parse", 1, || document(&source));
        let modules: BTreeMap<_, _> = modules
            .into_iter()
            .map(|(name, source)| (name, document(&source)))
            .collect();
        let input = document(&input);
        let schema = self.record("compile_owned_clone", 1, || {
            let mut step = Schema::compile(source.clone_deep().unwrap()).unwrap();
            loop {
                step = match step {
                    CompilationStep::Complete(schema) => break schema,
                    CompilationStep::Document(request) => {
                        let source = &modules[request.location()];
                        request.provide(source.clone_deep().unwrap()).unwrap()
                    }
                };
            }
        });
        let valid = self.case != "substitution" || !self.detail.ends_with("miss");
        let first = self.record("first", 1, || schema.validate(&input).unwrap());
        assert_eq!(first.is_valid(), valid, "{first:?}");
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                assert_eq!(
                    black_box(schema.validate(black_box(&input)).unwrap()).is_valid(),
                    valid
                );
            }
        });
        let invalid = document("<root><unexpected/></root>");
        assert!(!schema.validate(&invalid).unwrap().is_valid());
    }

    #[expect(
        clippy::too_many_lines,
        reason = "schema families share source, module, and instance generation"
    )]
    fn xsd_fixture(&self) -> (String, String, Vec<(String, String)>) {
        let mut source = String::from("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>");
        let mut input = String::from("<root>");
        let mut children = String::new();
        let mut modules = Vec::new();
        match self.case.as_str() {
            "named-simple" | "named-complex" | "restriction" => {
                let long = self.detail == "long";
                let value = if long {
                    "v".repeat(128) + "0"
                } else {
                    "value".into()
                };
                if self.case == "restriction" {
                    source.push_str("<xs:complexType name='Base'><xs:attribute name='a' type='xs:int' use='required'/><xs:attribute name='b' type='xs:string'/></xs:complexType>");
                }
                for i in 0..self.size {
                    match self.case.as_str() {
                        "named-simple" => {
                            write!(source, "<xs:simpleType name='T{i}'><xs:restriction base='xs:string'><xs:minLength value='1'/><xs:pattern value='[a-z0-9]+'/>").unwrap();
                            if long {
                                for j in 0..8 {
                                    write!(
                                        source,
                                        "<xs:enumeration value='{}{j}'/>",
                                        "v".repeat(128)
                                    )
                                    .unwrap();
                                }
                            }
                            source.push_str("</xs:restriction></xs:simpleType>");
                            write!(input, "<e{i}>{value}</e{i}>").unwrap();
                        }
                        "named-complex" => {
                            write!(source, "<xs:complexType name='T{i}'><xs:sequence><xs:element name='value' type='xs:int'/></xs:sequence>").unwrap();
                            for j in 0..if long { 16 } else { 1 } {
                                write!(source, "<xs:attribute name='a{j}' type='xs:string'/>")
                                    .unwrap();
                            }
                            source.push_str("</xs:complexType>");
                            write!(input, "<e{i}><value>1</value></e{i}>").unwrap();
                        }
                        "restriction" => {
                            write!(source, "<xs:complexType name='T{i}'><xs:complexContent><xs:restriction base='Base'><xs:attribute name='a' type='xs:int' use='required'/><xs:attribute name='b' use='prohibited'/></xs:restriction></xs:complexContent></xs:complexType>").unwrap();
                            write!(input, "<e{i} a='1'/>").unwrap();
                        }
                        _ => unreachable!(),
                    }
                    write!(children, "<xs:element name='e{i}' type='T{i}'/>").unwrap();
                }
            }
            "collision" => {
                source.push_str("<xs:import namespace='urn:a' schemaLocation='a.xsd'/><xs:import namespace='urn:b' schemaLocation='b.xsd'/>");
                for (prefix, base, value) in [("a", "int", "1"), ("b", "boolean", "true")] {
                    let mut module = format!(
                        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:{prefix}'>"
                    );
                    for i in 0..self.size {
                        write!(module, "<xs:simpleType name='T{i}'><xs:restriction base='xs:{base}'/></xs:simpleType>").unwrap();
                        write!(children, "<xs:element xmlns:{prefix}='urn:{prefix}' name='{prefix}{i}' type='{prefix}:T{i}'/>").unwrap();
                        write!(input, "<{prefix}{i}>{value}</{prefix}{i}>").unwrap();
                    }
                    module.push_str("</xs:schema>");
                    modules.push((format!("{prefix}.xsd"), module));
                }
            }
            "substitution" => {
                let deep = self.detail.starts_with("deep");
                let miss = self.detail.ends_with("miss");
                let direct = self.detail.starts_with("direct") || self.detail.starts_with("none");
                let rows = self
                    .detail
                    .split('-')
                    .find_map(|part| part.parse::<usize>().ok())
                    .unwrap_or(32);
                source.push_str("<xs:element name='head' type='xs:int'/><xs:element name='miss' type='xs:int'/>");
                for i in 0..self.size {
                    let head = if deep && i > 0 {
                        format!("m{:04}", i - 1)
                    } else {
                        "head".into()
                    };
                    if self.detail.starts_with("none") {
                        write!(source, "<xs:element name='m{i:04}' type='xs:int'/>").unwrap();
                    } else {
                        write!(
                            source,
                            "<xs:element name='m{i:04}' type='xs:int' substitutionGroup='{head}'/>"
                        )
                        .unwrap();
                    }
                    if self.detail.starts_with("diamond") && i > 0 {
                        write!(source, "<xs:element name='leaf{i:04}' type='xs:int' substitutionGroup='m0000 m{i:04}'/>").unwrap();
                    }
                }
                children.push_str("<xs:element ref='head' minOccurs='0' maxOccurs='unbounded'/>");
                for _ in 0..rows {
                    let name = if direct {
                        "head".into()
                    } else if miss {
                        "miss".into()
                    } else if self.detail.starts_with("diamond") && self.size > 1 {
                        format!("leaf{:04}", self.size - 1)
                    } else {
                        let first = self.detail.contains("first");
                        let index = if deep == first { 0 } else { self.size - 1 };
                        format!("m{index:04}")
                    };
                    write!(input, "<{name}>1</{name}>").unwrap();
                }
            }
            "fallback" => {
                let stride = self
                    .detail
                    .split('-')
                    .find_map(|part| part.parse::<usize>().ok())
                    .unwrap_or(1);
                assert!((1..=4).contains(&stride));
                fallback_inputs::fixtures::append(
                    &mut children,
                    &mut input,
                    self.size,
                    stride,
                    if self.detail.starts_with("split") {
                        2
                    } else {
                        1
                    },
                    None,
                );
            }
            _ => panic!("unknown XSD study"),
        }
        write!(source, "<xs:element name='root'><xs:complexType><xs:sequence>{children}</xs:sequence></xs:complexType></xs:element></xs:schema>").unwrap();
        input.push_str("</root>");
        (source, input, modules)
    }

    fn schematron(&self) {
        let mut source = String::from(
            "<schema defaultPhase='selected'><ns prefix='p' uri='urn:p'/><let name='top' value='1'/><phase id='selected'><let name='phase' value='1'/>",
        );
        for i in 0..self.size {
            write!(source, "<active pattern='p{i}'/>").unwrap();
        }
        source.push_str("</phase>");
        for i in 0..self.size {
            write!(source, "<pattern id='p{i}'><let name='pattern' value='1'/>").unwrap();
            for j in 0..self.size.min(9) {
                write!(
                    source,
                    "<rule context='item[@k=\"{j}\"]'><let name='rule' value='1'/>"
                )
                .unwrap();
                for _ in 0..self.size.min(9) {
                    source.push_str("<report test='true()' diagnostics='d' properties='p'>item=<value-of select='@k'/></report>");
                }
                source.push_str("</rule>");
            }
            source.push_str("</pattern>");
        }
        source.push_str("<diagnostics><diagnostic id='d'>detail=<value-of select='@k'/></diagnostic></diagnostics><properties><property id='p'>property=<value-of select='@k'/></property></properties></schema>");
        let source = self.record("xml_parse", 1, || document(&source));
        let schema = self.record("compile_owned_clone", 1, || {
            Schematron::compile(source.clone_deep().unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        });
        let input = document("<root><item k='0'/></root>");
        let evaluate = || {
            let mut count = 0;
            for item in schema.validate(&input) {
                let ValidationItem::Message(message) = item.unwrap() else {
                    panic!("unexpected auxiliary document")
                };
                assert_eq!(message.text(), "item=0");
                count += 1;
            }
            count
        };
        let first = self.record("first", 1, evaluate);
        assert_eq!(first, self.size * self.size.min(9));
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                assert_eq!(black_box(evaluate()), first);
            }
        });
    }

    #[expect(
        clippy::too_many_lines,
        reason = "sort distributions and their independent expected-order oracle belong together"
    )]
    fn sort(&self) {
        let keys: usize = self.detail.split('-').next().unwrap().parse().unwrap();
        assert!([1, 2, 4, 8].contains(&keys));
        let text = self.detail.contains("text");
        let descending = self.detail.contains("descending");
        let ties = self.detail.contains("ties");
        let nan = self.detail.contains("nan");
        let case_ties = text && (self.detail.contains("upper") || self.detail.contains("lower"));
        let upper_first = self.detail.contains("upper");
        let mut source = String::from(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'><xsl:output method='text'/><xsl:template match='/'><xsl:for-each select='root/item'>",
        );
        for key in 0..keys {
            write!(
                source,
                "<xsl:sort select='{}' data-type='{}' order='{}' case-order='{}'/>",
                if self.detail.contains("computed") {
                    format!("number(@k{key})")
                } else {
                    format!("@k{key}")
                },
                if text { "text" } else { "number" },
                if descending {
                    "descending"
                } else {
                    "ascending"
                },
                if upper_first {
                    "upper-first"
                } else {
                    "lower-first"
                }
            )
            .unwrap();
        }
        source.push_str("<xsl:value-of select='@id'/><xsl:text>,</xsl:text></xsl:for-each></xsl:template></xsl:stylesheet>");
        let mut input = String::from("<root>");
        let mut expected = Vec::new();
        for i in 0..self.size {
            let rank = if self.detail.contains("permuted") {
                (i * 7 + 3) % self.size
            } else if self.detail.contains("sorted") {
                i
            } else {
                self.size - 1 - i
            };
            let rank = if ties { rank / 4 } else { rank };
            write!(input, "<item id='{i}'").unwrap();
            for key in 0..keys {
                let value = if nan && rank % 5 == 0 {
                    "NaN".into()
                } else if text {
                    let uppercase = case_ties && i % 2 == 0;
                    let prefix = if self.detail.contains("unicode") {
                        if uppercase { "\u{391}" } else { "\u{3b1}" }
                    } else if uppercase {
                        "X"
                    } else {
                        "x"
                    };
                    format!(
                        "{}{rank:08}",
                        prefix.repeat(if self.detail.contains("long") { 128 } else { 1 })
                    )
                } else {
                    rank.to_string()
                };
                write!(input, " k{key}='{value}'").unwrap();
            }
            input.push_str("/>");
            expected.push((i, rank));
        }
        input.push_str("</root>");
        expected.sort_by(|a, b| {
            let mut order = if nan {
                match (a.1 % 5 == 0, b.1 % 5 == 0) {
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (true, true) => Ordering::Equal,
                    (false, false) => a.1.cmp(&b.1),
                }
            } else {
                a.1.cmp(&b.1)
            };
            if order.is_eq() && case_ties {
                order = (a.0 % 2).cmp(&(b.0 % 2));
                if !upper_first {
                    order = order.reverse();
                }
            }
            (if descending { order.reverse() } else { order }).then(a.0.cmp(&b.0))
        });
        let expected = expected.iter().fold(String::new(), |mut output, (i, _)| {
            write!(output, "{i},").unwrap();
            output
        });
        let source = document(&source);
        let sheet = self.record("compile_owned_clone", 1, || {
            Stylesheet::compile(source.clone_deep().unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        });
        let input = document(&input);
        let memory = GlobalPool::new();
        let options = if self.size > 2000 {
            TransformationOptions::new().without_work_limit()
        } else {
            TransformationOptions::new()
        };
        let evaluate = || {
            let mut output = Vec::new();
            for item in sheet.transform_with_options(&input, options.clone(), &memory) {
                let TransformationItem::Output(mut bytes) = item.unwrap() else {
                    panic!("unexpected transformation effect")
                };
                bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            output
        };
        let first = self.record("first", 1, evaluate);
        assert_eq!(first, expected.as_bytes());
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                assert_eq!(black_box(evaluate()), expected.as_bytes());
            }
        });
    }

    fn small_xpath(&self) {
        let (kind, configuration) = self.detail.split_once('-').unwrap();
        assert!(matches!(configuration, "basic" | "rich"));
        let expression = match kind {
            "attribute" => "@id",
            "name" => "name()",
            "child" => "p:child",
            _ => panic!("unknown small XPath study"),
        };
        let mut source = String::from("<root xmlns:p='urn:xpath-study'>");
        for index in 0..self.size {
            write!(source, "<item id='{index}'><p:child/></item>").unwrap();
        }
        source.push_str("</root>");
        let input = document(&source);
        let nodes: Vec<_> = input
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|item| {
                let expected = match kind {
                    "attribute" => Some(
                        item.attributes()
                            .find(|a| a.local_name() == "id")
                            .unwrap()
                            .as_node()
                            .handle(),
                    ),
                    "child" => Some(
                        item.as_node()
                            .child_elements()
                            .next()
                            .unwrap()
                            .as_node()
                            .handle(),
                    ),
                    _ => None,
                };
                (item.as_node(), expected)
            })
            .collect();
        assert_eq!(nodes.len(), self.size);
        let mut context = Context::new();
        if kind == "child" || configuration == "rich" {
            context = context.with_namespace("p", "urn:xpath-study");
        }
        if configuration == "rich" {
            for index in 0_u32..5 {
                context = context.with_variable(format!("v{index}"), Value::Num(f64::from(index)));
            }
        }
        let xpath = XPath::compile(expression).unwrap();
        let evaluate = || {
            for &(node, expected) in &nodes {
                match (kind, xpath.evaluate_with(node, &context).unwrap()) {
                    ("name", Value::Str(value)) => assert_eq!(value, "item"),
                    ("attribute" | "child", Value::Nodes(found)) => {
                        assert_eq!(found.as_slice(), &[expected.unwrap()]);
                    }
                    _ => panic!("unexpected XPath study result"),
                }
            }
        };
        evaluate();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                evaluate();
            }
        });
    }

    fn resumable_xpath(&self) {
        assert_eq!(self.detail, "count");
        let mut source = String::from(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'><xsl:output method='text'/><xsl:template match='/'><xsl:for-each select='r/item'>",
        );
        for index in 0..8 {
            write!(
                source,
                "<xsl:value-of xmlns:p{index}='urn:{index}' select='count(p{index}:child)'/>"
            )
            .unwrap();
        }
        source.push_str("</xsl:for-each></xsl:template></xsl:stylesheet>");
        let sheet = Stylesheet::compile(document(&source))
            .unwrap()
            .into_result()
            .unwrap();
        let input = document(&format!("<r>{}</r>", "<item/>".repeat(self.size)));
        let expected = "0".repeat(self.size.checked_mul(8).unwrap());
        let memory = GlobalPool::new();
        let evaluate = || {
            let mut received = 0;
            for item in sheet.transform(&input, &memory) {
                let TransformationItem::Output(mut bytes) = item.unwrap() else {
                    panic!("unexpected XPath study effect");
                };
                bytes.consume_all_slices(|slice| {
                    let end = received + slice.len();
                    assert_eq!(slice, &expected.as_bytes()[received..end]);
                    received = end;
                });
            }
            assert_eq!(received, expected.len());
        };
        evaluate();
        self.record("warm", self.calls, || {
            for _ in 0..self.calls {
                evaluate();
            }
        });
    }

    fn derives(&self) {
        let flattened = self.detail.contains("flatten");
        let mut source = String::new();
        if self.detail.contains("deny") {
            source.push_str("#[xml(deny_unknown)]");
        }
        source.push_str("struct M<T> where T: Clone {");
        if flattened {
            source.push_str("#[xml(flatten)] extra: Extra,");
        }
        for i in 0..self.size {
            let name = if self.detail.contains("long") {
                format!("field_{}{i}", "long_name_".repeat(8))
            } else {
                format!("field{i}")
            };
            if self.detail.contains("alias") {
                write!(source, "#[xml(alias=\"alias{i}\")]").unwrap();
            }
            write!(source, "#[xml(nested)] {name}: T,").unwrap();
        }
        source.push('}');
        let tokens: TokenStream = self.record("rust_tokens", 1, || source.parse().unwrap());
        let expand = if self.detail.starts_with("element-read") {
            exemel_derive_impl::expand_derive_from_xml_element
        } else if self.detail.starts_with("element-write") {
            exemel_derive_impl::expand_derive_to_xml_element
        } else if self.detail.starts_with("read") {
            exemel_derive_impl::expand_derive_from_xml_events
        } else if self.detail.starts_with("write") {
            exemel_derive_impl::expand_derive_to_xml_events
        } else {
            panic!("unknown derive study")
        };
        let expanded = self.record("expansion", self.calls, || {
            let mut output = expand(tokens.clone());
            for _ in 1..self.calls {
                output = black_box(expand(tokens.clone()));
            }
            output
        });
        let printed = expanded.to_string();
        assert!(!printed.contains("compile_error"), "{printed}");
        let expected = if self.detail.contains("write") {
            "ToXml"
        } else {
            "FromXml"
        };
        assert!(printed.contains(expected));
        println!(
            "{}",
            json!({"phase": "expansion_oracle", "expanded_bytes": printed.len()})
        );
    }
}

fn document(source: &str) -> Document {
    Document::parse(StringEventReader::from_str(source)).unwrap()
}

pub(super) fn run(allocations: bool) {
    let arguments: Vec<_> = env::args().skip(1).collect();
    if arguments == ["--bench"] {
        eprintln!("Matched studies require CASE SIZE DETAIL CALLS.");
        return;
    }
    let args: Vec<_> = arguments
        .into_iter()
        .filter(|arg| arg != "--bench")
        .collect();
    assert_eq!(args.len(), 4, "usage: CASE SIZE DETAIL CALLS");
    let study = Study {
        case: args[0].clone(),
        size: args[1].parse().unwrap(),
        detail: args[2].clone(),
        calls: args[3].parse().unwrap(),
        allocations,
        phase: env::var("EXEMEL_STUDY_PHASE").ok(),
    };
    assert!(
        (study.size > 0 || study.case == "sort" || study.case == "xslt-global") && study.calls > 0
    );
    match study.case.as_str() {
        "named-simple" | "named-complex" | "restriction" | "collision" | "substitution"
        | "fallback" => study.xsd(),
        "xsd-generic" => study.xsd_generic(),
        "xsd-forward" | "xsd-forward-large" => study.xsd_forward(),
        "pattern" => study.patterns(),
        "simple-content" => study.simple_content(),
        "byte-input" => study.byte_inputs(),
        "io-input" => study.io_inputs(),
        "xslt-entry" => study.xslt_entry(),
        "xslt-text" => study.xslt_text(),
        "xslt-body" => study.xslt_body(),
        "xslt-records" => study.xslt_records(),
        "xslt-stream" => study.xslt_stream(),
        "xslt-interpreter" => study.xslt_interpreter(),
        "xslt-namespaces" => study.xslt_namespaces(),
        "xslt-load" => study.xslt_load(),
        "xslt-representative" => study.xslt_representative(),
        "xslt-documents" => study.xslt_documents(),
        "xslt-dispatch" => study.xslt_dispatch(),
        "xslt-shared" => study.shared_stylesheet(),
        "byte-text" => study.byte_text(),
        "dom-index" => study.dom_index(),
        "ro-copy" => study.ro_copy(),
        "schematron" => study.schematron(),
        "schematron-stream" => study.schematron_stream(),
        "schematron-rules" => study.schematron_rules(),
        "sort" => study.sort(),
        "xslt-key" => study.key(),
        "xslt-global" => study.globals(),
        "canon-walk" => study.canon_walk(),
        "canon-event" => study.canon_event(),
        "canon-scale" => study.canon_scale(),
        "canon-drain" | "canon-siblings" => study.canon_drain(),
        "dsig-stream" => study.signature_stream(),
        "xsd-infer" => study.inference(),
        "xsd-parity" => study.xsd_parity(),
        "xpath-calls" => study.xpath_calls(),
        "xpath-predicated" => study.predicated_xpath(),
        "svrl" => study.svrl(),
        "schematron-representative" => study.schematron_representative(),
        "dom-shapes" => study.dom_shapes(),
        "dom-axes" => study.dom_axes(),
        "dsig-saml" => study.signature_saml(),
        "derive-dispatch" => study.derive_dispatch(),
        "xpath-small" => study.small_xpath(),
        "xpath-resumable" => study.resumable_xpath(),
        "derive" => study.derives(),
        _ => panic!("unknown study"),
    }
    println!("{}", json!({"oracle": "pass", "case": study.case}));
}
