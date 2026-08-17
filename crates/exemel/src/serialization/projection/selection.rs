use super::Options;
use crate::serialization::{Context, Error, Limit};
use crate::{Interner, XmlEvent, XmlName};
use alloc::vec::Vec;
use core::marker::PhantomData;

pub(super) struct Selection<'p, T, S> {
    path: &'p [XmlName<'p>],
    matched: Vec<bool>,
    active: Option<(usize, S)>,
    context: Context,
    count: usize,
    maximum: usize,
    root_closed: bool,
    marker: PhantomData<fn() -> T>,
}

impl<'p, T, S> Selection<'p, T, S> {
    pub(super) fn new(path: &'p [XmlName<'p>], options: &Options) -> Self {
        Self {
            path,
            matched: Vec::new(),
            active: None,
            context: Context::new(options.value),
            count: 0,
            maximum: options.document.collection_entries(),
            root_closed: false,
            marker: PhantomData,
        }
    }

    pub(super) const fn root_closed(&self) -> bool {
        self.root_closed
    }

    pub(super) fn push<'de>(
        &mut self,
        event: &XmlEvent<'de>,
        names: &Interner,
        document: &Context,
        make: impl FnOnce() -> S,
        push: impl FnOnce(&mut S, &XmlEvent<'de>, &Interner, &mut Context) -> Result<Option<T>, Error>,
    ) -> Result<Option<T>, Error> {
        if self.path.is_empty() {
            return Err(Error::mapping("projection path must not be empty"));
        }
        if let XmlEvent::StartElement { expanded, .. } = event {
            let depth = self.matched.len();
            let matches = self.matched.last().copied().unwrap_or(true)
                && self.path.get(depth).is_some_and(|expected| {
                    names.resolve(expanded.local) == expected.local
                        && expanded.namespace.map(|atom| names.resolve(atom)) == expected.namespace
                });
            self.matched.push(matches);
            if matches && self.matched.len() == self.path.len() {
                if self.count >= self.maximum {
                    return Err(Error::LimitExceeded {
                        limit: Limit::CollectionEntries,
                        maximum: self.maximum,
                    });
                }
                self.count += 1;
                self.context = document.child_context(*self.context.limits());
                self.active = Some((self.matched.len(), make()));
            }
        }
        let mut output = None;
        if let Some((depth, state)) = &mut self.active {
            let closes =
                matches!(event, XmlEvent::EndElement { .. }) && self.matched.len() == *depth;
            self.context.observe(event)?;
            output = push(state, event, names, &mut self.context)?;
            if output.is_some() != closes {
                return Err(Error::mapping(
                    "selected mapping completed at an invalid depth",
                ));
            }
            if output.is_some() {
                self.active = None;
            }
        }
        if matches!(event, XmlEvent::EndElement { .. }) {
            self.matched.pop();
            self.root_closed = self.matched.is_empty();
        }
        Ok(output)
    }
}

#[cfg(test)]
mod dec06_regressions {
    use super::*;
    use crate::serialization::derive_support::events;
    use alloc::{string::ToString, vec};
    use core::cell::Cell;

    #[test]
    fn projection_requires_ancestors_and_reports_empty_paths_and_early_completion() {
        let mut names = Interner::new();
        let document = Context::new(Options::default().document);
        let start = events::start(XmlName::new("v"), vec![], &mut names).expect("root");
        let mut empty = Selection::<(), ()>::new(&[], &Options::default());
        assert_eq!(
            empty
                .push(&start, &names, &document, || (), |(), _, _, _| Ok(None))
                .expect_err("empty path")
                .to_string(),
            "projection path must not be empty"
        );
        let path = [XmlName::new("v")];
        let mut early = Selection::new(&path, &Options::default());
        assert_eq!(
            early
                .push(&start, &names, &document, || (), |(), _, _, _| Ok(Some(())))
                .expect_err("early completion")
                .to_string(),
            "selected mapping completed at an invalid depth"
        );
        let path = [XmlName::new("v"), XmlName::new("item")];
        let mut selection = Selection::<(), ()>::new(&path, &Options::default());
        let calls = Cell::new(0);
        for name in ["wrong", "item"] {
            let event = events::start(XmlName::new(name), vec![], &mut names).expect("element");
            assert!(
                selection
                    .push(
                        &event,
                        &names,
                        &document,
                        || (),
                        |(), _, _, _| {
                            calls.set(calls.get() + 1);
                            Ok(None)
                        }
                    )
                    .expect("unselected")
                    .is_none()
            );
        }
        assert_eq!(
            calls.get(),
            0,
            "unmatched ancestors must not reach the mapper"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn every_selected_value_gets_a_fresh_namespace_context() {
        let mut names = Interner::new();
        let document = Context::new(Options::default().document);
        let path = [XmlName::new("v"), XmlName::new("item")];
        let mut selection = Selection::<(), ()>::new(&path, &Options::default());
        for (name, start) in [
            ("v", true),
            ("item", true),
            ("item", false),
            ("item", true),
            ("item", false),
            ("v", false),
        ] {
            let event = if start {
                events::start(XmlName::new(name), vec![], &mut names)
            } else {
                events::end(XmlName::new(name), &mut names)
            }
            .expect("element");
            selection
                .push(
                    &event,
                    &names,
                    &document,
                    || (),
                    |(), event, _, context| {
                        if matches!(event, XmlEvent::StartElement { .. }) {
                            assert!(!context.has_default_namespace());
                            context.replace_default_namespace(true);
                            Ok(None)
                        } else {
                            Ok(Some(()))
                        }
                    },
                )
                .expect("selected value");
        }
    }
}
