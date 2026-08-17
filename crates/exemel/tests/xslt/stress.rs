//! Default-budget, headroom, and scaling regressions kept out of mutation runs.
#![expect(
    clippy::unwrap_used,
    clippy::format_push_string,
    clippy::panic,
    reason = "stress fixtures"
)]

mod security {
    use crate::support::{transform_str, transform_str_with_options};
    use exemel::ErrorCategory;
    use exemel::xslt::{StylesheetOptions, TransformationOptions};
    use std::sync::atomic::{AtomicU64, Ordering};
    const XSLT: &str = "http://www.w3.org/1999/XSL/Transform";

    #[test]
    fn default_budget_rejects_large_result_but_trusted_override_succeeds() {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:template match="/"><xsl:value-of select="string(/root)"/></xsl:template>
           </xsl:stylesheet>"#
        );
        let source = format!("<root>{}</root>", "x".repeat(10_000_000));
        let error = transform_str(&sheet, &source).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("XSLT default work limit exceeded"),
            "{error:?}"
        );

        let options = TransformationOptions::new().without_work_limit();
        let result =
            transform_str_with_options(&sheet, &source, &StylesheetOptions::new(), &options)
                .unwrap();
        assert_eq!(
            result
                .output()
                .strip_prefix("<?xml version=\"1.0\"?>")
                .unwrap()
                .len(),
            10_000_000
        );
    }

    #[test]
    fn default_budget_rejects_nested_iteration_without_output() {
        let mut sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:template match="/">"#);
        for _ in 0..6 {
            sheet.push_str(r#"<xsl:for-each select="/root/item">"#);
        }
        sheet.push_str(r#"<xsl:if test="false()"><xsl:text>unused</xsl:text></xsl:if>"#);
        for _ in 0..6 {
            sheet.push_str("</xsl:for-each>");
        }
        sheet.push_str("</xsl:template></xsl:stylesheet>");
        let source = format!("<root>{}</root>", "<item/>".repeat(16));

        let error = transform_str(&sheet, &source).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("XSLT default work limit exceeded"),
            "{error:?}"
        );
    }

    #[test]
    fn default_work_is_shared_with_nested_xpath_traversal() {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
          <xsl:template match="/"><xsl:for-each select="/r/item">
            <xsl:if test="count(/r/item[count(/r/item) > 0]) = 0"><unexpected/></xsl:if>
          </xsl:for-each></xsl:template></xsl:stylesheet>"#
        );
        for (count, succeeds) in [(12, true), (240, false), (12, true)] {
            let source = format!("<r>{}</r>", "<item/>".repeat(count));
            let result = transform_str(&sheet, &source);
            if succeeds {
                assert!(!result.unwrap().contains("unexpected"));
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                assert_eq!(error.context(), Some("XSLT default work limit exceeded"));
            }
        }
    }

    #[test]
    fn template_dispatch_charges_every_candidate_template() {
        for (templates, succeeds) in [(8, true), (5_000, false)] {
            let mut sheet = format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
              <xsl:template match="/"><xsl:for-each select="r/y">
                <xsl:apply-templates select="/r/x" mode="m"/>
              </xsl:for-each></xsl:template>"#
            );
            for priority in 0..templates {
                sheet.push_str(&format!(
                    r#"<xsl:template match="x" mode="m" priority="{priority}">x</xsl:template>"#
                ));
            }
            sheet.push_str("</xsl:stylesheet>");
            let source = format!("<r><x/>{}</r>", "<y/>".repeat(2_500));
            let result = transform_str(&sheet, &source);
            if succeeds {
                assert_eq!(result.unwrap(), "x".repeat(2_500));
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                assert_eq!(error.context(), Some("XSLT default work limit exceeded"));
            }
        }
    }

    #[test]
    fn global_dispatch_charges_templates_in_other_modes() {
        let mut sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
          <xsl:variable name="g"><xsl:apply-templates select="//n"/></xsl:variable>
          <xsl:template match="/"><xsl:value-of select="$g"/></xsl:template>"#
        );
        for priority in 0..10_000 {
            sheet.push_str(&format!(
                r#"<xsl:template match="absent" mode="unused" priority="{priority}"/>"#
            ));
        }
        sheet.push_str("</xsl:stylesheet>");
        let source = |nodes: usize| format!("<r>{}</r>", "<n>a</n>".repeat(nodes));
        assert_eq!(transform_str(&sheet, source(10)).unwrap(), "a".repeat(10));
        // Each dispatch examines all 10,000 templates, so 1,100 dispatches exceed the default budget.
        let error = transform_str(&sheet, source(1_100)).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        assert_eq!(error.context(), Some("XSLT default work limit exceeded"));
    }

    #[test]
    fn number_walks_over_attributes_charge_work_in_a_fragment_loop() {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
          <xsl:template match="/"><xsl:for-each select="//@a">
            <xsl:variable name="f"><xsl:copy-of select=".."/></xsl:variable>
            <xsl:number level="any"/></xsl:for-each></xsl:template></xsl:stylesheet>"#
        );
        let source = |n| format!("<r>{}</r>", r#"<x a="1"/>"#.repeat(n));
        assert_eq!(transform_str(&sheet, source(100)).unwrap(), "1".repeat(100));
        // Each attribute's walk visits every node before it, so 5,000 attributes visit about 12.5
        // million nodes, more than the default budget.
        let error = transform_str(&sheet, source(5_000)).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    }

    #[test]
    fn number_walks_over_node_set_fragments_charge_work() {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"
            xmlns:exsl="http://exslt.org/common"><xsl:output method="text"/>
          <xsl:template match="/"><xsl:variable name="f"><xsl:copy-of select="//x"/></xsl:variable>
            <xsl:for-each select="exsl:node-set($f)/x"><xsl:number level="any"/>,</xsl:for-each>
          </xsl:template></xsl:stylesheet>"#
        );
        let source = |n| format!("<r>{}</r>", "<x/>".repeat(n));
        assert_eq!(transform_str(&sheet, source(3)).unwrap(), "1,2,3,");
        let error = transform_str(&sheet, source(5_000)).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    }

    #[test]
    fn wide_decimal_pictures_and_number_tokens_preserve_all_padding() {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
        <xsl:output method="text"/>
        <xsl:param name="picture"/><xsl:param name="token"/>
        <xsl:template match="/">
          <xsl:value-of select="format-number(7, $picture)"/>
          <xsl:text>|</xsl:text>
          <xsl:value-of select="format-number(-7, $picture)"/>
          <xsl:text>|</xsl:text>
          <xsl:number value="7" format="{{$token}}"/>
          <xsl:text>|</xsl:text>
          <xsl:number value="18446744073709551616" format="{{$token}}"/>
        </xsl:template></xsl:stylesheet>"#
        );
        let zeros = "0".repeat(999_999);
        let options = TransformationOptions::new()
            .without_work_limit()
            .with_param("picture", format!("{zeros}0"))
            .with_param("token", format!("{zeros}1"));
        assert_eq!(
            transform_str_with_options(&sheet, "<r/>", &StylesheetOptions::new(), &options)
                .unwrap()
                .output,
            format!(
                "{zeros}7|-{zeros}7|{zeros}7|{}18446744073709551616",
                "0".repeat(1_000_000 - 20)
            )
        );
    }

    #[test]
    fn template_match_alternatives_are_deduplicated_and_charged_to_the_stylesheet_budget() {
        let sheet = |alternatives: &str| {
            format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
              <xsl:template match="/"><xsl:apply-templates select="r/x"/></xsl:template>
              <xsl:template match="{alternatives}">x</xsl:template></xsl:stylesheet>"#
            )
        };
        let source = format!("<r>{}</r>", "<x/>".repeat(1_000));
        let error = transform_str(sheet(&("x|".repeat(1 << 20) + "x")), &source).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);

        // Below the budget, duplicates collapse into one template and add no transform work.
        let work = |alternatives: &str| {
            let charged = AtomicU64::new(0);
            let meter = |units| {
                charged.fetch_add(units, Ordering::Relaxed);
                Ok(())
            };
            let output = transform_str_with_options(
                sheet(alternatives),
                &source,
                &StylesheetOptions::new(),
                &TransformationOptions::new().with_work_meter(&meter),
            )
            .unwrap();
            assert_eq!(output.output(), "x".repeat(1_000));
            charged.load(Ordering::Relaxed)
        };
        assert_eq!(work(&("x | ".repeat(999) + "x")), work("x"));
    }
}

mod variables {
    use crate::support::{HEADER, transform_str_with_options};
    use core::fmt::Write as _;
    use exemel::xslt::{StylesheetOptions, TransformationOptions};

    #[test]
    fn per_record_filters_over_global_node_sets_charge_only_the_kept_nodes() {
        const RECORDS: usize = 5_000;
        const ENTRIES: usize = 50;
        let sheet = format!(
            r#"{HEADER}
          <xsl:output method="text"/>
          <xsl:variable name="all" select="/r/item"/>
          <xsl:variable name="lookup" select="/r/entry"/>
          <xsl:template match="/">
            <xsl:for-each select="/r/item">
              <xsl:value-of select="concat($all[last()]/@id, ':', $lookup[@id = current()/@ref]/@name, ';')"/>
            </xsl:for-each>
          </xsl:template>
        </xsl:stylesheet>"#
        );
        let mut source = String::from("<r>");
        for i in 0..ENTRIES {
            write!(source, r#"<entry id="{i}" name="n{i}"/>"#).unwrap();
        }
        let mut expected = String::new();
        for i in 0..RECORDS {
            write!(source, r#"<item id="{i}" ref="{}"/>"#, i % ENTRIES).unwrap();
            write!(expected, "{}:n{};", RECORDS - 1, i % ENTRIES).unwrap();
        }
        source.push_str("</r>");
        let output = transform_str_with_options(
            &sheet,
            &source,
            &StylesheetOptions::new(),
            &TransformationOptions::new(),
        )
        .unwrap()
        .into_output();
        assert_eq!(output, expected);
    }
}

mod robustness {
    use crate::support::{stylesheet_with_attributes, transform_str};
    use exemel::ErrorCategory;
    use std::thread;

    fn on_worker_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(f)
            .expect("spawn test thread")
            .join()
            .expect("transform must return an error rather than exhaust a 2 MiB stack")
    }

    fn global_variable_chain(len: usize) -> String {
        use std::fmt::Write as _;

        let mut body = String::new();
        for k in 0..len {
            let _ = write!(
                body,
                r#"<xsl:variable name="v{k}" select="${}"/>"#,
                format_args!("v{}", k + 1)
            );
        }
        let _ = write!(body, r#"<xsl:variable name="v{len}" select="'end'"/>"#);
        body.push_str(
            r#"<xsl:template match="/"><out><xsl:value-of select="$v0"/></out></xsl:template>"#,
        );
        stylesheet_with_attributes("", &body)
    }

    #[test]
    fn long_acyclic_global_variable_chain_is_bounded() {
        let err = on_worker_stack(|| {
            transform_str(global_variable_chain(5000), "<d/>")
                .map(|_| ())
                .expect_err("an unbounded chain must be refused, not recursed to exhaustion")
        });
        assert!(err.is_depth_limit_exceeded());
    }

    fn long_predicate_path_stylesheet(steps: usize) -> String {
        let path = format!("{}.", "./".repeat(steps - 1));
        stylesheet_with_attributes(
            "",
            &format!(
                r#"<xsl:template match="x[{path}]"><hit/></xsl:template>
               <xsl:template match="text()"/>"#
            ),
        )
    }

    #[test]
    fn long_predicate_path_in_a_match_pattern_is_capped_on_a_worker_stack() {
        let err = on_worker_stack(|| {
            transform_str(long_predicate_path_stylesheet(100_000), "<x/>")
                .expect_err("a 100000-step predicate path must be refused")
        });
        assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");

        let out = on_worker_stack(|| transform_str(long_predicate_path_stylesheet(1_000), "<x/>"))
            .expect("a 1000-step predicate path is within the cap");
        assert!(out.ends_with("<hit></hit>"), "{out}");
    }
}

#[cfg(feature = "std")]
mod streaming {
    use crate::support::streaming::{
        CountWrite, Records, SHEET, drain_input, drive_in_chunks, memory, output_view,
    };
    use crate::support::{self, StreamingWriter};
    use core::iter;
    use exemel::dom::Document;
    use exemel::stream::adapters::{IoEventReader, StringEventReader};
    use exemel::xslt::TransformationOptions;
    use exemel::xslt::{StylesheetForStreaming, TransformationItem};

    #[test]
    fn byte_transform_accepts_large_single_pushes_across_encoding_boundaries() {
        let plan = support::compile_streaming(SHEET).unwrap();
        let xml = format!(
            "<items>{}</items>",
            "<item id='7'><name>é😀</name></item>".repeat(10_000)
        );
        let expected = format!(
            "<results>{}</results>",
            "<entry fixed=\"yes\"><id>7</id><label>é😀</label></entry>".repeat(10_000)
        );
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
        for input in [xml.as_bytes(), utf16.as_slice()] {
            assert!(input.len() > 128 * 1024);
            assert_eq!(
                drive_in_chunks(&plan, iter::once(input)),
                expected.as_bytes()
            );
            assert_eq!(
                drive_in_chunks(&plan, input.chunks(8191)),
                expected.as_bytes()
            );
        }
    }

    #[test]
    fn byte_transform_large_single_push_emits_bounded_chunks() {
        let plan = support::compile_streaming(SHEET).unwrap();
        for records in [1_000, 100_000] {
            let xml = format!("<items>{}</items>", "<item id='7'/>".repeat(records));
            let mut driver = plan.transform_bytes(memory()).unwrap();
            let mut length = 0;
            for chunk in driver.push(xml.as_bytes()).unwrap() {
                let chunk = output_view(chunk.unwrap());
                assert!(chunk.len() <= 65_536);
                length += chunk.len();
            }
            for chunk in driver.finish().unwrap() {
                length += output_view(chunk.unwrap()).len();
            }
            assert_eq!(
                length,
                b"<results></results>".len()
                    + records * b"<entry fixed=\"yes\"><id>7</id><label></label></entry>".len()
            );
        }
    }

    #[test]
    fn write_events_streams_large_record_inputs() {
        let plan = support::compile_streaming(SHEET).unwrap();
        let mut small = CountWrite::default();
        let mut large = CountWrite::default();
        plan.write_events(
            &mut IoEventReader::from_reader(Records {
                remaining: 1_000,
                offset: 0,
            }),
            None,
            &mut small,
        )
        .unwrap();
        plan.write_events(
            &mut IoEventReader::from_reader(Records {
                remaining: 100_000,
                offset: 0,
            }),
            None,
            &mut large,
        )
        .unwrap();
        assert_eq!(
            large.0 - small.0,
            99_000 * b"<entry fixed=\"yes\"><id>42</id><label>Ada</label></entry>".len()
        );
    }

    #[test]
    fn byte_transform_emits_output_for_each_pushed_record() {
        fn output_length(plan: &StylesheetForStreaming, records: usize) -> usize {
            let mut driver = plan.transform_bytes(memory()).unwrap();
            let mut output_len = 0;
            drain_input(driver.push(b"<items>").unwrap(), |chunk| {
                output_len += chunk.len();
            })
            .unwrap();
            for _ in 0..records {
                drain_input(
                    driver
                        .push(b"<item id='42'><name>Ada</name></item>")
                        .unwrap(),
                    |chunk| {
                        output_len += chunk.len();
                    },
                )
                .unwrap();
            }
            drain_input(driver.push(b"</items>").unwrap(), |chunk| {
                output_len += chunk.len();
            })
            .unwrap();
            for chunk in driver.finish().unwrap() {
                output_len += output_view(chunk.unwrap()).len();
            }
            output_len
        }

        let plan = support::compile_streaming(SHEET).unwrap();
        let small_len = output_length(&plan, 100);
        let large_len = output_length(&plan, 10_000);
        assert_eq!(
            large_len - small_len,
            9_900 * b"<entry fixed=\"yes\"><id>42</id><label>Ada</label></entry>".len()
        );
    }

    #[test]
    fn byte_transform_session_reports_every_message() {
        let xml = SHEET.replace(
            "<entry fixed=\"yes\">",
            "<entry fixed=\"yes\"><xsl:message>notice</xsl:message>",
        );
        let plan = support::compile_streaming(xml).unwrap();
        for records in [100, 10_000] {
            let input = format!("<items>{}</items>", "<item/>".repeat(records));
            let mut session = plan.transform_bytes(memory()).unwrap();
            let mut messages = 0;
            for item in session.push(input.as_bytes()).unwrap() {
                match item.unwrap() {
                    TransformationItem::Output(bytes) => assert!(bytes.len() <= 65_536),
                    TransformationItem::Message(message) => {
                        assert_eq!(message, "notice");
                        messages += 1;
                    }
                    TransformationItem::Document(_) => panic!("unexpected request"),
                }
            }
            for item in session.finish().unwrap() {
                assert!(matches!(item.unwrap(), TransformationItem::Output(_)));
            }
            assert_eq!(messages, records);
        }
    }

    #[test]
    fn document_transform_reports_every_message_once() {
        let sheet = support::compile(SHEET.replace(
            "<entry fixed=\"yes\">",
            "<entry fixed=\"yes\"><xsl:message>notice</xsl:message>",
        ))
        .unwrap();
        for records in [100, 10_000] {
            let source = Document::parse(StringEventReader::from_str(
                &(format!("<items>{}</items>", "<item/>".repeat(records))),
            ))
            .unwrap();
            let options = TransformationOptions::new().without_work_limit();
            let mut transform = sheet.transform_with_options(&source, options, memory());
            let mut messages = 0;
            for item in transform.by_ref() {
                match item.unwrap() {
                    TransformationItem::Message(message) => {
                        assert_eq!(message, "notice");
                        messages += 1;
                    }
                    TransformationItem::Output(bytes) => assert!(bytes.len() <= 65_536),
                    TransformationItem::Document(_) => panic!("unexpected request"),
                }
            }
            assert_eq!(messages, records);
            assert_eq!(transform.next(), None);
        }
    }

    #[test]
    fn single_record_with_large_result_yields_bounded_first_chunk() {
        fn first_chunk(repetitions: usize) {
            let sheet = format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="text"/>
            <xsl:template match="/"><results><xsl:apply-templates select="items/item"/></results></xsl:template>
            <xsl:template match="item"><entry>{}</entry></xsl:template></xsl:stylesheet>"#,
                "<xsl:value-of select=\"name\"/>".repeat(repetitions)
            );
            let plan = support::compile_streaming(sheet).unwrap();
            let input = format!(
                "<items><item><name>{}</name></item></items>",
                "x".repeat(48 * 1024)
            );
            let mut driver = plan.transform_bytes(memory()).unwrap();
            let mut operation = driver.push(input.as_bytes()).unwrap();
            let view = output_view(operation.next().expect("missing record output").unwrap());
            assert!(!view.is_empty() && view.len() <= 65_536);
            drop(operation);
            let error = driver.finish().unwrap_err();
            assert!(error.to_string().contains("cancel"), "{error}");
        }

        first_chunk(8);
        first_chunk(1024);
    }
}
