//! Private-position fixtures expose only checked handles to the library.

macro_rules! checked_raw_values {
    ($($name:ident => $raw:ident -> $result:ty;)*) => {$(
        fn $name(&self, node: exemel::dom::NodeHandle)
            -> core::result::Result<$result, exemel::dom::NodeAccessError>
        {
            Ok(self.$raw(self.storage_resolve(node)?))
        }
    )*};
}
pub(crate) use checked_raw_values;

macro_rules! checked_raw_links {
    ($($name:ident => $raw:ident;)*) => {$(
        fn $name(&self, node: exemel::dom::NodeHandle)
            -> core::result::Result<Option<exemel::dom::NodeHandle>, exemel::dom::NodeAccessError>
        {
            self.$raw(self.storage_resolve(node)?)
                .map(|position| {
                    if position >= self.storage_len() {
                        Err(exemel::dom::NodeAccessError::InvalidHandle)
                    } else {
                        Ok(self.storage_handle(position))
                    }
                }).transpose()
        }
    )*};
}
pub(crate) use checked_raw_links;

macro_rules! checked_raw_provider {
    () => {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(exemel::dom::NodeHandle)) {
            for position in 0..self.storage_len() {
                visitor(self.storage_handle(position));
            }
        }
        fn root_handle(&self) -> exemel::dom::NodeHandle {
            self.storage_handle(self.storage_root())
        }
        fn same_node(
            &self,
            a: exemel::dom::NodeHandle,
            b: exemel::dom::NodeHandle,
        ) -> core::result::Result<bool, exemel::dom::NodeAccessError> {
            Ok(self.storage_same_node(self.storage_resolve(a)?, self.storage_resolve(b)?))
        }
        fn document_order(
            &self,
            a: exemel::dom::NodeHandle,
            b: exemel::dom::NodeHandle,
        ) -> core::result::Result<std::cmp::Ordering, exemel::dom::NodeAccessError> {
            Ok(self.storage_document_order(self.storage_resolve(a)?, self.storage_resolve(b)?))
        }
        checked_raw_values! {
            kind => storage_kind -> exemel::model::NodeKind;
            expanded_name => storage_expanded_name -> Option<exemel::model::ExpandedName<'_>>;
            qname => storage_qname -> Option<exemel::model::QName<'_>>;
            string_value => storage_string_value -> std::borrow::Cow<'_, str>;
            pi_target => storage_pi_target -> Option<&str>;
            namespace_node_name => storage_namespace_node_name -> Option<&str>;
            namespace_binding => storage_namespace_binding -> Option<(Option<&str>, &str)>;
        }
        checked_raw_links! {
            parent => storage_parent;
            first_child => storage_first_child;
            next_sibling => storage_next_sibling;
            prev_sibling => storage_prev_sibling;
            first_attribute => storage_first_attribute;
            next_attribute => storage_next_attribute;
            first_namespace => storage_first_namespace;
            next_namespace => storage_next_namespace;
        }
    };
}
pub(crate) use checked_raw_provider;
