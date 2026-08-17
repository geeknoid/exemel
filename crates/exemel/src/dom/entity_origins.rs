use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;

#[derive(Clone, Debug, Default)]
pub(super) struct EntityOrigins {
    nodes: BTreeMap<usize, Arc<str>>,
    uris: BTreeSet<Arc<str>>,
}

impl EntityOrigins {
    pub(super) fn insert(&mut self, node: usize, uri: &str) {
        let uri = if let Some(uri) = self.uris.get(uri) {
            Arc::clone(uri)
        } else {
            let uri: Arc<str> = uri.into();
            self.uris.insert(Arc::clone(&uri));
            uri
        };
        self.nodes.insert(node, uri);
    }

    pub(super) fn get(&self, node: usize) -> Option<&str> {
        self.nodes.get(&node).map(AsRef::as_ref)
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn iter(&self) -> impl Iterator<Item = (usize, &str)> {
        self.nodes.iter().map(|(&node, uri)| (node, uri.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::EntityOrigins;

    #[test]
    fn repeated_boundaries_share_uri_storage_without_merging_nodes() {
        let mut origins = EntityOrigins::default();
        for node in 0..1000 {
            origins.insert(node, "https://example.test/a.ent");
        }
        origins.insert(1000, "https://example.test/b.ent");
        assert_eq!(origins.uris.len(), 2);
        assert_eq!(origins.nodes.len(), 1001);
        let copy = origins.clone();
        for node in 0..1000 {
            assert_eq!(copy.get(node), Some("https://example.test/a.ent"));
        }
        assert_eq!(copy.get(1000), Some("https://example.test/b.ent"));
        assert_eq!(copy.get(1001), None);
    }
}
