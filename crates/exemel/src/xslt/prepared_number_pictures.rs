use super::decimal_format::{DecimalFormat, ParsedNumberPicture, parse_number_picture};
use super::stylesheet::Stylesheet;
use crate::Result;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;

struct PictureGroup {
    format: DecimalFormat,
    pictures: BTreeMap<Box<str>, Result<ParsedNumberPicture>>,
}

impl PictureGroup {
    fn new(format: DecimalFormat) -> Self {
        Self {
            format,
            pictures: BTreeMap::new(),
        }
    }

    fn insert(&mut self, picture: &str) {
        self.pictures
            .entry(picture.into())
            .or_insert_with(|| parse_number_picture(picture, &self.format));
    }
}

#[derive(Default)]
pub(super) struct PreparedNumberPictures {
    default: Option<PictureGroup>,
    named: BTreeMap<Box<str>, PictureGroup>,
}

impl PreparedNumberPictures {
    pub(super) fn compile(sheet: &Stylesheet) -> Self {
        let mut plans = Self::default();
        for expression in sheet
            .prepared
            .expressions
            .values()
            .filter_map(|expr| expr.as_ref().ok())
        {
            for args in expression.literal_arguments("format-number", 1) {
                match args.as_slice() {
                    [picture] => {
                        let group = plans.default.get_or_insert_with(|| {
                            PictureGroup::new(
                                sheet
                                    .decimal_formats
                                    .get(&None)
                                    .cloned()
                                    .unwrap_or_default(),
                            )
                        });
                        group.insert(picture);
                    }

                    [picture, name] => {
                        // Expression text is shared across owners. A prefix can therefore
                        // name several formats; runtime selects their expanded identity.
                        for (declared, format) in sheet.decimal_formats.iter() {
                            let Some(declared) = declared.as_deref() else {
                                continue;
                            };
                            let matches = name.split_once(':').map_or_else(
                                || declared == *name,
                                |(_, local)| {
                                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Each declared key comes from validated decimal-format QNames normalized by expanded_name: either an NCName (no '}' allowed) or '{namespace}local'. An NCName cannot satisfy rsplit_once('}'); a canonical expanded key already starts with '{'. Thus the remaining suffix-match condition implies the removed starts-with condition for every reachable declared key, with no changed parsing, allocation, or output.")]
                                    declared.starts_with('{')
                                        && declared
                                            .rsplit_once('}')
                                            .is_some_and(|(_, candidate)| candidate == local)
                                },
                            );
                            if matches {
                                plans
                                    .named
                                    .entry(declared.into())
                                    .or_insert_with(|| PictureGroup::new(format.clone()))
                                    .insert(picture);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        plans
    }

    pub(super) fn get(
        &self,
        name: Option<&str>,
        picture: &str,
    ) -> Option<Result<(&DecimalFormat, &ParsedNumberPicture)>> {
        let group = match name {
            None => self.default.as_ref()?,
            Some(name) => self.named.get(name)?,
        };
        group.pictures.get(picture).map(|parsed| {
            parsed
                .as_ref()
                .map(|parsed| (&group.format, parsed))
                .map_err(Clone::clone)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_campaign_named_picture_plans_match_local_names_without_crossing_other_names() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
              xmlns:p="urn:p" xmlns:q="urn:q">
              <xsl:decimal-format name="p:n" minus-sign="!"/>
              <xsl:decimal-format name="q:n" minus-sign="?"/>
              <xsl:decimal-format name="p:other"/>
              <xsl:decimal-format name="plain"/>
              <xsl:template match="/">
                <xsl:value-of select="format-number(1, '0', 'p:n')"/>
                <xsl:value-of select="format-number(1, '0.0', 'plain')"/>
              </xsl:template>
            </xsl:stylesheet>"#,
        )
        .expect("valid stylesheet fixture");
        let plans = PreparedNumberPictures::compile(&sheet);
        for (name, minus) in [("{urn:p}n", '!'), ("{urn:q}n", '?')] {
            let (format, _) = plans
                .get(Some(name), "0")
                .expect("planned picture")
                .expect("valid picture");
            assert_eq!(format.minus_sign, minus);
        }
        assert!(plans.get(Some("{urn:p}other"), "0").is_none());
        plans
            .get(Some("plain"), "0.0")
            .expect("planned plain picture")
            .expect("valid plain picture");
        assert!(plans.get(Some("{urn:p}n"), "0.0").is_none());
    }
}
