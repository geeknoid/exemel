use super::Transform;
use crate::Result;
use crate::dom::NodeHandle;
use crate::xslt::vars::Vars;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem;

/// One segment of a parsed attribute value template.
#[derive(Debug)]
pub(crate) enum AvtSegment {
    /// Literal text emitted unchanged.
    Literal(String),
    /// An embedded `XPath` expression (from `{ ... }`) evaluated and coerced to a string.
    Expr { source: String, slot: Option<usize> },
}

impl Transform<'_, '_> {
    pub(super) async fn expand_avt(
        &mut self,
        s: &str,
        node: NodeHandle,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<String> {
        if !s.contains('{') && !s.contains('}') {
            self.materialization.charge(s.len())?;
            return Ok(s.to_string());
        }
        let sheet = self.sheet;
        let dynamic;
        let segments = if let Some(segments) = sheet.prepared.avts.get(s) {
            segments.as_ref()
        } else {
            dynamic = self.avt_of(s);
            dynamic.as_ref()
        };
        self.expand_avt_segments(segments, node, vars, owner).await
    }

    /// Expand the parsed segments of an attribute value template.
    pub(super) async fn expand_avt_segments(
        &mut self,
        segments: &[AvtSegment],
        node: NodeHandle,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<String> {
        if let [AvtSegment::Expr { source, slot }] = segments {
            let value = self
                .avt_expression(source, *slot, node, vars, owner)
                .await?;
            // The charge for copying the value into an empty result.
            self.materialization.charge(value.len())?;
            return Ok(value);
        }
        let mut out = String::new();
        for seg in segments {
            match seg {
                AvtSegment::Literal(lit) => self.materialization.push_str(&mut out, lit)?,
                AvtSegment::Expr { source, slot } => {
                    let value = self
                        .avt_expression(source, *slot, node, vars, owner)
                        .await?;
                    self.materialization.push_str(&mut out, &value)?;
                }
            }
        }
        Ok(out)
    }

    async fn avt_expression(
        &mut self,
        source: &str,
        slot: Option<usize>,
        node: NodeHandle,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<String> {
        if let Some(slot) = slot {
            let xp = self.compiled_slot(slot, source.trim_ascii())?;
            let value = self.eval_compiled_basic(node, &xp, vars, owner).await?;
            self.materialization.consume_string(value, self.source())
        } else {
            self.eval_string(node, source, vars, owner).await
        }
    }

    /// Return the cached parsed segments of runtime attribute value template `s`, parsing on
    /// first use. Prepared templates are looked up by the caller.
    pub(super) fn avt_of(&self, s: &str) -> Arc<[AvtSegment]> {
        if let Some(segs) = self.avt_cache.borrow().get(s) {
            return Arc::clone(segs);
        }
        let segs: Arc<[AvtSegment]> = parse_avt(s).into();
        self.avt_cache
            .borrow_mut()
            .insert(s.to_string(), Arc::clone(&segs));
        segs
    }
}

/// Parse an attribute value template (AVT) into literal and expression segments.
/// The parser processes each distinct AVT string once and caches the result.
/// `{{`/`}}` are literal braces. `{ ... }` delimits an expression, with braces inside quoted strings ignored.
/// This follows the escaping rules of the XSLT AVT grammar.
pub(in crate::xslt) fn parse_avt(s: &str) -> Vec<AvtSegment> {
    let mut segments = Vec::new();
    let mut lit = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    lit.push('{');
                } else {
                    let mut expr = String::new();
                    let mut quote: Option<char> = None;
                    for ec in chars.by_ref() {
                        if let Some(q) = quote {
                            expr.push(ec);
                            if ec == q {
                                quote =
                                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The default Option<char> is exactly None.")]
                                    None;
                            }
                        } else if ec == '}' {
                            break;
                        } else {
                            if ec == '\'' || ec == '"' {
                                quote = Some(ec);
                            }
                            expr.push(ec);
                        }
                    }
                    if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "An extra empty literal segment emits no bytes and charges zero; both the single-expression and general expansion paths charge the same expression value length.")]
                    !lit.is_empty() {
                        segments.push(AvtSegment::Literal(mem::take(&mut lit)));
                    }
                    segments.push(AvtSegment::Expr {
                        source: expr,
                        slot: None,
                    });
                }
            }
            '}' => {
                if chars.peek() == Some(&'}') {
                    chars.next();
                }
                lit.push('}');
            }
            other => lit.push(other),
        }
    }
    if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "An extra empty final literal segment emits no bytes and charges zero; both expansion paths charge the same expression value length.")]
    !lit.is_empty() {
        segments.push(AvtSegment::Literal(lit));
    }
    segments
}

#[cfg(test)]
mod tests {
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::MaterializationBudget;
    use crate::xslt::TransformationOptions;
    use crate::xslt::document_exchange::SharedExchange;
    use crate::xslt::transform::Workspace;
    use crate::xslt::vars::Vars;
    use alloc::collections::BTreeMap;
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};

    fn poll_ready<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(output) => Some(output),
            Poll::Pending => None,
        }
        .expect("test future must resolve synchronously")
    }

    #[test]
    fn expand_avt_charges_exact_literal_byte_length() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"/></xsl:stylesheet>"#,
        )
        .expect("valid stylesheet");
        let source = Document::parse(StringEventReader::from_str("<r/>")).expect("valid xml");
        let root = source.root_handle().as_node();
        let mut tx = poll_ready(sheet.prepare_transform(
            Workspace::Owned(source),
            &TransformationOptions::new(),
            BTreeMap::new(),
            SharedExchange::default(),
        ))
        .expect("prepare transform");
        let vars = Vars::new();

        tx.materialization = MaterializationBudget::new(5);
        assert_eq!(
            poll_ready(tx.expand_avt("plain", root, &vars, None)).expect("exact budget admits"),
            "plain"
        );
        assert_eq!(tx.materialization.remaining(), 0);

        tx.materialization = MaterializationBudget::new(4);
        assert_eq!(
            poll_ready(tx.expand_avt("plain", root, &vars, None))
                .expect_err("short budget rejects")
                .context(),
            Some("XPath materialization budget exceeded")
        );
    }
}
