use crate::Result;
use crate::xpath::{BoundXPath, FunctionRegistry, PreparedXPath};
#[cfg(feature = "std")]
use crate::xpath::{FunctionDeclaration, PreparedBinding};
#[cfg(feature = "std")]
use crate::{Error, Position};
#[cfg(feature = "std")]
use alloc::format;
use alloc::sync::Arc;
#[cfg(feature = "std")]
use alloc::vec::Vec;
#[cfg(feature = "std")]
use smallvec::SmallVec;
#[cfg(feature = "std")]
use std::sync::{Mutex, OnceLock};

#[cfg(feature = "std")]
type CachedBinding = OnceLock<Result<PreparedBinding>>;
#[cfg(feature = "std")]
type HostLayout = (Arc<[FunctionDeclaration]>, Vec<CachedBinding>);

#[derive(Default)]
pub(super) struct PreparedHostBindings {
    #[cfg(feature = "std")]
    cache: Mutex<SmallVec<[Arc<HostLayout>; 4]>>,
}

impl PreparedHostBindings {
    #[cfg_attr(
        not(feature = "std"),
        expect(
            clippy::unused_self,
            reason = "only std builds keep a host-layout cache"
        )
    )]
    pub(super) fn bind<S: ?Sized>(
        &self,
        slot: usize,
        slots: usize,
        prepared: &PreparedXPath,
        registry: &Arc<FunctionRegistry<S>>,
    ) -> Result<BoundXPath<S>> {
        if prepared.is_bare_call() {
            return prepared.bind(registry);
        }
        #[cfg(feature = "std")]
        {
            let lock_cache = || {
                self.cache.lock().map_err(|poisoned| {
                    Error::invalid_state(Position::START)
                        .with_context(format!("XSLT host-binding cache is poisoned: {poisoned}"))
                })
            };
            let layout = {
                let cache = lock_cache()?;
                if let Some(layout) = cache
                    .iter()
                    .find(|layout| registry.matches_owned_declarations(&layout.0))
                {
                    if let Some(binding) = layout.1[slot].get() {
                        return binding
                            .as_ref()
                            .map(|binding| binding.bind(registry))
                            .map_err(Clone::clone);
                    }
                    Arc::clone(layout)
                } else {
                    drop(cache);
                    let mut bindings = Vec::with_capacity(slots);
                    bindings.resize_with(slots, OnceLock::new);
                    let candidate = Arc::new((registry.shared_declarations(), bindings));
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "self.cache is private to PreparedHostBindings and neither lock critical section can panic, so poisoning cannot occur between the first and second lock; an externally pre-poisoned mutex already returns Err at the first lock before reaching this line.")]
                    let mut cache = lock_cache()?;
                    let (layout, retired) = if let Some(layout) = cache
                        .iter()
                        .find(|layout| registry.matches_owned_declarations(&layout.0))
                    {
                        (Arc::clone(layout), None)
                    } else {
                        let retired = (cache.len() == 4).then(|| cache.remove(0));
                        cache.push(Arc::clone(&candidate));
                        (Arc::clone(&candidate), retired)
                    };
                    drop(cache);
                    drop(retired);
                    layout
                }
            };
            // A retained layout can finish compilation even if another thread evicts it.
            let binding = layout.1[slot].get_or_init(|| prepared.prepare_binding(registry));
            binding
                .as_ref()
                .map(|binding| binding.bind(registry))
                .map_err(Clone::clone)
        }
        #[cfg(not(feature = "std"))]
        {
            let _ = (slot, slots);
            prepared.bind(registry)
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{Arity, Context, Value};
    use alloc::boxed::Box;
    use alloc::format;
    use core::ptr;
    use std::panic;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn concurrent_host_binding_layouts_keep_each_threads_handlers() {
        let cache = PreparedHostBindings::default();
        let prepared = PreparedXPath::compile("f() + g()").expect("expression");
        let source = Document::parse(StringEventReader::from_str("<r/>")).expect("source");
        let start = Barrier::new(8);
        thread::scope(|scope| {
            for worker in 0..8 {
                let cache = &cache;
                let prepared = &prepared;
                let source = &source;
                let start = &start;
                scope.spawn(move || {
                    let names = if worker % 2 == 0 {
                        ["f", "g"]
                    } else {
                        ["g", "f"]
                    };
                    let mut registry = FunctionRegistry::<()>::new();
                    for name in names {
                        registry = registry
                            .register(name, Arity::Exactly(0), move |(), _, _| {
                                Ok(Value::Num(if name == "f" {
                                    f64::from(worker + 1)
                                } else {
                                    f64::from(worker * 10)
                                }))
                            })
                            .expect("handler");
                    }
                    let registry = Arc::new(registry);
                    let invalid = Arc::new(
                        FunctionRegistry::<()>::new()
                            .register("f", Arity::Exactly(1), |(), _, _| Ok(Value::Num(0.0)))
                            .expect("invalid f arity")
                            .register("g", Arity::Exactly(0), |(), _, _| Ok(Value::Num(0.0)))
                            .expect("g"),
                    );
                    start.wait();
                    for iteration in 0..64 {
                        if iteration % 7 == 0 {
                            cache
                                .bind(0, 2, prepared, &invalid)
                                .expect_err("wrong arity must not reuse a cached binding");
                        }
                        assert_eq!(
                            cache
                                .bind(iteration % 2, 2, prepared, &registry)
                                .expect("concurrent binding")
                                .evaluate(source.root().as_node(), &Context::new(), &())
                                .expect("current handler"),
                            Value::Num(f64::from(worker * 11 + 1)),
                        );
                    }
                });
            }
        });
    }

    #[test]
    fn concurrent_bindings_report_a_poisoned_cache_without_panicking() {
        let cache = PreparedHostBindings::default();
        thread::scope(|scope| {
            assert!(
                scope
                    .spawn(|| {
                        let _guard = cache.cache.lock().expect("initial cache lock");
                        panic::resume_unwind(Box::new("poison the cache"));
                    })
                    .join()
                    .is_err()
            );
        });
        let prepared = PreparedXPath::compile("f() + 0").expect("expression");
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("f", Arity::Exactly(0), |(), _, _| Ok(Value::Num(1.0)))
                .expect("handler"),
        );
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let error = cache
                        .bind(0, 1, &prepared, &registry)
                        .expect_err("poisoned shared cache");
                    assert_eq!(error.category(), crate::ErrorCategory::InvalidState);
                    assert!(format!("{error}").contains("host-binding cache is poisoned"));
                });
            }
        });
    }

    #[test]
    fn interrupted_campaign_host_layouts_retain_prior_slots_without_caching_bare_calls() {
        let cache = PreparedHostBindings::default();
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("f", Arity::Exactly(0), |(), _, _| Ok(Value::Num(7.0)))
                .expect("registry"),
        );
        let bare = PreparedXPath::compile("f()").expect("bare call");
        cache.bind(0, 2, &bare, &registry).expect("bare binding");
        assert!(cache.cache.lock().expect("cache lock").is_empty());
        let compound = PreparedXPath::compile("f() + 0").expect("compound call");
        cache
            .bind(0, 2, &compound, &registry)
            .expect("first binding");
        let first = {
            let guard = cache.cache.lock().expect("cache lock");
            let (_, bindings) = &*guard[0];
            assert_eq!(bindings.len(), 2);
            assert_eq!(bindings.capacity(), 2);
            bindings[0]
                .get()
                .expect("first slot")
                .as_ref()
                .expect("prepared binding");
            Arc::clone(&guard[0])
        };
        cache
            .bind(1, 2, &compound, &registry)
            .expect("second binding");
        let guard = cache.cache.lock().expect("cache lock");
        assert!(Arc::ptr_eq(&first, &guard[0]));
        assert!(ptr::eq(
            first.1[0].get().expect("retained first slot"),
            guard[0].1[0].get().expect("reused first slot")
        ));
    }

    #[test]
    fn alternating_layouts_reuse_bindings_and_evict_with_bounded_retention() {
        let cache = PreparedHostBindings::default();
        let prepared = PreparedXPath::compile("f() + 0").expect("expression");
        let source = Document::parse(StringEventReader::from_str("<r/>")).expect("source");
        let registries: Vec<_> = (0..5)
            .map(|extra| {
                let mut registry = FunctionRegistry::<()>::new()
                    .register("f", Arity::Exactly(0), move |(), _, _| {
                        Ok(Value::Num(f64::from(extra)))
                    })
                    .expect("f");
                for index in 0..extra {
                    registry = registry
                        .register(format!("unused{index}"), Arity::Exactly(0), |(), _, _| {
                            Ok(Value::Num(0.0))
                        })
                        .expect("additional declaration");
                }
                Arc::new(registry)
            })
            .collect();
        let mut retained = Vec::new();
        for registry in &registries[..4] {
            cache
                .bind(0, 1, &prepared, registry)
                .expect("first binding");
            retained.push(Arc::clone(
                cache
                    .cache
                    .lock()
                    .expect("cache lock")
                    .last()
                    .expect("layout"),
            ));
        }
        for _ in 0..3 {
            for (index, registry) in registries[..4].iter().enumerate().rev() {
                assert_eq!(
                    cache
                        .bind(0, 1, &prepared, registry)
                        .expect("reused binding")
                        .evaluate(source.root().as_node(), &Context::new(), &())
                        .expect("current handler"),
                    Value::Num(f64::from(
                        u32::try_from(index).expect("small fixture index")
                    ))
                );
                let guard = cache.cache.lock().expect("cache lock");
                assert!(
                    guard
                        .iter()
                        .any(|layout| Arc::ptr_eq(layout, &retained[index]))
                );
            }
        }
        cache
            .bind(0, 1, &prepared, &registries[4])
            .expect("fifth layout");
        let guard = cache.cache.lock().expect("cache lock");
        assert_eq!(guard.len(), retained.len());
        assert!(!guard.iter().any(|layout| Arc::ptr_eq(layout, &retained[0])));
        drop(guard);
        cache
            .bind(0, 1, &prepared, &registries[0])
            .expect("recompile evicted layout");
        assert!(
            !cache
                .cache
                .lock()
                .expect("cache lock")
                .iter()
                .any(|layout| Arc::ptr_eq(layout, &retained[0]))
        );
    }

    #[test]
    fn reuse_keeps_current_handlers_and_invalidates_changed_arities() {
        let cache = PreparedHostBindings::default();
        let prepared = PreparedXPath::compile("f() + 0").expect("expression");
        let source = Document::parse(StringEventReader::from_str("<r/>")).expect("source");
        for value in [7.0, 11.0] {
            let registry = Arc::new(
                FunctionRegistry::<()>::new()
                    .register("f", Arity::Exactly(0), move |(), _, _| {
                        Ok(Value::Num(value))
                    })
                    .expect("registry"),
            );
            let bound = cache.bind(0, 1, &prepared, &registry).expect("binding");
            assert_eq!(
                bound
                    .evaluate(source.root().as_node(), &Context::new(), &())
                    .expect("evaluation"),
                Value::Num(value)
            );
        }
        let wrong = Arc::new(
            FunctionRegistry::<()>::new()
                .register("f", Arity::Exactly(1), |(), _, _| Ok(Value::Num(0.0)))
                .expect("registry"),
        );
        cache
            .bind(0, 1, &prepared, &wrong)
            .expect_err("changed arity must invalidate cached bindings");
        let restored = Arc::new(
            FunctionRegistry::<()>::new()
                .register("f", Arity::Exactly(0), |(), _, _| Ok(Value::Num(13.0)))
                .expect("registry"),
        );
        assert_eq!(
            cache
                .bind(0, 1, &prepared, &restored)
                .expect("restored binding")
                .evaluate(source.root().as_node(), &Context::new(), &())
                .expect("evaluation"),
            Value::Num(13.0),
        );
    }

    #[test]
    fn a_poisoned_cache_reports_an_error_instead_of_binding() {
        let cache = PreparedHostBindings::default();
        let poisoned = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            let _guard = cache.cache.lock();
            panic::resume_unwind(Box::new("poison the cache"));
        }));
        assert!(poisoned.is_err());
        let prepared = PreparedXPath::compile("f() + 0").expect("expression");
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("f", Arity::Exactly(0), |(), _, _| Ok(Value::Num(1.0)))
                .expect("registry"),
        );
        let error = cache
            .bind(0, 1, &prepared, &registry)
            .expect_err("a poisoned cache must not bind");
        assert!(format!("{error}").contains("host-binding cache is poisoned"));
    }

    #[test]
    fn declaration_order_changes_rebind_function_slots() {
        let cache = PreparedHostBindings::default();
        let prepared = PreparedXPath::compile("f() + 0").expect("expression");
        let source = Document::parse(StringEventReader::from_str("<r/>")).expect("source");
        for order in [["f", "g"], ["g", "f"]] {
            let mut registry = FunctionRegistry::<()>::new();
            for name in order {
                registry = registry
                    .register(name, Arity::Exactly(0), move |(), _, _| {
                        Ok(Value::Num(if name == "f" { 7.0 } else { 20.0 }))
                    })
                    .expect("declaration");
            }
            let registry = Arc::new(registry);
            assert_eq!(
                cache
                    .bind(0, 1, &prepared, &registry)
                    .expect("binding")
                    .evaluate(source.root().as_node(), &Context::new(), &())
                    .expect("evaluation"),
                Value::Num(7.0),
            );
        }
    }

    #[test]
    fn racing_identical_layouts_deduplicate_into_one_cached_entry() {
        // Large slot allocation widens the window between releasing the initial lookup lock and
        // re-acquiring it, so racing workers hit the double-checked reuse arm deterministically.
        const SLOTS: usize = 4096;
        let prepared = PreparedXPath::compile("f() + 0").expect("expression");
        let source = Document::parse(StringEventReader::from_str("<r/>")).expect("source");
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("f", Arity::Exactly(0), |(), _, _| Ok(Value::Num(9.0)))
                .expect("handler"),
        );
        for _ in 0..16 {
            let cache = PreparedHostBindings::default();
            let start = Barrier::new(4);
            thread::scope(|scope| {
                for worker in 0..4 {
                    let cache = &cache;
                    let prepared = &prepared;
                    let source = &source;
                    let registry = &registry;
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        let bound = cache
                            .bind(worker, SLOTS, prepared, registry)
                            .expect("concurrent binding");
                        assert_eq!(
                            bound
                                .evaluate(source.root().as_node(), &Context::new(), &())
                                .expect("evaluation"),
                            Value::Num(9.0),
                        );
                    });
                }
            });
            assert_eq!(cache.cache.lock().expect("cache lock").len(), 1);
        }
    }
}
