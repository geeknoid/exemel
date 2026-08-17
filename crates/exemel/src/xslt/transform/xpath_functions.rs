use super::Transform;
use crate::dom::{LegacyNavigatorExt, Navigator, NodeRef};
use crate::xslt::fixed_builtin::FixedBuiltin;

use crate::xpath::{Arity, FunctionRegistry, Value};
use crate::xslt::helpers::{
    element_available, function_available, is_valid_qname, system_property,
};
use crate::{Error, Position, Result};
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

type ContextNode<'a> = NodeRef<'a, dyn Navigator + 'a>;

fn arity_accepts(arity: Arity, count: usize) -> bool {
    match arity {
        Arity::Exactly(n) => count == n,
        Arity::Between(min, max) => (min..=max).contains(&count),
        Arity::Any => true,
    }
}

fn wrong_arity(name: &str, count: usize) -> Error {
    Error::well_formedness(Position::START).with_context(format!(
        "wrong number of arguments for host function '{name}': got {count}"
    ))
}

fn merge_arity(existing: Arity, incoming: Arity) -> Arity {
    if existing == incoming {
        existing
    } else {
        Arity::Any
    }
}

impl Transform<'_, '_> {
    fn resolve_prefix_in_owner(&self, prefix: &str) -> Option<&str> {
        if let Some(owner) = self.current_owner.get() {
            NodeRef::new(self.sheet.doc.as_ref(), owner).namespace_for_prefix(Some(prefix))
        } else {
            self.sheet
                .namespaces
                .iter()
                .find(|(p, _)| p == prefix)
                .map(|(_, uri)| uri.as_str())
        }
    }

    fn resolve_qname<'a>(
        &'a self,
        name: &'a str,
        use_default_ns: bool,
    ) -> Option<(Option<&'a str>, &'a str)> {
        if let Some((prefix, local)) = name.split_once(':') {
            let uri = self.resolve_prefix_in_owner(prefix)?;
            Some((Some(uri), local))
        } else if use_default_ns {
            let uri = self
                .current_owner
                .get()
                .and_then(|owner| {
                    NodeRef::new(self.sheet.doc.as_ref(), owner).namespace_for_prefix(None)
                })
                .filter(|u| !u.is_empty());
            Some((uri, name))
        } else {
            Some((None, name))
        }
    }

    fn call_prefixed(
        &self,
        prefix: &str,
        local: &str,
        args: &[Value],
        context: ContextNode<'_>,
    ) -> Result<Value> {
        let Some(uri) = self.resolve_prefix_in_owner(prefix) else {
            return Err(unknown_function());
        };
        let exslt_arity = super::super::exslt::declarations(uri)
            .iter()
            .find(|(declared, _)| *declared == local)
            .map(|(_, arity)| *arity);
        let host_decl = self.host_functions.and_then(|host| {
            host.declarations()
                .iter()
                .find(|d| d.namespace == uri && d.local == local)
        });
        if let Some(arity) = exslt_arity {
            if arity_accepts(arity, args.len())
                && let Some(value) = self.exslt_call(uri, local, args, context)?
            {
                return Ok(value);
            }
            // #[gamma::skip(logical.and_remove_left, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            if host_decl.is_none() && !arity_accepts(arity, args.len()) {
                return Err(wrong_arity(&format!("{prefix}:{local}"), args.len()));
            }
        }
        if let Some(decl) = host_decl
            && let Some(host) = self.host_functions
        {
            if exslt_arity.is_none() && !arity_accepts(decl.arity, args.len()) {
                return Err(wrong_arity(&format!("{prefix}:{local}"), args.len()));
            }
            if let Some(value) = host.call(decl.id, args, context)? {
                return Ok(value);
            }
        }
        self.workspace_call(local, args)?
            .ok_or_else(unknown_function)
    }

    pub(crate) fn function_registry(
        sheet: &crate::xslt::Stylesheet,
        host: Option<&(dyn crate::xslt::ExtensionFunctions + Sync)>,
    ) -> Result<Arc<FunctionRegistry<Self>>> {
        if host.is_none()
            && let Some(fixed) = &sheet.prepared.fixed_functions
        {
            return Ok(Arc::new(FunctionRegistry::from_shared(
                Arc::clone(&fixed.declarations),
                Self::call_fixed,
            )));
        }
        Self::declared_function_registry(sheet, host)
    }

    fn call_fixed(
        &self,
        slot: usize,
        args: &[Value],
        context: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
    ) -> Result<Value> {
        use crate::xslt::fixed_functions::FixedCall;
        let fixed = self
            .sheet
            .prepared
            .fixed_functions
            .as_ref()
            .expect("a shared registry has a compiled function plan");
        let name = fixed.declarations[slot].name.as_str();
        match &fixed.calls[slot] {
            FixedCall::Builtin(builtin) => self.call_builtin_kind(*builtin, args, context),
            FixedCall::Prefixed { prefix_len, local } => {
                self.call_prefixed(&name[..*prefix_len], &name[*local..], args, context)
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Separate callback bindings isolate registration-only mutation directives without suppressing callback errors"
    )]
    pub(crate) fn declared_function_registry(
        sheet: &crate::xslt::Stylesheet,
        host: Option<&(dyn crate::xslt::ExtensionFunctions + Sync)>,
    ) -> Result<Arc<FunctionRegistry<Self>>> {
        let mut registry = FunctionRegistry::<Self>::new();
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Bindings and callback slots are produced by the same registry; no caller observes declaration order.")]
        for (name, arity) in [
            ("current", Arity::Exactly(0)),
            ("id", Arity::Exactly(1)),
            ("key", Arity::Exactly(2)),
            ("format-number", Arity::Between(2, 3)),
            ("generate-id", Arity::Between(0, 1)),
            ("system-property", Arity::Exactly(1)),
            ("unparsed-entity-uri", Arity::Exactly(1)),
            ("function-available", Arity::Exactly(1)),
            ("element-available", Arity::Exactly(1)),
            ("document", Arity::Any),
            ("node-set", Arity::Any),
        ] {
            let name = String::from(name);
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "These constant builtin names are distinct valid QNames with valid arities; registration cannot fail.")]
            registry = registry.register(name.clone(), arity, move |tx, args, context| {
                tx.call_builtin(&name, args, context)
            })?;
        }
        registry = registry
            .with_effect("document", "document")
            .with_effect("key", "key");
        for (prefix, uris) in &sheet.prepared.function_namespaces {
            // Collect the union of callable local names across every URI bound to `prefix`
            // anywhere in the stylesheet; dispatch resolves `prefix` in the caller's lexical scope.
            let mut locals: BTreeMap<String, (Arity, bool, bool)> = BTreeMap::new();
            for uri in uris {
                let exslt_decls = super::super::exslt::declarations(uri);
                for (name, arity) in exslt_decls {
                    let dynamic =
                        // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "exslt::declarations defines evaluate if and only if uri is http://exslt.org/dynamic, so both operands have identical truth values for every declared EXSLT entry.")]
                        uri == "http://exslt.org/dynamic" && *name == "evaluate";
                    let entry = locals
                        .entry(String::from(*name))
                        .or_insert((*arity, false, false));
                    entry.0 = merge_arity(entry.0, *arity);
                    entry.1 |= dynamic;
                }
                if let Some(host) = host {
                    let mut seen_host = BTreeSet::new();
                    for declaration in host.declarations().iter().filter(|d| d.namespace == uri) {
                        if exslt_decls
                            .iter()
                            .any(|(name, _)| *name == declaration.local)
                        {
                            continue;
                        }
                        if !is_valid_qname(declaration.local) || declaration.local.contains(':') {
                            return Err(Error::well_formedness(Position::START)
                                .with_context("host function name must be a lexical QName"));
                        }
                        if matches!(declaration.arity, Arity::Between(min, max) if min > max) {
                            return Err(Error::well_formedness(Position::START)
                                .with_context("invalid host function arity range"));
                        }
                        if !seen_host.insert(declaration.local) {
                            return Err(Error::well_formedness(Position::START).with_context(
                                format!(
                                    "duplicate host function declaration: {prefix}:{}",
                                    declaration.local
                                ),
                            ));
                        }
                        let entry = locals.entry(String::from(declaration.local)).or_insert((
                            declaration.arity,
                            false,
                            false,
                        ));
                        entry.0 = merge_arity(entry.0, declaration.arity);
                    }
                }
                for name in
                    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Both names are distinct keys inserted into the sorted BTreeMap locals without interacting, so loop order cannot affect the resulting registry.")]
                    ["document", "node-set"]
                {
                    if
                    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "No EXSLT namespace in exslt::declarations declares document or node-set, so the left operand is unconditionally false.")]
                    exslt_decls.iter().any(|(local, _)| *local == name)
                        || host.is_some_and(|h| {
                            h.declarations()
                                .iter()
                                .any(|d| d.namespace == uri && d.local == name)
                        })
                    {
                        continue;
                    }
                    let document = name == "document";
                    let entry =
                        locals
                            .entry(String::from(name))
                            .or_insert((Arity::Any, false, false));
                    entry.0 = merge_arity(entry.0, Arity::Any);
                    entry.2 |= document;
                }
            }
            for (local, (arity, dynamic, document)) in locals {
                let lexical = format!("{prefix}:{local}");
                let pfx = prefix.clone();
                registry =
                    registry.register(lexical.clone(), arity, move |tx, args, context| {
                        tx.call_prefixed(&pfx, &local, args, context)
                    })?;
                if dynamic {
                    registry = registry.with_effect(&lexical, "dynamic");
                }
                if document {
                    registry = registry.with_effect(&lexical, "document");
                }
            }
        }
        Ok(Arc::new(registry))
    }

    fn call_key_builtin(
        &self,
        args: &[Value],
        context: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
    ) -> Result<Value> {
        // §12.2: key() takes two arguments and its first argument must name a declared key.
        if args.len() != 2 {
            return Err(Error::well_formedness(Position::START)
                .with_context("key() takes exactly two arguments"));
        }
        let raw_name = match &args[0] {
            Value::Str(name) | Value::Rtf(name, _) => Cow::Borrowed(name.as_str()),
            other => Cow::Owned(self.materialization.string_value(other, self.source())?),
        };
        let key_name = self.resolved_key_name(&raw_name, self.current_owner.get())?;
        if !self.sheet.keys.iter().any(|k| k.name == key_name.as_ref()) {
            return Err(Error::well_formedness(Position::START)
                .with_context("key() references an undeclared key"));
        }
        let doc_root = context.root_of().handle();
        Ok(Value::Nodes(
            self.lookup_key_value(doc_root, &key_name, &args[1])?,
        ))
    }

    pub(super) fn call_builtin(
        &self,
        name: &str,
        args: &[Value],
        context: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
    ) -> Result<Value> {
        self.call_builtin_kind(
            FixedBuiltin::from_name(name).ok_or_else(unknown_function)?,
            args,
            context,
        )
    }

    fn call_builtin_kind(
        &self,
        builtin: FixedBuiltin,
        args: &[Value],
        context: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
    ) -> Result<Value> {
        match builtin {
            FixedBuiltin::Current => Ok(Value::Nodes(vec![self.current_node.get()])),
            FixedBuiltin::Id => {
                let mut nodes = Vec::new();
                for value in super::value_strings(&args[0], self.source(), &self.materialization)? {
                    for token in value
                        .split(
                            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "split treats this character array as a delimiter membership set; order does not change token boundaries or ID lookup order.")]
                            [' ', '\t', '\r', '\n'],
                        )
                        .filter(|token| !token.is_empty())
                    {
                        if let Some(node) = self.document_id(context, token) {
                            nodes.push(node);
                        }
                    }
                }
                Ok(Value::Nodes(self.source().cursor_in_document_order(nodes)))
            }
            FixedBuiltin::Key => self.call_key_builtin(args, context),
            FixedBuiltin::FormatNumber => {
                // §12.3: format-number takes a number, a picture string, and an optional
                // decimal-format name. A wrong argument count or a malformed picture is an error.
                if !(2..=3).contains(&args.len()) {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("format-number() takes two or three arguments"));
                }
                let n = self.materialization.number_metered(
                    &args[0],
                    self.source(),
                    self.work_meter
                        .map(|meter| meter as &dyn Fn(u64) -> Result<()>),
                )?;
                let picture = self.materialization.string_value(&args[1], self.source())?;
                let fmt = args
                    .get(2)
                    .map(|v| self.materialization.string_value(v, self.source()))
                    .transpose()?;
                self.format_number(n, &picture, fmt.as_deref())
            }
            FixedBuiltin::GenerateId => {
                let target = match
                    // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "The registered generate-id arity is 0..=1 and registry binding validates it before dispatch. first and last are identical for every admitted argument slice; the selected node-set's separate first-node choice is unchanged.")]
                    args.first()
                {
                    Some(Value::Nodes(ns)) => ns
                        .first()
                        .map(|&node| context.document().resolve(node))
                        .transpose()?,
                    None => Some(context),
                    Some(_) => None,
                };
                Ok(Value::Str(
                    target.map_or_else(String::new, |n| Self::generate_id(n)),
                ))
            }
            FixedBuiltin::SystemProperty => {
                let name = self.materialization.string_value(&args[0], self.source())?;
                if !is_valid_qname(&name) {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("system-property() requires a QName"));
                }
                let Some((ns, local)) = self.resolve_qname(&name, false) else {
                    return Ok(Value::Str(String::new()));
                };
                Ok(system_property(ns, local))
            }
            FixedBuiltin::UnparsedEntityUri => {
                // §12.4: the (base-resolved) system id of the named NDATA entity, or "" if none.
                // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "unparsed-entity-uri is registered with exactly one argument and binding enforces that arity. first and last select the same value for every admitted call.")]
                let name = args
                    .first()
                    .map(|v| self.materialization.string_value(v, self.source()))
                    .transpose()?
                    .unwrap_or_default();
                Ok(Value::Str(
                    self.document_entity_uri(context, &name).unwrap_or_default(),
                ))
            }
            FixedBuiltin::FunctionAvailable => {
                Ok(Value::Bool(self.function_available(
                    &self.materialization.string_value(&args[0], self.source())?,
                )))
            }
            FixedBuiltin::ElementAvailable => {
                let name = self.materialization.string_value(&args[0], self.source())?;
                let available =
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "element_available only matches hardcoded ASCII NCName local names in XSL_NS and stylesheet prefixes are validated XML NCNames, so resolve_qname + element_available returning true already implies is_valid_qname.")]
                    is_valid_qname(&name)
                        && self
                            .resolve_qname(&name, true)
                            .is_some_and(|(ns, local)| element_available(ns, local));
                Ok(Value::Bool(available))
            }
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "workspace_call only has a node-set branch; document has no matching local name and unconditionally returns Ok(None). Real asynchronous document loading is handled before this fallback, so this propagation can never see Err.")]
            FixedBuiltin::Document => self
                .workspace_call(
                    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "workspace_call recognizes only local name node-set. document, the empty string and xyzzy all return Ok(None), followed by the same unknown_function error; actual document loading is handled by the asynchronous dispatcher.")]
                    "document", args,
                )?
                .ok_or_else(unknown_function),
            FixedBuiltin::NodeSet => self
                .workspace_call("node-set", args)?
                .ok_or_else(unknown_function),
        }
    }

    pub(super) fn function_available(&self, name: &str) -> bool {
        if !is_valid_qname(name) {
            return false;
        }
        let Some((ns, local)) = self.resolve_qname(name, false) else {
            return false;
        };
        if function_available(ns, local) {
            return true;
        }
        let Some(uri) = ns else {
            return false;
        };
        super::super::exslt::declarations(uri)
            .iter()
            .any(|(n, _)| *n == local)
            || self.host_functions.is_some_and(|h| {
                h.declarations()
                    .iter()
                    .any(|d| d.namespace == uri && d.local == local)
            })
            || matches!(local, "document" | "node-set")
    }
}

fn unknown_function() -> Error {
    Error::well_formedness(Position::START)
        .with_context("call to an unknown or unavailable function")
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::{ExtensionFunction, ExtensionFunctions};
    use alloc::string::ToString;

    struct TestHost {
        decls: Vec<ExtensionFunction<'static>>,
        result: Option<f64>,
    }

    impl ExtensionFunctions for TestHost {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            &self.decls
        }

        fn call(
            &self,
            _id: usize,
            _args: &[Value],
            _context: NodeRef<'_, dyn Navigator + '_>,
        ) -> Result<Option<Value>> {
            Ok(self.result.map(Value::Num))
        }
    }

    #[test]
    fn resolve_qname_and_availability_builtins_respect_default_namespace_flag() {
        use crate::dom::NavigatorExt;
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><a/><b xmlns=""/><c xmlns="urn:other"/></xsl:template></xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let tx = crate::xslt::transform::tests::new_tx(&sheet, &source, &params);
        let root_ctx = NodeRef::new(tx.source().as_navigator(), source.root_handle().as_node());
        let sheet_root = sheet.doc.as_ref().document_element().unwrap().as_node();
        let template = sheet_root.child_elements().next().unwrap().as_node();
        let mut elems = template.child_elements();
        let xsl_default = elems.next().unwrap().as_node().handle();
        let empty_default = elems.next().unwrap().as_node().handle();
        let other_default = elems.next().unwrap().as_node().handle();

        tx.current_owner.set(Some(xsl_default));
        assert_eq!(
            tx.resolve_qname("value-of", true),
            Some((Some(crate::xslt::helpers::XSL_NS), "value-of"))
        );
        assert_eq!(
            tx.call_builtin_kind(
                FixedBuiltin::ElementAvailable,
                &[Value::Str("value-of".into())],
                root_ctx,
            )
            .unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            tx.call_builtin_kind(
                FixedBuiltin::SystemProperty,
                &[Value::Str("version".into())],
                root_ctx,
            )
            .unwrap(),
            Value::Str(String::new())
        );

        tx.current_owner.set(Some(empty_default));
        assert_eq!(tx.resolve_qname("foo", true), Some((None, "foo")));

        tx.current_owner.set(Some(other_default));
        assert!(tx.function_available("count"));
    }

    #[test]
    fn prefixed_call_and_function_available_handle_exslt_fallthrough_and_invalid_qnames() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:dyn="http://exslt.org/dynamic" xmlns:h="urn:host"><xsl:template match="/"/></xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let dyn_host = TestHost {
            decls: vec![
                ExtensionFunction {
                    namespace: "http://exslt.org/dynamic",
                    local: "evaluate",
                    arity: Arity::Exactly(2),
                    id: 1,
                },
                ExtensionFunction {
                    namespace: "urn:host",
                    local: "bad:name",
                    arity: Arity::Any,
                    id: 2,
                },
            ],
            result: Some(42.0),
        };
        let mut tx = crate::xslt::transform::tests::new_tx(&sheet, &source, &params);

        // dyn:evaluate is declared with Arity::Exactly(1) in EXSLT, returns Ok(None) from
        // exslt_call, and must fall through to unknown_function rather than wrong_arity.
        let err = tx
            .call_prefixed(
                "dyn",
                "evaluate",
                &[Value::Str("1".into())],
                NodeRef::new(tx.source().as_navigator(), source.root_handle().as_node()),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown or unavailable function"), "{err}");

        // With a host declaration of different arity on the same (uri, local), exslt_arity
        // prevents the host arity guard from rejecting a valid EXSLT-arity call.
        tx.host_functions = Some(&dyn_host);
        assert_eq!(
            tx.call_prefixed(
                "dyn",
                "evaluate",
                &[Value::Str("1".into())],
                NodeRef::new(tx.source().as_navigator(), source.root_handle().as_node()),
            )
            .unwrap(),
            Value::Num(42.0)
        );
        assert!(!tx.function_available("h:bad:name"));
    }

    #[test]
    fn declared_function_registry_merges_arities_and_validates_host_declarations() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="a:host"><xsl:template match="/"><a xmlns:p="http://exslt.org/math"/><b xmlns:p="b:other"/></xsl:template></xsl:stylesheet>"#,
        )
        .unwrap();
        let merged_host = TestHost {
            decls: vec![
                ExtensionFunction {
                    namespace: "a:host",
                    local: "abs",
                    arity: Arity::Exactly(2),
                    id: 1,
                },
                ExtensionFunction {
                    namespace: "a:host",
                    local: "node-set",
                    arity: Arity::Exactly(1),
                    id: 2,
                },
                // Shadowed by EXSLT math:abs, so its invalid arity range is skipped.
                ExtensionFunction {
                    namespace: "http://exslt.org/math",
                    local: "abs",
                    arity: Arity::Between(5, 1),
                    id: 3,
                },
                ExtensionFunction {
                    namespace: "a:host",
                    local: "ok",
                    arity: Arity::Exactly(0),
                    id: 4,
                },
            ],
            result: None,
        };
        let registry = Transform::declared_function_registry(&sheet, Some(&merged_host)).unwrap();
        let decls = registry.shared_declarations();
        let arity_of = |name: &str| decls.iter().find(|d| d.name == name).unwrap().arity;
        assert_eq!(arity_of("p:abs"), Arity::Any);
        assert_eq!(arity_of("p:node-set"), Arity::Any);
        assert_eq!(arity_of("p:ok"), Arity::Exactly(0));

        // Pair invalid names with an invalid arity range so early name validation takes
        // precedence over arity validation (and downstream FunctionRegistry::register cannot mask it).
        for (local, arity, expected) in [
            ("bad name", Arity::Between(3, 1), "lexical QName"),
            ("a:b", Arity::Between(3, 1), "lexical QName"),
            (
                "range",
                Arity::Between(3, 1),
                "invalid host function arity range",
            ),
        ] {
            let bad = TestHost {
                decls: vec![ExtensionFunction {
                    namespace: "a:host",
                    local,
                    arity,
                    id: 1,
                }],
                result: None,
            };
            let err = Transform::declared_function_registry(&sheet, Some(&bad))
                .unwrap_err()
                .to_string();
            assert!(err.contains(expected), "{local}: {err}");
        }

        // An invalid arity range merged with a valid arity on another URI for the same prefix
        // must fail before merge_arity collapses the combined arity into Arity::Any.
        let merged_bad_range = TestHost {
            decls: vec![
                ExtensionFunction {
                    namespace: "a:host",
                    local: "range",
                    arity: Arity::Exactly(1),
                    id: 1,
                },
                ExtensionFunction {
                    namespace: "b:other",
                    local: "range",
                    arity: Arity::Between(3, 1),
                    id: 2,
                },
            ],
            result: None,
        };
        let err = Transform::declared_function_registry(&sheet, Some(&merged_bad_range))
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid host function arity range"), "{err}");
    }
}
