//! Built-in EXSLT extension modules, dispatched by namespace URI.
//!
//! The commonly used subset of EXSLT that does not create nodes.
//! This includes the `math`, `sets`, `strings`, `common`, and `dynamic` modules.
//! It omits functions that need a result-tree fragment, such as `str:tokenize`, or a wall clock, such as `date:date-time`.
//! The XSLT processor implements `exsl:node-set` itself.
//! Dispatch uses standard EXSLT namespace URIs. Any prefix that a stylesheet binds to those URIs works.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::f64::consts;

use crate::dom::NodeHandle;
use crate::float_math::Float;
use crate::xpath::{Arity, Value, string_to_number};

use crate::xslt::transform::Transform;

const MATH_NS: &str = "http://exslt.org/math";
const SETS_NS: &str = "http://exslt.org/sets";
const STRINGS_NS: &str = "http://exslt.org/strings";
const COMMON_NS: &str = "http://exslt.org/common";
const DYNAMIC_NS: &str = "http://exslt.org/dynamic";

pub(super) fn declarations(uri: &str) -> &'static [(&'static str, Arity)] {
    const ONE: Arity = Arity::Exactly(1);
    const TWO: Arity = Arity::Exactly(2);
    match uri {
        MATH_NS => &[
            ("abs", ONE),
            ("sqrt", ONE),
            ("power", TWO),
            ("log", ONE),
            ("exp", ONE),
            ("sin", ONE),
            ("cos", ONE),
            ("tan", ONE),
            ("asin", ONE),
            ("acos", ONE),
            ("atan", ONE),
            ("atan2", TWO),
            ("constant", TWO),
            ("min", ONE),
            ("max", ONE),
            ("highest", ONE),
            ("lowest", ONE),
        ],
        SETS_NS => &[
            ("difference", TWO),
            ("intersection", TWO),
            ("has-same-node", TWO),
            ("distinct", ONE),
            ("leading", TWO),
            ("trailing", TWO),
        ],
        STRINGS_NS => &
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "These two distinct EXSLT string declarations retain their own name/arity pairs when reversed. The only consumers register each name/callback together or perform name-membership tests; FixedFunctions derives its callbacks from that same registry order and every binding resolves by name. No public declaration-order API exists. Both registrations remain valid and allocate identical name data; membership cost differs by at most two constant-name comparisons.")]
            [("concat", ONE), ("padding", Arity::Between(1, 2))],
        COMMON_NS => &[("object-type", ONE)],
        DYNAMIC_NS => &[("evaluate", ONE)],
        _ => &[],
    }
}

/// The longest string `str:padding()` will build.
///
/// The requested length is an `XPath` number.
/// A stylesheet, or document data supplied through a variable, can request `str:padding(1e18)` and cause an unbounded allocation.
/// Padding aligns output columns, so a legitimate call asks for tens or hundreds of characters.
/// This limit is far above real use. Excessive requests return truncated results instead of aborting for lack of memory.
const MAX_PADDING_LEN: f64 = 1_000_000.0;

impl Transform<'_, '_> {
    /// Evaluate a built-in EXSLT function identified by its namespace `uri` and `local` name.
    /// Returns `None` when the `(uri, local)` pair is not a supported EXSLT function.
    pub(super) fn exslt_call(
        &self,
        uri: &str,
        local: &str,
        args: &[Value],
        _context: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
    ) -> crate::Result<Option<Value>> {
        Ok(match uri {
            MATH_NS => self.exslt_math(local, args)?,
            SETS_NS => self.exslt_sets(local, args)?,
            STRINGS_NS => self.exslt_strings(local, args)?,
            COMMON_NS => exslt_common(local, args),
            _ => None,
        })
    }

    fn exslt_math(&self, local: &str, args: &[Value]) -> crate::Result<Option<Value>> {
        let num = |i: usize| {
            args.get(i).map_or(Ok(f64::NAN), |v| {
                self.materialization.number(v, self.source())
            })
        };
        let node_numbers = |i: usize| -> crate::Result<Vec<f64>> {
            nodes_arg(args, i)
                .into_iter()
                .flatten()
                .map(|&n| {
                    Ok(string_to_number(
                        self.materialization
                            .node_string(crate::dom::NodeRef::new(self.source(), n))?,
                    ))
                })
                .collect()
        };
        let value = match local {
            "abs" => num(0)?.abs(),
            "sqrt" => Float::sqrt(num(0)?),
            "power" => Float::powf(num(0)?, num(1)?),
            "log" => Float::ln(num(0)?),
            "exp" => Float::exp(num(0)?),
            "sin" => Float::sin(num(0)?),
            "cos" => Float::cos(num(0)?),
            "tan" => Float::tan(num(0)?),
            "asin" => Float::asin(num(0)?),
            "acos" => Float::acos(num(0)?),
            "atan" => Float::atan(num(0)?),
            "atan2" => Float::atan2(num(0)?, num(1)?),
            "constant" => {
                let name = args.first().map_or(Ok(String::new()), |value| {
                    self.materialization.string_value(value, self.source())
                })?;
                math_constant(&name, num(1)?)
            }
            "min" => fold_numbers(&node_numbers(0)?, f64::INFINITY, f64::min),
            "max" => fold_numbers(&node_numbers(0)?, f64::NEG_INFINITY, f64::max),
            "highest" => return Ok(Some(Value::Nodes(self.extreme_nodes(args, true)?))),
            "lowest" => return Ok(Some(Value::Nodes(self.extreme_nodes(args, false)?))),
            _ => return Ok(None),
        };
        Ok(Some(Value::Num(value)))
    }

    /// The nodes of `args[0]` whose numeric value equals the set's maximum (`highest`) or minimum
    /// (`lowest`), in document order. This is the `math:highest`/`math:lowest` node-set result.
    fn extreme_nodes(&self, args: &[Value], highest: bool) -> crate::Result<Vec<NodeHandle>> {
        let Some(nodes) = nodes_arg(args, 0) else {
            return Ok(Vec::new());
        };
        let mut best = if highest {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
        for &n in nodes {
            let v = string_to_number(
                self.materialization
                    .node_string(crate::dom::NodeRef::new(self.source(), n))?,
            );
            if v.is_nan() {
                return Ok(Vec::new());
            }
            if (highest &&
                // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Replacing best by an equal numeric value leaves the second-pass equality selection unchanged, including signed zero.")]
                v > best)
                || (!highest &&
                // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Replacing best by an equal numeric value leaves the second-pass equality selection unchanged, including signed zero.")]
                v < best)
            {
                best = v;
            }
        }
        let mut picked = Vec::new();
        for &n in nodes {
            #[expect(
                clippy::float_cmp,
                reason = "selecting the nodes equal to the exact extreme"
            )]
            let hit = string_to_number(
                self.materialization
                    .node_string(crate::dom::NodeRef::new(self.source(), n))?,
            ) == best;
            if hit {
                picked.push(n);
            }
        }
        Ok(self.source().in_document_order(picked))
    }

    fn exslt_sets(&self, local: &str, args: &[Value]) -> crate::Result<Option<Value>> {
        let a = nodes_arg(args, 0).unwrap_or(&[]);
        let b = nodes_arg(args, 1).unwrap_or(&[]);
        let b_set: BTreeSet<NodeHandle> = b.iter().copied().collect();
        Ok(match local {
            "difference" => Some(Value::Nodes(
                self.source()
                    .in_document_order(a.iter().copied().filter(|n| !b_set.contains(n))),
            )),
            "intersection" => Some(Value::Nodes(
                self.source()
                    .in_document_order(a.iter().copied().filter(|n| b_set.contains(n))),
            )),
            "has-same-node" => Some(Value::Bool(a.iter().any(|n| b_set.contains(n)))),
            "distinct" => {
                let ordered = self.source().in_document_order(a.iter().copied());
                let mut seen: BTreeSet<String> = BTreeSet::new();
                let mut out = Vec::new();
                for n in ordered {
                    if seen.insert(
                        self.materialization
                            .node_string(crate::dom::NodeRef::new(self.source(), n))?,
                    ) {
                        out.push(n);
                    }
                }
                Some(Value::Nodes(out))
            }
            "leading" | "trailing" => {
                let ordered = self.source().in_document_order(a.iter().copied());
                let boundary = self.source().in_document_order(b.iter().copied());
                Some(Value::Nodes(match boundary.first() {
                    None => ordered,
                    Some(first) => match ordered.iter().position(|n| n == first) {
                        Some(k) if local == "leading" => ordered[..k].to_vec(),
                        Some(k) => ordered[k + 1..].to_vec(),
                        None => Vec::new(),
                    },
                }))
            }
            _ => None,
        })
    }

    fn exslt_strings(&self, local: &str, args: &[Value]) -> crate::Result<Option<Value>> {
        Ok(match local {
            "concat" => {
                let mut s = String::new();
                for &n in nodes_arg(args, 0).unwrap_or(&[]) {
                    let value = self
                        .materialization
                        .node_string(crate::dom::NodeRef::new(self.source(), n))?;
                    self.materialization.push_str(&mut s, &value)?;
                }
                Some(Value::Str(s))
            }
            "padding" => {
                let length = args.first().map_or(Ok(0.0), |value| {
                    self.materialization.number(value, self.source())
                })?;
                #[expect(
                    clippy::cast_sign_loss,
                    clippy::cast_possible_truncation,
                    reason = "guarded finite, > 0 and below MAX_PADDING_LEN"
                )]
                let length = if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "For finite nonpositive lengths the float-to-usize cast saturates to zero, matching the false branch; finiteness still excludes NaN and infinities.")]
                length.is_finite() &&
                    // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "A zero padding length casts to zero in the true branch and is zero in the false branch.")]
                    length > 0.0
                {
                    length.min(MAX_PADDING_LEN) as usize
                } else {
                    0
                };
                let pad = match args.get(1) {
                    Some(v) => self.materialization.string_value(v, self.source())?,
                    None => String::from(
                        // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "The immediately following empty-pad normalization replaces an empty default with the same single space before any budget charge.")]
                        " ",
                    ),
                };
                let pad = if pad.is_empty() {
                    String::from(" ")
                } else {
                    pad
                };
                let bytes_per_cycle = pad.len();
                let chars_per_cycle = pad.chars().count();
                let byte_len = (length / chars_per_cycle)
                    .saturating_mul(bytes_per_cycle)
                    .saturating_add(
                        pad.chars()
                            .take(length % chars_per_cycle)
                            .map(char::len_utf8)
                            .sum::<usize>(),
                    );
                self.materialization.charge(byte_len)?;
                Some(Value::Str(pad.chars().cycle().take(length).collect()))
            }
            _ => None,
        })
    }
}

fn nodes_arg(args: &[Value], i: usize) -> Option<&[NodeHandle]> {
    match args.get(i)? {
        Value::Nodes(v) => Some(v),
        _ => None,
    }
}

fn exslt_common(local: &str, args: &[Value]) -> Option<Value> {
    if local != "object-type" {
        return None;
    }
    let kind = match
        // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "The supported EXSLT object-type declaration has Arity::Exactly(1), enforced before dispatch. Its argument slice therefore contains exactly one value: first and last are identical, and first cannot be None. The selected alternative cannot change any accepted call.")]

        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The supported EXSLT object-type declaration has Arity::Exactly(1), enforced before dispatch. Its argument slice therefore contains exactly one value: first and last are identical, and first cannot be None. The selected alternative cannot change any accepted call.")]
        args.first()? {
        Value::Nodes(_) => "node-set",
        Value::Bool(_) => "boolean",
        Value::Num(_) => "number",
        Value::Str(_) => "string",
        // EXSLT: a result-tree fragment reports as "RTF".
        Value::Rtf(..) => "RTF",
        // EXSLT object-type predates XPath 2.0 sequences; report a sequence as an RTF-like external.
        Value::Seq(_) => "external",
    };
    Some(Value::Str(kind.to_string()))
}

fn fold_numbers(nums: &[f64], empty: f64, f: fn(f64, f64) -> f64) -> f64 {
    if nums.is_empty() || nums.iter().any(|n| n.is_nan()) {
        return
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected early-return value is a quiet NaN. Adding or subtracting the finite value 1 leaves it NaN; these paths represent an empty input or a NaN member and never produce a finite result.")]

            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The selected early-return value is a quiet NaN. Adding or subtracting the finite value 1 leaves it NaN; these paths represent an empty input or a NaN member and never produce a finite result.")]
            f64::NAN;
    }
    nums.iter().copied().fold(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Both callers of fold_numbers pass an infinite identity: +infinity for min and -infinity for max. Adding/subtracting finite 1 leaves that same signed infinity. The empty/NaN early return and every accumulation step are unchanged.")]

        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Both callers of fold_numbers pass an infinite identity: +infinity for min and -infinity for max. Adding/subtracting finite 1 leaves that same signed infinity. The empty/NaN early return and every accumulation step are unchanged.")]
        empty, f,
    )
}

/// EXSLT `math:constant`.
///
/// `SQRRT2` is the required spelling. The EXSLT specification contains that typo.
/// libxslt implements the misspelling without a `SQRT2` alias.
/// Accepting `SQRT2` here, or changing this arm, differs from every other EXSLT implementation and silently changes which stylesheets work.
/// An unknown name yields `NaN`. libxslt also returns this for `SQRT2`.
fn math_constant(name: &str, precision: f64) -> f64 {
    let value = match name {
        "PI" => consts::PI,
        "E" => consts::E,
        "SQRRT2" => consts::SQRT_2,
        "LN2" => consts::LN_2,
        "LN10" => consts::LN_10,
        "LOG2E" => consts::LOG2_E,
        "SQRT1_2" => consts::FRAC_1_SQRT_2,
        _ => {
            return
            // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Adding or subtracting one from NaN remains NaN; unknown constants have no numeric value.")]
            f64::NAN;
        }
    };
    // `precision` is the number of significant decimal digits requested.
    if
    // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "At precision 17 all seven constants scale to an already-integral f64 by exact 10^16 or 10^17; multiplication error divided by scale is below half the original ulp, so rounding/division returns the identical original constant.")]
    precision
        >= f64::from(
            f64::DIGITS +
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Raising the cutoff from 17 to 18 only admits truncated precision 17; all seven scaled constants are integral and round-trip identically because scaled multiplication error is below half the original ulp.")]
        2,
        )
    {
        return value;
    }
    if
    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Positive infinity already returned above; NaN and negative infinity fail precision >= 1.")]
    precision.is_finite() && precision >= 1.0 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "precision is a small integer"
        )]
        let p = precision as i32;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "log10 of a finite constant is small"
        )]
        let exp = Float::floor(Float::log10(value.abs())) as i32;
        let scale = Float::powi(
            // #[gamma::skip(literal.float_negate, tag = "equivalent", reason = "The only changed value is the powi base 10 to -10 with an integer exponent. Its scale has the same magnitude and possibly opposite sign. round is odd (ties away from zero), so round(value*(-scale))/(-scale) equals round(value*scale)/scale for all seven finite constants and admitted precision values; bypassed precision branches are unchanged.")]
            10.0,
            (p - 1) - exp,
        );
        Float::round(value * scale) / scale
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::{exslt_common, math_constant};
    use core::f64::consts;

    #[test]
    fn dec10_common_namespace_does_not_dispatch_unknown_names_as_object_type() {
        assert_eq!(
            exslt_common("unknown", &[crate::xpath::Value::Num(7.0)]),
            None
        );
    }

    #[test]
    fn stopped_campaign_constant_precision_preserves_full_precision_and_decimal_rounding() {
        for (name, value) in [
            ("PI", consts::PI),
            ("E", consts::E),
            ("SQRRT2", consts::SQRT_2),
            ("LN2", consts::LN_2),
            ("LN10", consts::LN_10),
            ("LOG2E", consts::LOG2_E),
            ("SQRT1_2", consts::FRAC_1_SQRT_2),
        ] {
            for precision in [17.0, 18.0, 19.0, 20.0, 23.0, 29.0, 30.0] {
                assert_eq!(
                    math_constant(name, precision).to_bits(),
                    value.to_bits(),
                    "{name}/{precision}"
                );
            }
        }
        assert_eq!(math_constant("LOG2E", 16.0), 1.442_695_040_888_964);
        assert_eq!(math_constant("LN2", 2.0), 0.69);
        assert_eq!(math_constant("PI", 2.0), 3.1);
    }
    use crate::dom::Document;
    use crate::xpath::Value;
    use alloc::vec;

    #[test]
    #[expect(
        clippy::approx_constant,
        reason = "exact constants and requested decimal rounding"
    )]
    fn constant_large_precision_retains_the_finite_constant() {
        for precision in [309.0, 400.0, f64::MAX, f64::INFINITY] {
            assert_eq!(math_constant("PI", precision), consts::PI);
            assert_eq!(math_constant("LN2", precision), consts::LN_2);
        }
        assert_eq!(math_constant("PI", 3.0), 3.14);
        assert_eq!(math_constant("PI", 15.0), 3.141_592_653_589_79);
        assert!(math_constant("unknown", 400.0).is_nan());
    }

    #[test]
    fn common_unknown_function_is_not_handled() {
        assert!(exslt_common("unknown", &[]).is_none());
    }

    #[test]
    fn common_object_type_reports_rtf_and_external_sequences() {
        assert_eq!(
            exslt_common("object-type", &[Value::Rtf("tree".into(), None)])
                .expect("object-type handles RTF")
                .into_string(&Document::new().expect("document identity")),
            "RTF"
        );
        assert_eq!(
            exslt_common("object-type", &[Value::Seq(vec![Value::Str("x".into())])])
                .expect("object-type handles sequences")
                .into_string(&Document::new().expect("document identity")),
            "external"
        );
    }
}

#[cfg(test)]
mod exslt_mutation_tests {
    use core::f64::consts;

    use super::math_constant;

    #[test]
    fn math_constant_returns_each_named_constant() {
        let approx = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(approx(math_constant("PI", 15.0), consts::PI));
        assert!(approx(math_constant("E", 15.0), consts::E));
        // Not a typo — see `math_constant`. The correctly spelled `SQRT2` must *not* be accepted,
        // because libxslt does not accept it either.
        assert!(approx(math_constant("SQRRT2", 15.0), consts::SQRT_2));
        assert!(math_constant("SQRT2", 15.0).is_nan());
        assert!(approx(math_constant("LN2", 15.0), consts::LN_2));
        assert!(approx(math_constant("LN10", 15.0), consts::LN_10));
        assert!(approx(math_constant("LOG2E", 15.0), consts::LOG2_E));
        assert!(approx(
            math_constant("SQRT1_2", 15.0),
            consts::FRAC_1_SQRT_2
        ));
        assert!(math_constant("NOPE", 15.0).is_nan());
    }

    #[test]
    #[expect(
        clippy::approx_constant,
        reason = "asserting the value rounds to 3.14 (3 sig figs), not to PI itself"
    )]
    fn math_constant_rounds_to_requested_significant_digits() {
        // LN2 = 0.693147..., whose decimal exponent is -1, so the `(p-1) - exp` scale exponent is
        // load-bearing: 3 significant digits must yield 0.693, not 0.7.
        assert!((math_constant("LN2", 3.0) - 0.693).abs() < 1e-6);
        assert!((math_constant("PI", 3.0) - 3.14).abs() < 1e-6);
    }

    #[test]
    fn math_constant_one_digit_precision_is_rounded() {
        assert_eq!(math_constant("PI", 1.0).to_bits(), 3.0_f64.to_bits());
    }
}
