use crate::Result;
use crate::xpath::MaterializationBudget;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub(super) struct NumberFormat {
    prefix: String,
    suffix: String,
    tokens: Vec<String>,
    separators: Vec<String>,
}

fn charge_budget(
    budget: &MaterializationBudget,
    work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
    bytes: usize,
) -> Result<()> {
    if let Some(meter) = work_meter {
        meter(u64::try_from(bytes).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on supported 32-bit and 64-bit targets, so this failed-conversion fallback is unreachable.")]
            u64::MAX,
        ))?;
    }
    budget.charge(bytes)
}

impl NumberFormat {
    pub(super) fn new_budgeted(
        format: &str,
        budget: &MaterializationBudget,
        work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
    ) -> Result<Self> {
        charge_budget(budget, work_meter, format.len().saturating_mul(2))?;
        Ok(Self::new(format))
    }

    pub(super) fn new(format: &str) -> Self {
        let mut groups: Vec<(bool, String)> = Vec::new();
        for ch in format.chars() {
            let token = ch.is_alphanumeric();
            match groups.last_mut() {
                Some(last) if last.0 == token => last.1.push(ch),
                _ => groups.push((token, ch.to_string())),
            }
        }
        let mut start = 0;
        let mut end = groups.len();
        let prefix = if groups.first().is_some_and(|group| !group.0) {
            start = 1;
            groups[0].1.clone()
        } else {
            String::new()
        };
        let suffix = if end > start && !groups[end - 1].0 {
            end -= 1;
            groups[end].1.clone()
        } else if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "If end is one and start is zero the only group is a token, so prefix is empty and cloning it equals the empty fallback.")]
        start == 1 && end == 1 {
            prefix.clone()
        } else {
            String::new()
        };
        let mut tokens = Vec::new();
        let mut separators = Vec::new();
        for (token, text) in groups.drain(start..end) {
            if token {
                tokens.push(text);
            } else {
                separators.push(text);
            }
        }
        if tokens.is_empty() {
            tokens.push(
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Only numeric renderers consume this fallback: token 1 has no padding beyond the existing digits, while empty and xyzzy both render the same decimal value.")]
                "1".to_string(),
            );
        }
        Self {
            prefix,
            suffix,
            tokens,
            separators,
        }
    }

    #[cfg(test)]
    pub(super) fn render<T>(&self, values: &[T], render: impl Fn(&T, &str) -> String) -> String {
        if values.is_empty() {
            return String::new();
        }
        let mut out = self.prefix.clone();
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                out.push_str(
                    self.separators
                        .get(index - 1)
                        .or_else(|| self.separators.last())
                        .map_or(".", String::as_str),
                );
            }
            let token = &self.tokens[index.min(self.tokens.len() - 1)];
            out.push_str(&render(value, token));
        }
        out.push_str(&self.suffix);
        out
    }

    pub(super) fn try_render<T>(
        &self,
        values: &[T],
        budget: &MaterializationBudget,
        work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
        render: impl Fn(&T, &str, &mut String) -> Result<()>,
    ) -> Result<String> {
        if values.is_empty() {
            return Ok(String::new());
        }
        // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        charge_budget(budget, work_meter, self.prefix.len())?;
        let mut out = self.prefix.clone();
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                let separator = self
                    .separators
                    // #[gamma::skip(arith.sub_to_add, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    .get(index - 1)
                    .or_else(|| self.separators.last())
                    .map_or(".", String::as_str);
                charge_budget(budget, work_meter, separator.len())?;
                out.push_str(separator);
            }
            let token = &self.tokens[index.min(self.tokens.len() - 1)];
            render(value, token, &mut out)?;
        }
        charge_budget(budget, work_meter, self.suffix.len())?;
        out.push_str(&self.suffix);
        Ok(out)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::{NumberFormat, charge_budget};
    use crate::xpath::MaterializationBudget;
    use crate::{Error, Position, Result};
    use alloc::string::ToString;
    use core::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn charge_budget_and_new_budgeted_enforce_exact_work_and_materialization_charges() {
        let charged = AtomicU64::new(0);
        let meter = |units: u64| -> Result<()> {
            charged.fetch_add(units, Ordering::Relaxed);
            Ok(())
        };
        let exact = MaterializationBudget::new(4);
        charge_budget(&exact, Some(&meter), 4).unwrap();
        assert_eq!(charged.load(Ordering::Relaxed), 4);
        charge_budget(&exact, None, 1).unwrap_err();

        let failing_meter = |_units: u64| -> Result<()> {
            Err(Error::resource_limit(Position::START).with_context("meter-stop"))
        };
        assert_eq!(
            charge_budget(&MaterializationBudget::new(10), Some(&failing_meter), 2)
                .unwrap_err()
                .context(),
            Some("meter-stop")
        );

        // "1.1" has length 3, so new_budgeted charges 3 * 2 = 6 bytes and work units.
        charged.store(0, Ordering::Relaxed);
        let _plan = NumberFormat::new_budgeted("1.1", &MaterializationBudget::new(6), Some(&meter))
            .unwrap();
        assert_eq!(charged.load(Ordering::Relaxed), 6);
        NumberFormat::new_budgeted("1.1", &MaterializationBudget::new(5), None)
            .err()
            .expect("budget of 5 must reject 6-byte format plan");
    }

    #[test]
    fn try_render_selects_positional_separators_and_propagates_separator_budget_errors() {
        let format = NumberFormat::new("1-1:1");
        let charged = AtomicU64::new(0);
        let meter = |units: u64| -> Result<()> {
            charged.fetch_add(units, Ordering::Relaxed);
            Ok(())
        };
        let rendered = format
            .try_render(
                &[1, 2, 3],
                &MaterializationBudget::new(100),
                Some(&meter),
                |value, _token, out| {
                    out.push_str(&value.to_string());
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(rendered, "1-2:3");
        // Prefix (0) + "-" (1) + ":" (1) + suffix (0) = 2 work units.
        assert_eq!(charged.load(Ordering::Relaxed), 2);

        let wide_sep = NumberFormat::new("1--1");
        let err = wide_sep
            .try_render(
                &[1, 2],
                &MaterializationBudget::new(1),
                None,
                |value, _token, out| {
                    out.push_str(&value.to_string());
                    Ok(())
                },
            )
            .unwrap_err();
        assert_eq!(err.context(), Some("XPath materialization budget exceeded"));
    }
}
