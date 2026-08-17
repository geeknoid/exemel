#[cfg(feature = "std")]
use std::sync::OnceLock;

#[cfg(feature = "std")]
pub(super) type NameIndexCell<T> = OnceLock<T>;

#[cfg(not(feature = "std"))]
pub(super) struct NameIndexCell<T>(Option<T>);

#[cfg(all(not(feature = "std"), feature = "readwrite-dom"))]
const _: fn() = || {
    fn require<T: Send + Sync>() {}
    require::<super::Document>();
};

#[cfg(not(feature = "std"))]
impl<T> NameIndexCell<T> {
    pub(super) const fn new() -> Self {
        Self(None)
    }

    pub(super) fn get(&self) -> Option<&T> {
        self.0.as_ref()
    }

    pub(super) fn get_mut(&mut self) -> Option<&mut T> {
        self.0.as_mut()
    }

    pub(super) fn take(&mut self) -> Option<T> {
        self.0.take()
    }

    pub(super) fn replace(&mut self, value: T) {
        self.0 = Some(value);
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NameIndexStatus {
    Disabled,
    Eligible,
}

#[cfg(all(test, feature = "std", feature = "xpath", feature = "readwrite-dom"))]
mod tests {
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{Context, Value, XPath};
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn concurrent_xpath_queries_share_lazy_name_indexes_without_namespace_crosstalk() {
        let sources = [
            "<r xmlns:a='urn:a' xmlns:b='urn:b'><a:item/><a:item/><b:item/></r>",
            "<r xmlns:b='urn:b' xmlns:a='urn:a'><b:item/><a:item/><b:item/><b:item/></r>",
        ]
        .map(|xml| Document::parse(StringEventReader::from_str(xml)).expect("source"));
        let contexts = [
            Context::new().with_namespace("p", "urn:a"),
            Context::new().with_namespace("p", "urn:b"),
        ];
        let expected = [[2.0, 1.0], [1.0, 3.0]];
        let query = XPath::compile("count(//p:item)").expect("query");
        let start = Barrier::new(8);
        thread::scope(|scope| {
            for worker in 0..8 {
                let sources = &sources;
                let contexts = &contexts;
                let query = &query;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for iteration in 0..64 {
                        let source = (worker + iteration) % 2;
                        let context = (worker / 2 + iteration) % 2;
                        assert_eq!(
                            query
                                .evaluate_with(sources[source].root().as_node(), &contexts[context])
                                .expect("concurrent indexed query"),
                            Value::Num(expected[source][context]),
                        );
                    }
                });
            }
        });
    }
}
