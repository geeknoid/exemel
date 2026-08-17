//! Tests for host-provided extension functions.

#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use core::fmt;
use exemel::ErrorCategory;
use exemel::xpath::Value;

use exemel::xslt::{ExtensionFunctions, StylesheetOptions, TransformationOptions};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::support::{strip_default_decl, transform_str_with_options};
use core::error::Error;
use exemel::Position;
use exemel::dom::Document;
use exemel::dom::Navigator;
use exemel::dom::NodeRef;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::Arity;
use exemel::xslt::ExtensionFunction;

struct MyExt;

impl ExtensionFunctions for MyExt {
    fn declarations(&self) -> &[ExtensionFunction<'_>] {
        static DECLARATIONS: &[ExtensionFunction<'static>] = &[ExtensionFunction {
            namespace: "urn:my",
            local: "double",
            arity: Arity::Exactly(1),
            id: 0,
        }];
        DECLARATIONS
    }
    fn call(
        &self,
        id: usize,
        args: &[Value],
        _context: NodeRef<'_, dyn Navigator + '_>,
    ) -> exemel::Result<Option<Value>> {
        if id == 0
            && let Some(Value::Num(n)) = args.first()
        {
            return Ok(Some(Value::Num(n * 2.0)));
        }
        Ok(None)
    }
}

#[test]
fn host_extension_function_is_called() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:my="urn:my">
      <xsl:template match="/"><out><xsl:value-of select="my:double(21)"/></out></xsl:template>
    </xsl:stylesheet>"#;
    let ext = MyExt;
    let opts = TransformationOptions::new().with_functions(&ext);
    assert_eq!(
        strip_default_decl(
            transform_str_with_options(sheet, "<doc/>", &StylesheetOptions::new(), &opts)
                .unwrap()
                .into_output()
        ),
        "<out xmlns:my=\"urn:my\">42</out>"
    );
}

#[test]
fn repeated_host_bound_operands_keep_each_items_current_values() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:my="urn:my">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:for-each select="/doc/item">
          <xsl:value-of select="my:double(number(@n))"/>
          <xsl:text>|</xsl:text>
        </xsl:for-each>
      </xsl:template>
    </xsl:stylesheet>"#;
    let options = TransformationOptions::new().with_functions(&MyExt);
    assert_eq!(
        transform_str_with_options(
            sheet,
            "<doc><item n='21'/><item n='3'/><item n='8'/></doc>",
            &StylesheetOptions::new(),
            &options
        )
        .unwrap()
        .output(),
        "42|6|16|"
    );
}

#[test]
fn host_returned_stripped_text_is_filtered_without_removing_retained_text() {
    use crate::support::compile;
    use crate::xslt_collected::CollectTransform as _;
    use exemel::dom::{Document, NodeHandle};
    use exemel::stream::adapters::StringEventReader;

    struct RetainedText([NodeHandle; 2]);
    impl ExtensionFunctions for RetainedText {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            static FUNCTIONS: &[ExtensionFunction<'static>] = &[ExtensionFunction {
                namespace: "urn:retained",
                local: "text",
                arity: Arity::Exactly(0),
                id: 0,
            }];
            FUNCTIONS
        }

        fn call(
            &self,
            id: usize,
            _: &[Value],
            context: NodeRef<'_, dyn Navigator + '_>,
        ) -> exemel::Result<Option<Value>> {
            assert_eq!(id, 0);
            for node in self.0 {
                context.document().resolve(node)?;
            }
            Ok(Some(Value::Nodes(self.0.to_vec())))
        }
    }

    let source = Document::parse(StringEventReader::from_str("<r> <a>value</a> </r>")).unwrap();
    let root = source
        .resolve_element(source.document_element_handle().unwrap())
        .unwrap();
    let retained = root.as_node().first_child().unwrap().handle();
    let visible = root
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .as_node()
        .first_child()
        .unwrap()
        .handle();
    let host = RetainedText([retained, visible]);
    let stylesheet = compile(
        r#"<xsl:stylesheet version="1.0"
          xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:h="urn:retained">
          <xsl:output method="text"/><xsl:strip-space elements="*"/>
          <xsl:template match="/">
            <xsl:value-of select="count(/r/text())"/><xsl:text>|</xsl:text>
            <xsl:for-each select="h:text()">
              <xsl:value-of select="."/><xsl:text>=</xsl:text>
              <xsl:number level="any"/><xsl:text>|</xsl:text><xsl:number level="any"/>
            </xsl:for-each>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let result = stylesheet
        .collect_transform_with_options(
            &source,
            &TransformationOptions::new().with_functions(&host),
        )
        .unwrap();
    assert_eq!(result.output(), "0|value=1|1");
    assert_eq!(source.resolve(retained).unwrap().string_value(), " ");
    assert_eq!(root.as_node().children().count(), 3);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one borrowed host fixture checks direct failures and both short-circuit operands"
)]
fn borrowed_host_declarations_and_errors_retain_their_source() {
    use core::error::Error as _;
    use exemel::xslt::ExtensionFunction;

    #[derive(Debug)]
    struct HostFailure;
    impl fmt::Display for HostFailure {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("host service unavailable")
        }
    }
    impl Error for HostFailure {}

    struct Host<'a> {
        declarations: [ExtensionFunction<'a>; 1],
        fail: bool,
    }
    impl ExtensionFunctions for Host<'_> {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            &self.declarations
        }
        fn call(
            &self,
            id: usize,
            _: &[Value],
            _: NodeRef<'_, dyn Navigator + '_>,
        ) -> exemel::Result<Option<Value>> {
            if id != 7 {
                return Ok(None);
            }
            if self.fail {
                return Err(exemel::Error::invalid_state(Position::START)
                    .with_context("host execution failed")
                    .with_source(HostFailure));
            }
            Ok(Some(Value::Str("ready".into())))
        }
    }
    let namespace = String::from("urn:configured-host");
    let local = String::from("configured");
    let mut host = Host {
        declarations: [ExtensionFunction {
            namespace: &namespace,
            local: &local,
            arity: Arity::Exactly(0),
            id: 7,
        }],
        fail: false,
    };
    let declaration = host.declarations[0];
    assert_eq!(declaration.namespace.as_ptr(), namespace.as_ptr());
    assert_eq!(declaration.local.as_ptr(), local.as_ptr());
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:h="urn:configured-host"><xsl:output method="text"/><xsl:template match="/"><xsl:value-of select="h:configured()"/></xsl:template></xsl:stylesheet>"#;
    assert_eq!(
        transform_str_with_options(
            sheet,
            "<doc/>",
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_functions(&host)
        )
        .unwrap()
        .output(),
        "ready"
    );
    let doc = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    assert!(host.call(99, &[], Navigator::root(&doc)).unwrap().is_none());
    host.fail = true;
    let error = transform_str_with_options(
        sheet,
        "<doc/>",
        &StylesheetOptions::new(),
        &TransformationOptions::new().with_functions(&host),
    )
    .unwrap_err();
    assert!(error.to_string().contains("host execution failed"));
    assert!(
        error
            .source()
            .unwrap()
            .downcast_ref::<HostFailure>()
            .is_some()
    );
    for (condition, expected) in [
        ("false() or h:configured()", None),
        ("true() and h:configured()", None),
        ("h:configured() or false()", None),
        ("h:configured() and true()", None),
        ("true() or h:configured()", Some("kept")),
        ("false() and h:configured()", Some("")),
    ] {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0"
              xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
              xmlns:h="urn:configured-host">
              <xsl:output method="text"/><xsl:template match="/">
                <xsl:if test="{condition}">kept</xsl:if>
              </xsl:template>
            </xsl:stylesheet>"#
        );
        let result = transform_str_with_options(
            sheet,
            "<doc/>",
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_functions(&host),
        );
        if let Some(output) = expected {
            assert_eq!(result.unwrap().output(), output, "{condition}");
        } else {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("host execution failed"));
            assert!(
                error
                    .source()
                    .unwrap()
                    .downcast_ref::<HostFailure>()
                    .is_some(),
                "{condition}"
            );
        }
    }
}

#[test]
fn lazy_boolean_paths_keep_unbound_prefixes_empty_and_preserve_work_errors() {
    let host = MyExt;
    for bound in [false, true] {
        let declaration = if bound {
            "xmlns:missing='urn:items'"
        } else {
            ""
        };
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0"
              xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
              xmlns:my="urn:my" {declaration}>
              <xsl:output method="text"/><xsl:template match="/">
                <xsl:if test="/doc/missing:item[my:double(0.5)]">kept</xsl:if>
              </xsl:template>
            </xsl:stylesheet>"#
        );
        let calls = AtomicUsize::new(0);
        let meter = |_units| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        };
        let result = transform_str_with_options(
            &sheet,
            "<doc xmlns:i='urn:items'><i:item/></doc>",
            &StylesheetOptions::new(),
            &TransformationOptions::new()
                .with_functions(&host)
                .with_work_meter(&meter),
        )
        .unwrap();
        assert_eq!(result.output(), if bound { "kept" } else { "" });
        let total = calls.load(Ordering::Relaxed);
        assert!(total > 0);
        let failure = exemel::Error::depth_limit_exceeded(Position::START)
            .with_context("lazy path work failure");
        for fail_at in 1..=total {
            let calls = AtomicUsize::new(0);
            let meter = |_units| {
                calls.fetch_add(1, Ordering::Relaxed);
                if calls.load(Ordering::Relaxed) == fail_at {
                    Err(failure.clone())
                } else {
                    Ok(())
                }
            };
            let error = transform_str_with_options(
                &sheet,
                "<doc xmlns:i='urn:items'><i:item/></doc>",
                &StylesheetOptions::new(),
                &TransformationOptions::new()
                    .with_functions(&host)
                    .with_work_meter(&meter),
            )
            .unwrap_err();
            assert_eq!(
                error, failure,
                "bound {bound}, callback {fail_at} of {total}"
            );
        }
    }
}

#[test]
fn invalid_host_declarations_fail_before_any_host_call() {
    use exemel::xslt::ExtensionFunction;

    struct InvalidHost([ExtensionFunction<'static>; 2]);
    impl ExtensionFunctions for InvalidHost {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            &self.0
        }

        fn call(
            &self,
            _: usize,
            _: &[Value],
            _: NodeRef<'_, dyn Navigator + '_>,
        ) -> exemel::Result<Option<Value>> {
            panic!("invalid declarations must fail before host execution")
        }
    }
    let sheet = r#"<xsl:stylesheet version="1.0"
      xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:h="urn:duplicate">
      <xsl:template match="/"><xsl:value-of select="h:value()"/></xsl:template>
    </xsl:stylesheet>"#;
    let declaration = ExtensionFunction {
        namespace: "urn:duplicate",
        local: "value",
        arity: Arity::Exactly(0),
        id: 1,
    };
    for (second, expected) in [
        (
            ExtensionFunction {
                id: 2,
                ..declaration
            },
            "duplicate host function declaration: h:value",
        ),
        (
            ExtensionFunction {
                local: "bad:name",
                ..declaration
            },
            "host function name must be a lexical QName",
        ),
        (
            ExtensionFunction {
                local: "other",
                arity: Arity::Between(2, 1),
                ..declaration
            },
            "invalid host function arity range",
        ),
    ] {
        let host = InvalidHost([declaration, second]);
        let error = transform_str_with_options(
            sheet,
            "<doc/>",
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_functions(&host),
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn builtin_and_exslt_functions_precede_host_declarations() {
    struct Host;
    impl ExtensionFunctions for Host {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            &[
                ExtensionFunction {
                    namespace: "",
                    local: "true",
                    arity: Arity::Exactly(0),
                    id: 0,
                },
                ExtensionFunction {
                    namespace: "http://exslt.org/math",
                    local: "abs",
                    arity: Arity::Exactly(1),
                    id: 1,
                },
            ]
        }
        fn call(
            &self,
            _: usize,
            _: &[Value],
            _: NodeRef<'_, dyn Navigator + '_>,
        ) -> exemel::Result<Option<Value>> {
            panic!("built-in calls must not reach the host")
        }
    }
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:m="http://exslt.org/math"><xsl:output method="text"/><xsl:template match="/"><xsl:value-of select="true()"/><xsl:text>|</xsl:text><xsl:value-of select="m:abs(-2)"/></xsl:template></xsl:stylesheet>"#;
    assert_eq!(
        transform_str_with_options(
            sheet,
            "<doc/>",
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_functions(&Host)
        )
        .unwrap()
        .output(),
        "true|2"
    );
}

#[test]
fn host_functions_bind_in_dynamic_expressions_and_lazy_branches() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:template match="/"><out xmlns:my="urn:my" xmlns:dyn="http://exslt.org/dynamic">
        <xsl:value-of select="dyn:evaluate('my:double(21)')"/>
        <xsl:text>|</xsl:text>
        <xsl:value-of select="function-available('my:double') and my:double(2) = 4"/>
        <xsl:text>|</xsl:text>
        <xsl:value-of select="false() and missing:unknown()"/>
      </out></xsl:template>
    </xsl:stylesheet>"#;
    let ext = MyExt;
    let options = TransformationOptions::new().with_functions(&ext);
    let output = transform_str_with_options(sheet, "<doc/>", &StylesheetOptions::new(), &options)
        .unwrap()
        .into_output();
    assert!(output.contains(">42|true|false</out>"), "{output}");
}

#[test]
fn host_extension_arity_is_checked_at_compilation() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:my="urn:my">
      <xsl:template match="/"><xsl:value-of select="my:double()"/></xsl:template>
    </xsl:stylesheet>"#;
    let ext = MyExt;
    let options = TransformationOptions::new().with_functions(&ext);
    assert_error(
        transform_str_with_options(sheet, "<doc/>", &StylesheetOptions::new(), &options),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'my:double': got 0",
        "",
    );
}

#[test]
fn declined_declared_extension_preserves_unknown_error_and_node_set_fallback() {
    struct DecliningHost;
    impl ExtensionFunctions for DecliningHost {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            static FUNCTIONS: &[ExtensionFunction<'static>] = &[
                ExtensionFunction {
                    namespace: "urn:my",
                    local: "missing",
                    arity: Arity::Exactly(0),
                    id: 0,
                },
                ExtensionFunction {
                    namespace: "urn:my",
                    local: "node-set",
                    arity: Arity::Exactly(1),
                    id: 1,
                },
            ];
            FUNCTIONS
        }
        fn call(
            &self,
            _: usize,
            _: &[Value],
            _: NodeRef<'_, dyn Navigator + '_>,
        ) -> exemel::Result<Option<Value>> {
            Ok(None)
        }
    }
    let host = DecliningHost;
    let options = TransformationOptions::new().with_functions(&host);
    let fallback = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:my="urn:my">
      <xsl:template match="/"><xsl:variable name="fragment"><value>ok</value></xsl:variable>
        <xsl:value-of select="string(my:node-set($fragment))"/>
      </xsl:template></xsl:stylesheet>"#;
    let output =
        transform_str_with_options(fallback, "<doc/>", &StylesheetOptions::new(), &options)
            .unwrap()
            .into_output();
    assert!(output.ends_with("ok"), "{output}");

    let unknown = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:my="urn:my">
      <xsl:template match="/"><xsl:value-of select="my:missing()"/></xsl:template>
    </xsl:stylesheet>"#;
    let error = transform_str_with_options(unknown, "<doc/>", &StylesheetOptions::new(), &options)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unknown or unavailable function")
    );
}

#[test]
fn host_functions_rebind_prepared_expressions_and_fall_back_for_node_set() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:my="urn:my" xmlns:x="urn:x" xmlns:dyn="http://exslt.org/dynamic" exclude-result-prefixes="my x dyn">
      <xsl:output omit-xml-declaration="yes"/>
      <xsl:template match="/">
        <xsl:variable name="fragment"><item>node</item></xsl:variable>
        <xsl:value-of select="my:double(21)"/>|<xsl:value-of select="dyn:evaluate('my:double(21)')"/>|<xsl:value-of select="x:node-set($fragment)/item"/>
      </xsl:template>
    </xsl:stylesheet>"#;
    let ext = MyExt;
    let options = TransformationOptions::new().with_functions(&ext);
    let output = transform_str_with_options(sheet, "<doc/>", &StylesheetOptions::new(), &options)
        .unwrap()
        .into_output();
    assert_eq!(output, "42|42|node");
}

#[test]
fn reused_extension_prefix_checks_runtime_arity_and_lexical_binding() {
    struct TwoArgAbs;
    impl ExtensionFunctions for TwoArgAbs {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            static DECLARATIONS: &[ExtensionFunction<'static>] = &[ExtensionFunction {
                namespace: "urn:alt-abs",
                local: "abs",
                arity: Arity::Exactly(2),
                id: 0,
            }];
            DECLARATIONS
        }
        fn call(
            &self,
            _: usize,
            args: &[Value],
            context: NodeRef<'_, dyn Navigator + '_>,
        ) -> exemel::Result<Option<Value>> {
            Ok(Some(Value::Num(
                args[0].to_number(context.document()) + args[1].to_number(context.document()),
            )))
        }
    }

    let host = TwoArgAbs;
    let options = TransformationOptions::new().with_functions(&host);

    // Binding `ext` to both EXSLT math (`abs` takes 1 arg) and `urn:alt-abs` (`abs` takes 2 args)
    // merges the compiled slot arity to `Arity::Any`, deferring arity checks to runtime dispatch.
    let ok_sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:value-of xmlns:ext="http://exslt.org/math" select="ext:abs(-3)"/>|<xsl:value-of xmlns:ext="urn:alt-abs" select="ext:abs(4, 5)"/>
      </xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(
        transform_str_with_options(ok_sheet, "<doc/>", &StylesheetOptions::new(), &options)
            .unwrap()
            .output(),
        "3|9"
    );

    // Wrong arity on the EXSLT scope triggers runtime arity error.
    let bad_exslt = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:if test="false()"><xsl:value-of xmlns:ext="urn:alt-abs" select="ext:abs(1, 2)"/></xsl:if>
        <xsl:value-of xmlns:ext="http://exslt.org/math" select="ext:abs()"/>
      </xsl:template>
    </xsl:stylesheet>"#;
    assert_error(
        transform_str_with_options(bad_exslt, "<doc/>", &StylesheetOptions::new(), &options),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'ext:abs': got 0",
        "",
    );

    // Wrong arity on the host scope triggers runtime arity error.
    let bad_host = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:if test="false()"><xsl:value-of xmlns:ext="http://exslt.org/math" select="ext:abs(1)"/></xsl:if>
        <xsl:value-of xmlns:ext="urn:alt-abs" select="ext:abs(1)"/>
      </xsl:template>
    </xsl:stylesheet>"#;
    assert_error(
        transform_str_with_options(bad_host, "<doc/>", &StylesheetOptions::new(), &options),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'ext:abs': got 1",
        "",
    );

    // Calling `ext:abs(1)` from a lexical scope where `ext` is unbound reports unknown function.
    let unbound_scope = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:if test="false()"><xsl:value-of xmlns:ext="http://exslt.org/math" select="ext:abs(1)"/></xsl:if>
        <xsl:value-of select="ext:abs(1)"/>
      </xsl:template>
    </xsl:stylesheet>"#;
    assert_error(
        transform_str_with_options(unbound_scope, "<doc/>", &StylesheetOptions::new(), &options),
        ErrorCategory::InvalidInput,
        "unknown or unavailable function",
        "",
    );
}
