use super::ast::Expr;
use super::bound_xpath::BoundXPath;
use super::{FunctionRegistry, XPath};
use crate::Result;
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::sync::Arc;
use alloc::vec;

/// Unbound stylesheet syntax. Pure expressions share their tree across executions.
#[derive(Debug)]
pub(crate) struct PreparedXPath {
    pub(super) xpath: Arc<XPath>,
    pub(super) functions: Box<[Box<str>]>,
}

impl PreparedXPath {
    #[cfg(feature = "xslt")]
    pub(crate) fn is_literal(&self) -> bool {
        matches!(self.xpath.expr.as_ref(), Expr::Literal(_) | Expr::Number(_))
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn is_bare_call(&self) -> bool {
        matches!(self.xpath.expr.as_ref(), Expr::Func(_, arguments) if arguments.is_empty())
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn literal_value(
        &self,
        budget: &super::MaterializationBudget,
    ) -> Result<Option<super::Value>> {
        match self.xpath.expr.as_ref() {
            Expr::Literal(text) => {
                let _depth = budget.enter_evaluation()?;
                budget.charge_work(1)?;
                Ok(Some(super::Value::Str(budget.copy_string(text)?)))
            }
            Expr::Number(number) => {
                let _depth = budget.enter_evaluation()?;
                budget.charge_work(1)?;
                Ok(Some(super::Value::Num(*number)))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn compile(source: &str) -> Result<Self> {
        let mut xpath = XPath::compile(source)?;
        // Stylesheet registries bind unprefixed names only to the XSLT built-ins, which keep their
        // built-in value types, so built-in calls stay mergeable through every later binding.
        super::optimize::merge_bound_predicates(Arc::make_mut(&mut xpath.expr));
        let mut functions = BTreeSet::new();
        visit_functions(&xpath.expr, |name, _| {
            functions.insert(Box::from(name));
        });
        #[cfg(feature = "xslt")]
        let xpath = {
            let mut xpath = xpath;
            xpath.variable_use = Some(Arc::new(super::VariableUse {
                references: super::resumable::variable_references(&xpath.expr).into_boxed_slice(),
                read_all: !functions.is_empty(),
            }));
            xpath
        };
        Ok(Self {
            xpath: Arc::new(xpath),
            functions: functions.into_iter().collect(),
        })
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn literal_arguments(
        &self,
        function: &str,
        skip: usize,
    ) -> vec::Vec<vec::Vec<&str>> {
        let mut calls = vec::Vec::new();
        visit_functions(&self.xpath.expr, |name, args| {
            if name == function && args.len() > skip {
                let literals: Option<vec::Vec<_>> = args[skip..]
                    .iter()
                    .map(|arg| match arg {
                        Expr::Literal(value) => Some(&**value),
                        _ => None,
                    })
                    .collect();
                if let Some(literals) = literals {
                    calls.push(literals);
                }
            }
        });
        calls
    }

    pub(crate) fn bind<S: ?Sized>(
        &self,
        registry: &Arc<FunctionRegistry<S>>,
    ) -> Result<BoundXPath<S>> {
        super::bound_xpath::bind_prepared(self, registry)
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn prepare_binding<S: ?Sized>(
        &self,
        registry: &Arc<FunctionRegistry<S>>,
    ) -> Result<super::PreparedBinding> {
        let bound = self.bind(registry)?;
        Ok(super::PreparedBinding {
            xpath: bound.xpath,
            contains_call: bound.contains_call,
        })
    }
}

fn visit_functions<'a>(expr: &'a Expr, mut visit: impl FnMut(&'a str, &'a [Expr])) {
    let mut pending = vec![expr];
    while let Some(expr) = pending.pop() {
        match expr {
            Expr::Func(name, args) => {
                visit(name, args);
                pending.extend(args);
            }

            Expr::Binary(_, a, b)
            | Expr::Union(a, b)
            | Expr::SimpleMap(a, b)
            | Expr::Range(a, b)
            | Expr::For {
                seq: a, body: b, ..
            }
            | Expr::Quantified {
                seq: a, test: b, ..
            } => pending.extend([&**a, &**b]),
            Expr::Neg(inner) | Expr::TypeOp { expr: inner, .. } => pending.push(inner),
            Expr::If(a, b, c) => pending.extend([&**a, &**b, &**c]),
            Expr::Sequence(args) | Expr::BoundFunc(_, _, args) => pending.extend(args),
            Expr::Path { steps, .. } => {
                for step in steps {
                    pending.extend(&step.predicates);
                }
            }
            Expr::Filter {
                primary,
                predicates,
                steps,
            } => {
                pending.push(primary);
                pending.extend(predicates);
                for step in steps {
                    pending.extend(&step.predicates);
                }
            }
            Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{Arity, Context, Value};
    #[cfg(feature = "xslt")]
    use alloc::string::String;
    use alloc::vec::Vec;

    #[cfg(feature = "xslt")]
    #[test]
    fn dec10_literal_strings_obey_depth_and_exact_shared_work_before_copying() {
        use crate::xpath::MaterializationBudget;
        let literal = PreparedXPath::compile("''").unwrap();
        assert_eq!(
            literal
                .literal_value(&MaterializationBudget::new(0).with_evaluation_depth_limit(0))
                .unwrap_err()
                .context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        let exhausted = MaterializationBudget::new(0)
            .with_operation_work_budget(Arc::new(crate::U64Cell::new(0)), "literal string work");
        assert_eq!(
            literal.literal_value(&exhausted).unwrap_err().context(),
            Some("literal string work")
        );
        let exact = MaterializationBudget::new(0)
            .with_operation_work_budget(Arc::new(crate::U64Cell::new(1)), "literal string work");
        assert_eq!(
            literal.literal_value(&exact).unwrap(),
            Some(Value::Str(String::new()))
        );
        assert_eq!(
            exact.charge_work(1).unwrap_err().context(),
            Some("literal string work")
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_literal_call_plans_preserve_the_expression_walk_order() {
        for (source, expected) in [
            (
                "app:f('left') + app:f('right')",
                vec![vec!["right"], vec!["left"]],
            ),
            (
                "if (app:f('condition')) then app:f('yes') else app:f('no')",
                vec![vec!["no"], vec!["yes"], vec!["condition"]],
            ),
        ] {
            let prepared = PreparedXPath::compile(source).unwrap();
            assert_eq!(prepared.literal_arguments("app:f", 0), expected);
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_literal_numbers_charge_one_work_unit_and_propagate_limits() {
        use crate::xpath::MaterializationBudget;
        let literal = PreparedXPath::compile("2").unwrap();
        let error = literal
            .literal_value(&MaterializationBudget::new(0).with_evaluation_depth_limit(0))
            .unwrap_err();
        assert_eq!(
            error.context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        for allowance in [0, 1] {
            let work = Arc::new(crate::U64Cell::new(allowance));
            let budget = MaterializationBudget::new(0)
                .with_operation_work_budget(Arc::clone(&work), "literal work exhausted");
            let value = literal.literal_value(&budget);
            if allowance == 0 {
                assert_eq!(value.unwrap_err().context(), Some("literal work exhausted"));
            } else {
                assert_eq!(value.unwrap(), Some(Value::Num(2.0)));
                assert_eq!(work.get(), 0);
            }
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_literal_argument_plans_exclude_other_names_and_missing_suffixes() {
        let prepared =
            PreparedXPath::compile("if (p:fmt('A', '1')) then p:fmt('B') else q:fmt('C', '2')")
                .unwrap();
        assert_eq!(prepared.literal_arguments("p:fmt", 1), vec![vec!["1"]]);
        assert_eq!(
            prepared.literal_arguments("p:fmt", 2),
            Vec::<Vec<&str>>::new()
        );
        assert_eq!(
            prepared.literal_arguments("missing", 0),
            Vec::<Vec<&str>>::new()
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_prepared_builtins_merge_boolean_predicates_after_binding_is_final() {
        let prepared = PreparedXPath::compile("$nodes[true()][false()]").unwrap();
        assert!(matches!(
            prepared.xpath.expr.as_ref(),
            Expr::Filter { predicates, .. } if matches!(
                predicates.as_slice(),
                [Expr::Binary(crate::xpath::ast::BinOp::And, _, _)]
            )
        ));
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn literal_value_reads_only_a_literal_expression() {
        let budget = crate::xpath::MaterializationBudget::default();
        let value = |source| {
            PreparedXPath::compile(source)
                .unwrap()
                .literal_value(&budget)
                .unwrap()
        };
        assert_eq!(value("'text'"), Some(Value::Str("text".into())));
        assert_eq!(value("2"), Some(Value::Num(2.0)));
        assert_eq!(value("$v"), None);
    }

    #[test]
    fn pure_syntax_is_shared_without_copying_or_rebinding() {
        let prepared = PreparedXPath::compile("concat(string(3), 'x')").unwrap();
        let registry = Arc::new(FunctionRegistry::<()>::new());
        let first = prepared.bind(&registry).unwrap();
        let second = prepared.bind(&registry).unwrap();
        assert!(Arc::ptr_eq(&prepared.xpath, &first.xpath));
        assert!(Arc::ptr_eq(&first.xpath, &second.xpath));
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        assert_eq!(
            first
                .evaluate_string(doc.root().as_node(), &Context::new(), &())
                .unwrap(),
            "3x"
        );
    }

    #[test]
    fn bindings_remain_specific_to_the_registry_and_validate_arity() {
        let prepared = PreparedXPath::compile("app:value(2)").unwrap();
        let first = Arc::new(
            FunctionRegistry::<()>::new()
                .register("app:value", Arity::Exactly(1), |(), args, _| {
                    Ok(args[0].clone())
                })
                .unwrap(),
        );
        let second = Arc::new(
            FunctionRegistry::<()>::new()
                .register("app:other", Arity::Exactly(0), |(), _, _| {
                    Ok(Value::Num(99.0))
                })
                .unwrap()
                .register("app:value", Arity::Exactly(1), |(), _, _| {
                    Ok(Value::Num(7.0))
                })
                .unwrap(),
        );
        let wrong_arity = Arc::new(
            FunctionRegistry::<()>::new()
                .register("app:value", Arity::Exactly(0), |(), _, _| {
                    Ok(Value::Num(99.0))
                })
                .unwrap(),
        );
        prepared.bind(&wrong_arity).unwrap_err();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        for (registry, expected) in [(&first, 2.0), (&second, 7.0), (&first, 2.0)] {
            let bound = prepared.bind(registry).unwrap();
            assert!(!Arc::ptr_eq(&prepared.xpath, &bound.xpath));
            assert_eq!(
                bound
                    .evaluate_number(doc.root().as_node(), &Context::new(), &())
                    .unwrap(),
                expected
            );
        }

        let empty = Arc::new(FunctionRegistry::<()>::new());
        let unbound = prepared.bind(&empty).unwrap();
        assert!(Arc::ptr_eq(&prepared.xpath, &unbound.xpath));
        unbound
            .evaluate(doc.root().as_node(), &Context::new(), &())
            .unwrap_err();
    }

    #[test]
    fn compound_expressions_discover_nested_functions_before_registry_binding() {
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("app:value", Arity::Exactly(1), |(), args, _| {
                    Ok(args[0].clone())
                })
                .unwrap(),
        );
        let wrong_arity = Arc::new(
            FunctionRegistry::<()>::new()
                .register("app:value", Arity::Exactly(0), |(), _, _| {
                    Ok(Value::Bool(false))
                })
                .unwrap(),
        );
        for expression in [
            "-app:value(2)",
            "app:value(2) cast as xs:double",
            "r/a/app:value(.)",
            "1 to app:value(2)",
            "for $item in app:value(2) return app:value($item)",
            "some $item in app:value(2) satisfies app:value($item) = 2",
            "if (app:value(1)) then app:value(2) else app:value(3)",
        ] {
            let prepared = PreparedXPath::compile(expression).unwrap();
            assert_eq!(&*prepared.functions, &[Box::<str>::from("app:value")]);
            prepared.bind(&registry).unwrap();
            prepared.bind(&wrong_arity).unwrap_err();
        }
    }
}
