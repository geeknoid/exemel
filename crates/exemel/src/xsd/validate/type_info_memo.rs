use super::psvi::{TypeInfo, TypeKind};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;

type TypeSlots = [Option<Arc<TypeInfo>>; 2];
type NamespaceSlots = (TypeSlots, BTreeMap<String, TypeSlots>);

#[derive(Default)]
pub(super) struct TypeInfoMemo {
    last: Option<Arc<TypeInfo>>,
    anonymous: NamespaceSlots,
    named: BTreeMap<String, NamespaceSlots>,
}

impl TypeInfoMemo {
    pub(super) fn get(
        &mut self,
        name: Option<&str>,
        namespace: Option<&str>,
        kind: TypeKind,
    ) -> Arc<TypeInfo> {
        if let Some(info) = &self.last
            && info.name.as_deref() == name
            && info.namespace.as_deref() == namespace
            && info.kind == kind
        {
            return Arc::clone(info);
        }
        let index = usize::from(
            // #[gamma::skip(relational.eq_to_ne, tag = "equivalent", reason = "The same discriminator indexes both lookup and insertion; negating it consistently exchanges the two private kind slots without merging their contents.")]
            kind == TypeKind::Complex,
        );
        let namespaces = name.map_or(Some(&self.anonymous), |name| self.named.get(name));
        let found = namespaces
            .and_then(|slots| namespace.map_or(Some(&slots.0), |namespace| slots.1.get(namespace)))
            .and_then(|slots| slots[index].as_ref());
        if let Some(info) = found {
            let info = Arc::clone(info);
            self.last = Some(Arc::clone(&info));
            return info;
        }
        let info = Arc::new(TypeInfo {
            name: name.map(String::from),
            namespace: namespace.map(String::from),
            kind,
        });
        let namespaces = if let Some(name) = name {
            self.named.entry(String::from(name)).or_default()
        } else {
            &mut self.anonymous
        };
        let slots = if let Some(namespace) = namespace {
            namespaces.1.entry(String::from(namespace)).or_default()
        } else {
            &mut namespaces.0
        };
        slots[index] = Some(Arc::clone(&info));
        // #[gamma::skip(stmt.delete_assign, option.some_to_none, tag="equivalent", reason="This only refreshes the optional hot slot after insertion; the full name/namespace/kind table already owns and returns the identical Arc on every lookup.")]
        self.last = Some(Arc::clone(&info));
        info
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn campaign_anonymous_and_default_namespace_hits_refresh_the_hot_entry() {
        let mut memo = TypeInfoMemo::default();
        for (name, namespace) in [(None, None), (None, Some("urn:a")), (Some("T"), None)] {
            let first = memo.get(name, namespace, TypeKind::Simple);
            memo.get(Some("other"), Some("urn:other"), TypeKind::Complex);
            let again = memo.get(name, namespace, TypeKind::Simple);
            assert!(Arc::ptr_eq(&first, &again));
            assert!(
                memo.last
                    .as_ref()
                    .is_some_and(|last| Arc::ptr_eq(last, &first))
            );
        }
    }

    #[test]
    fn annotations_share_only_equal_name_namespace_and_kind() {
        let mut memo = TypeInfoMemo::default();
        let first = memo.get(Some("T"), Some("urn:a"), TypeKind::Simple);
        let other_namespace = memo.get(Some("T"), Some("urn:b"), TypeKind::Simple);
        let first_again = memo.get(Some("T"), Some("urn:a"), TypeKind::Simple);
        let other_kind = memo.get(Some("T"), Some("urn:a"), TypeKind::Complex);
        assert!(Arc::ptr_eq(&first, &first_again));
        assert!(!Arc::ptr_eq(&first, &other_namespace));
        assert!(!Arc::ptr_eq(&first, &other_kind));
        assert_eq!(other_namespace.namespace.as_deref(), Some("urn:b"));
        assert_eq!(other_kind.kind, TypeKind::Complex);
        let anonymous = memo.get(None, None, TypeKind::Simple);
        let empty_name = memo.get(Some(""), None, TypeKind::Simple);
        assert!(!Arc::ptr_eq(&anonymous, &empty_name));
        let empty_namespace = memo.get(None, Some(""), TypeKind::Simple);
        assert!(!Arc::ptr_eq(&anonymous, &empty_namespace));
    }
}
