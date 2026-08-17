use std::fmt::Write as _;

pub(crate) struct Fixture {
    pub stylesheet: String,
    pub input: String,
    pub expected: String,
}

pub(crate) fn fixture(case: &str, width: usize, records: usize) -> Fixture {
    let mut stylesheet = String::from(
        "<xsl:stylesheet version='1.0' xmlns:h='urn:pictures' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'><xsl:output method='text'/>",
    );
    if case == "p13-named" {
        for i in 0..width {
            write!(stylesheet, "<xsl:decimal-format name='d{i}' decimal-separator=',' grouping-separator='.' zero-digit='٠'/>").unwrap();
        }
    }
    stylesheet.push_str("<xsl:template match='/'><xsl:for-each select='r/item'>");
    let mut row = String::new();
    if case == "p13-unused" {
        stylesheet.push_str(
            "<xsl:text>x</xsl:text></xsl:for-each></xsl:template><xsl:template name='unused'>",
        );
        row.push('x');
    }
    for i in 0..width {
        let (picture, name) = match case {
            "p13-repeated" => ("'0.00'".into(), String::new()),
            "p13-named" => (format!("&quot;'p{i}:'٠,٠٠&quot;"), format!(", 'd{i}'")),
            "p13-dynamic" => ("@pattern".into(), String::new()),
            "p13-mixed" if i % 2 == 1 => ("@pattern".into(), String::new()),
            "p13-host" => (format!("h:picture({i})"), String::new()),
            "p13-picture" | "p13-mixed" | "p13-unused" => {
                (format!("&quot;'p{i}:'0.00&quot;"), String::new())
            }
            _ => panic!("unknown picture fixture"),
        };
        write!(stylesheet, "<xsl:value-of select=\"format-number(@v + 0 * {i}, {picture}{name})\"/><xsl:text>;</xsl:text>").unwrap();
        match case {
            "p13-unused" | "p13-host" => {}
            "p13-named" => write!(row, "p{i}:٧,٢٥;").unwrap(),
            "p13-repeated" | "p13-dynamic" => row.push_str("7.25;"),
            "p13-mixed" if i % 2 == 1 => row.push_str("7.25;"),
            _ => write!(row, "p{i}:7.25;").unwrap(),
        }
    }
    if case == "p13-unused" {
        stylesheet.push_str("<xsl:value-of select=\"format-number(1, '0.0.0')\"/><xsl:value-of select=\"format-number(1, '0', 'absent')\"/></xsl:template>");
    } else {
        stylesheet.push_str("</xsl:for-each></xsl:template>");
    }
    stylesheet.push_str("</xsl:stylesheet>");
    Fixture {
        stylesheet,
        input: format!(
            "<r>{}</r>",
            "<item v='7.25' pattern='0.00'/>".repeat(records)
        ),
        expected: row.repeat(records),
    }
}
