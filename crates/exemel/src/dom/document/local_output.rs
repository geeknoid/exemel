use super::*;
use core::iter::successors;

impl Document {
    pub(super) fn write_to_local<'a, S: Sink<Error: From<crate::Error>>>(
        &'a self,
        id: NodeIndex,
        sink: &mut S,
    ) -> result::Result<(), S::Error> {
        // Iterative pre-order walk with an explicit heap stack, so serializing an arbitrarily deep
        // tree cannot overflow the native call stack. Element end tags and the namespace scope they
        // opened are deferred via `Close` frames placed beneath the element's children.
        let mut scope = NamespaceScope::new();
        let mut stack = vec![WriteWork::Open(id)];
        // Reused across every element so the reverse-order child push does not allocate a fresh
        // `Vec` per element (the children are drained into `stack` immediately).
        let mut child_buf: Vec<NodeIndex> = Vec::new();
        // Hoisted for the same reason as `child_buf`: `write_element_open` clears and refills these
        // per element rather than allocating two `Vec`s each time — serialization allocation was
        // tracking element count, not byte count. Their `SinkAttr`/`SinkNs` borrows are tied to
        // `&'a self`, which outlives the whole walk, exactly as `scope`'s `&str` borrows already are.
        let mut attrs: Vec<SinkAttr<'a>> = Vec::new();
        let mut ns: Vec<SinkNs<'a>> = Vec::new();
        while let Some(work) = stack.pop() {
            match work {
                WriteWork::Open(node) => match &self.nodes[node.get() as usize].data {
                    NodeData::Document => {
                        sink.start_document(self.declaration.as_ref())?;
                        stack.push(WriteWork::CloseDocument);
                        Self::push_children_local(
                            &mut stack,
                            &mut child_buf,
                            successors(self.nodes[node.get() as usize].first_child, |&id| {
                                self.nodes[id.get() as usize].next
                            }),
                        );
                    }
                    NodeData::Element { .. } => {
                        let (prefix, local, pushed) = self.write_element_open_local(
                            node, sink, &mut scope, &mut attrs, &mut ns,
                        )?;
                        stack.push(WriteWork::CloseElement {
                            prefix,
                            local,
                            pushed,
                        });
                        Self::push_children_local(
                            &mut stack,
                            &mut child_buf,
                            successors(self.nodes[node.get() as usize].first_child, |&id| {
                                self.nodes[id.get() as usize].next
                            }),
                        );
                    }
                    NodeData::Text(value) => sink.text(self.text_value(*value))?,
                    NodeData::CData(value) => sink.cdata(self.text_value(*value))?,
                    NodeData::Comment(value) => sink.comment(self.text_value(*value))?,
                    NodeData::Pi(pi) => {
                        let pi = self.pi_data(*pi);
                        sink.processing_instruction(&pi.target, &pi.data)?;
                        if let Some(origin) = self.entity_origins.get(node.get() as usize) {
                            sink.event_origin(
                                crate::model::EventOrigin::new(origin),
                                NodeKind::ProcessingInstruction,
                            );
                        }
                    }
                    NodeData::Doctype(d) => {
                        let d = self.doctype_data(*d);
                        sink.doctype(&d.name, d.public_id.as_deref(), d.system_id.as_deref())?;
                    }
                    NodeData::Attribute { .. } | NodeData::Namespace { .. } => {}
                },
                WriteWork::CloseElement {
                    prefix,
                    local,
                    pushed,
                } => {
                    scope.truncate(scope.len() - pushed);
                    sink.end_element(prefix, local)?;
                }
                WriteWork::CloseDocument => sink.end_document()?,
            }
        }
        Ok(())
    }

    fn push_children_local(
        stack: &mut Vec<WriteWork<'_>>,
        buf: &mut Vec<NodeIndex>,
        children: impl Iterator<Item = NodeIndex>,
    ) {
        // #[gamma::skip(stmt.delete_call, tag = "outofmem", reason = "Retaining completed children repeatedly expands traversal work.")]
        buf.clear();
        buf.extend(children);
        for &c in buf.iter().rev() {
            stack.push(WriteWork::Open(c));
        }
    }

    pub(super) fn write_element_open_local<'a, S: Sink<Error: From<crate::Error>>>(
        &'a self,
        id: NodeIndex,
        sink: &mut S,
        scope: &mut NamespaceScope<&'a str, &'a str>,
        attrs: &mut Vec<SinkAttr<'a>>,
        ns: &mut Vec<SinkNs<'a>>,
    ) -> result::Result<(Option<&'a str>, &'a str, usize), S::Error> {
        let NodeData::Element { name, expanded } = &self.nodes[id.get() as usize].data else {
            return Ok((None, "", 0));
        };
        let lexical_prefix = name.prefix.map(|p| self.interner.resolve(p));
        let local = self.interner.resolve(name.local);
        // Explicit namespace-declaration nodes are always emitted (round-trip fidelity);
        // synthesized declarations are only added when not already in scope from an ancestor. The
        // element name's synthesized declaration must precede any attribute-derived ones in `ns`
        // (c14n reads this order), so it is emitted before the attribute walk below.
        attrs.clear();
        ns.clear();
        ns.extend(
            successors(self.nodes[id.get() as usize].first_ns, |&id| {
                self.nodes[id.get() as usize].next
            })
            .filter_map(|n| {
                if let NodeData::Namespace { prefix, uri } = &self.nodes[n.get() as usize].data {
                    Some(SinkNs {
                        prefix: prefix.map(|p| self.interner.resolve(p)),
                        uri: self.interner.resolve(*uri),
                    })
                } else {
                    None
                }
            }),
        );
        let prefix = self
            .synthesize_namespace(expanded.namespace, lexical_prefix, true, scope, ns, |_| {
                false
            })
            .map_err(S::Error::from)?;
        // One walk of the attribute chain feeds both jobs: each attribute's lexical name is resolved
        // once into its `SinkAttr`, and the same resolved prefix drives synthesis of its namespace
        // declaration — no second traversal that re-resolves every name. Attribute synthesis follows
        // the element name's above, preserving declaration order.
        for a in successors(self.nodes[id.get() as usize].first_attr, |&id| {
            self.nodes[id.get() as usize].next
        }) {
            let q = self
                .storage_qname(a.get() as usize)
                .expect("attribute nodes always have a name");
            let aprefix = q.prefix.map(|p| self.interner.resolve(p));
            let namespace = self
                .storage_expanded_name(a.get() as usize)
                .and_then(|e| e.namespace);
            let emitted_prefix = if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For an attribute with neither expanded namespace nor lexical prefix, synthesize_namespace_for is called with uri=None, lexical_prefix=None, is_element=false")]
            namespace.is_none() && aprefix.is_none() {
                None
            } else {
                self.synthesize_namespace(namespace, aprefix, false, scope, ns, |used| {
                    prefix == Some(used) || attrs.iter().any(|attr| attr.prefix == Some(used))
                })
                .map_err(S::Error::from)?
            };
            attrs.push(SinkAttr {
                prefix: emitted_prefix,
                local: self.interner.resolve(q.local),
                value: self.text_value(
                    self.nodes[a.get() as usize]
                        .data
                        .text_id()
                        .expect("the attribute chain links only attribute nodes"),
                ),
            });
        }
        sink.start_element(prefix, local, attrs, ns)?;
        if let Some(origin) = self.entity_origins.get(id.get() as usize) {
            sink.event_origin(crate::model::EventOrigin::new(origin), NodeKind::Element);
        }
        let pushed = ns.len();
        scope.extend(ns.iter().map(|d| (d.prefix, d.uri)));
        Ok((prefix, local, pushed))
    }
}
