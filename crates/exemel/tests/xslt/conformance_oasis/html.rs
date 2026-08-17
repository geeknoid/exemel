use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
enum Token {
    Start(String, BTreeMap<String, String>, bool),
    End(String, bool),
    Text(String, bool),
    Comment(String),
    Instruction(String),
    Declaration(Vec<String>),
}

fn entity_text(value: &str) -> Option<String> {
    let mut result = String::new();
    let mut rest = value;
    while let Some(index) = rest.find('&') {
        result.push_str(&rest[..index]);
        rest = &rest[index..];
        if rest.starts_with("&{") {
            result.push('&');
            rest = &rest[1..];
            continue;
        }
        let Some(end) = rest.find(';').filter(|end| *end < 16) else {
            result.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let ch = match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => '\u{a0}',
            "copy" => '©',
            "oacute" => 'ó',
            "Egrave" => 'È',
            "alpha" => 'α',
            "Psi" => 'Ψ',
            name if name.starts_with("#x") || name.starts_with("#X") => {
                char::from_u32(u32::from_str_radix(&name[2..], 16).ok()?)?
            }
            name if name.starts_with('#') => char::from_u32(name[1..].parse().ok()?)?,
            _ => return None,
        };
        result.push(ch);
        rest = &rest[end + 1..];
    }
    result.push_str(rest);
    Some(result)
}

fn words(mut value: &str) -> Option<Vec<String>> {
    let mut result = Vec::new();
    while !value.trim_start().is_empty() {
        value = value.trim_start();
        if value.starts_with(['"', '\'']) {
            let quote = value.chars().next()?;
            let end = value[1..].find(quote)? + 1;
            result.push(value[..=end].to_owned());
            value = &value[end + 1..];
        } else {
            let end = value.find(char::is_whitespace).unwrap_or(value.len());
            result.push(value[..end].to_ascii_lowercase());
            value = &value[end..];
        }
    }
    Some(result)
}

fn start_tag(mut value: &str) -> Option<(String, BTreeMap<String, String>, bool)> {
    let empty = value.ends_with('/');
    value = value.strip_suffix('/').unwrap_or(value).trim();
    let end = value.find(char::is_whitespace).unwrap_or(value.len());
    let name = value[..end].to_owned();
    if name.is_empty() {
        return None;
    }
    let element = name.to_ascii_lowercase();
    value = &value[end..];
    let mut attributes = BTreeMap::new();
    while !value.trim_start().is_empty() {
        value = value.trim_start();
        let end = value
            .find(|ch: char| ch.is_whitespace() || ch == '=')
            .unwrap_or(value.len());
        if end == 0 {
            return None;
        }
        let name = &value[..end];
        value = value[end..].trim_start();
        let attribute = if let Some(after) = value.strip_prefix('=') {
            value = after.trim_start();
            if value.starts_with(['"', '\'']) {
                let quote = value.chars().next()?;
                let end = value[1..].find(quote)? + 1;
                let result = entity_text(&value[1..end])?;
                value = &value[end + 1..];
                result
            } else {
                let end = value.find(char::is_whitespace).unwrap_or(value.len());
                let result = entity_text(&value[..end])?;
                value = &value[end..];
                result
            }
        } else {
            let name = name.to_ascii_lowercase();
            if boolean(&element, &name) {
                name
            } else {
                String::new()
            }
        };
        if attributes.insert(name.to_owned(), attribute).is_some() {
            return None;
        }
    }
    Some((name, attributes, empty))
}

fn void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "basefont"
            | "br"
            | "col"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "isindex"
            | "link"
            | "meta"
            | "param"
    )
}

fn boolean(element: &str, attribute: &str) -> bool {
    match attribute {
        "checked" => element == "input",
        "compact" => matches!(element, "dir" | "dl" | "menu" | "ol" | "ul"),
        "declare" => element == "object",
        "defer" => element == "script",
        "disabled" => matches!(
            element,
            "button" | "input" | "optgroup" | "option" | "select" | "textarea"
        ),
        "ismap" => matches!(element, "img" | "input"),
        "multiple" => element == "select",
        "nohref" => element == "area",
        "noresize" => element == "frame",
        "noshade" => element == "hr",
        "nowrap" => matches!(element, "td" | "th"),
        "readonly" => matches!(element, "input" | "textarea"),
        "selected" => element == "option",
        _ => false,
    }
}

fn block(name: &str) -> bool {
    matches!(
        name,
        "html"
            | "head"
            | "body"
            | "address"
            | "blockquote"
            | "center"
            | "div"
            | "dl"
            | "fieldset"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "hr"
            | "isindex"
            | "menu"
            | "noframes"
            | "ol"
            | "p"
            | "pre"
            | "table"
            | "ul"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "td"
            | "th"
            | "li"
            | "dt"
            | "dd"
    )
}

fn block_boundary(token: Option<&Token>) -> bool {
    matches!(token, Some(Token::Start(name, _, true) | Token::End(name, true)) if block(name) || name == "br")
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    let input = input.replace("\r\n", "\n");
    let mut rest = input.strip_prefix('\u{feff}').unwrap_or(&input);
    let mut tokens = Vec::new();
    // Element name, nonempty inherited default namespace, HTML element, preserved text.
    let mut stack: Vec<(String, bool, bool, bool)> = Vec::new();
    while !rest.is_empty() {
        if let Some((name, _, true, _)) = stack.last()
            && matches!(name.as_str(), "script" | "style")
        {
            let closing = format!("</{name}");
            let end = rest.to_ascii_lowercase().find(&closing)?;
            if end != 0 {
                tokens.push(Token::Text(rest[..end].to_owned(), true));
            }
            rest = &rest[end..];
        }
        if !rest.starts_with('<') {
            let end = rest.find('<').unwrap_or(rest.len());
            let text = entity_text(&rest[..end])?;
            if !(text.bytes().all(|byte| byte.is_ascii_whitespace())
                && stack
                    .last()
                    .is_some_and(|frame| frame.2 && frame.0 == "head"))
            {
                tokens.push(Token::Text(
                    text,
                    stack.last().is_some_and(|frame| frame.3 || !frame.2),
                ));
            }
            rest = &rest[end..];
            continue;
        }
        if rest.starts_with("<!--") {
            let end = rest.find("-->")?;
            tokens.push(Token::Comment(rest[4..end].to_owned()));
            rest = &rest[end + 3..];
            continue;
        }
        let mut quote = None;
        let end = rest.char_indices().skip(1).find_map(|(index, ch)| {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                if matches!(ch, '\'' | '"') {
                    quote = Some(ch);
                } else if ch == '>' {
                    return Some(index);
                }
            }
            None
        })?;
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        if let Some(declaration) = tag
            .strip_prefix("!DOCTYPE")
            .or_else(|| tag.strip_prefix("!doctype"))
        {
            tokens.push(Token::Declaration(words(declaration)?));
        } else if tag.starts_with('?') {
            if tag.starts_with("?xml ") {
                return None;
            }
            tokens.push(Token::Instruction(format!("<{tag}>")));
        } else if let Some(name) = tag.strip_prefix('/') {
            let (opened, _, html, _) = stack.pop()?;
            let name = if html {
                name.trim().to_ascii_lowercase()
            } else {
                name.trim().to_owned()
            };
            if name != opened {
                return None;
            }
            tokens.push(Token::End(name, html));
        } else {
            let (mut name, attributes, empty) = start_tag(tag)?;
            let default = attributes.get("xmlns").map_or_else(
                || stack.last().is_some_and(|frame| frame.1),
                |value| !value.is_empty(),
            );
            let html = !default && !name.contains(':');
            if html {
                name.make_ascii_lowercase();
            }
            let mut attributes: BTreeMap<_, _> = attributes
                .into_iter()
                .map(|(key, value)| {
                    (
                        if html && !key.contains(':') {
                            key.to_ascii_lowercase()
                        } else {
                            key
                        },
                        value,
                    )
                })
                .collect();
            if html
                && name == "meta"
                && attributes
                    .get("http-equiv")
                    .is_some_and(|value| value.eq_ignore_ascii_case("content-type"))
            {
                attributes.insert("http-equiv".into(), "content-type".into());
                if let Some(content) = attributes.get_mut("content")
                    && let Some(index) = content.to_ascii_lowercase().find("charset=")
                {
                    content[index + 8..].make_ascii_lowercase();
                }
            }
            let preserve = stack.last().is_some_and(|frame| frame.3)
                || html && matches!(name.as_str(), "pre" | "script" | "style" | "textarea");
            tokens.push(Token::Start(name.clone(), attributes, html));
            if html && void(&name) {
                tokens.push(Token::End(name, true));
            } else if empty {
                if html {
                    return None;
                }
                tokens.push(Token::End(name, html));
            } else {
                stack.push((name, default, html, preserve));
            }
        }
    }
    if !stack.is_empty() {
        return None;
    }
    let mut result = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if let Token::Text(value, false) = token {
            let mut normalized = String::new();
            let mut space = false;
            for ch in value.chars() {
                if ch.is_ascii_whitespace() {
                    space = true;
                } else {
                    if space {
                        normalized.push(' ');
                        space = false;
                    }
                    normalized.push(ch);
                }
            }
            if space {
                normalized.push(' ');
            }
            if index == 0
                || block_boundary(tokens.get(index - 1))
                || matches!(
                    tokens.get(index.wrapping_sub(1)),
                    Some(Token::Declaration(_))
                )
            {
                normalized = normalized.trim_start_matches(' ').to_owned();
            }
            if index + 1 == tokens.len() || block_boundary(tokens.get(index + 1)) {
                normalized = normalized.trim_end_matches(' ').to_owned();
            }
            if !normalized.is_empty() {
                result.push(Token::Text(normalized, false));
            }
        } else {
            result.push(match token {
                Token::Start(n, a, h) => Token::Start(n.clone(), a.clone(), *h),
                Token::End(n, h) => Token::End(n.clone(), *h),
                Token::Text(s, p) => Token::Text(s.clone(), *p),
                Token::Comment(s) => Token::Comment(s.clone()),
                Token::Instruction(s) => Token::Instruction(s.clone()),
                Token::Declaration(words) => Token::Declaration(words.clone()),
            });
        }
    }
    Some(result)
}

pub(super) fn equal(actual: &str, expected: &str) -> bool {
    matches!((tokenize(actual), tokenize(expected)), (Some(actual), Some(expected)) if actual == expected)
}

#[test]
fn comparison_preserves_semantics_and_checks_malformed_output() {
    assert!(equal(
        "<out value=\"ó\">ó</out>",
        "<out value=\"&oacute;\">&oacute;</out>"
    ));
    assert!(!equal(
        "<out value=\"o\">ó</out>",
        "<out value=\"&oacute;\">&oacute;</out>"
    ));
    assert!(!equal(
        "<out value=\"ó\">o</out>",
        "<out value=\"&oacute;\">&oacute;</out>"
    ));
    assert!(equal(
        "<HTML><P>© </P></HTML>",
        "<html>\n<p>&copy;&nbsp;</p>\n</html>"
    ));
    assert!(equal(
        "<head><META http-equiv=\"Content-Type\" content=\"text/html; charset=UTF-8\"></head>",
        "<head>\n<meta content=\"text/html; charset=utf-8\" http-equiv=\"content-type\">\n</head>"
    ));
    assert!(!equal("<a>x</a><a>y</a>", "<a>x</a> <a>y</a>"));
    assert!(equal(
        "<span>one</span><br><span>two</span>",
        "<span>one</span>\n<br>\n<span>two</span>"
    ));
    assert!(!equal("<p>x<b>y</b></p>", "<p>x <b>y</b></p>"));
    assert!(!equal("<script>a < b</script>", "<script>a  < b</script>"));
    assert!(!equal("<pre>a b</pre>", "<pre>a  b</pre>"));
    assert!(!equal("<p> </p>", "<p> </p>"));
    assert!(!equal("<a href=\"wrong\">x</a>", "<a href=\"right\">x</a>"));
    assert!(equal(
        "<option selected></option>",
        "<option selected=\"selected\"></option>"
    ));
    assert!(!equal(
        "<div disabled></div>",
        "<div disabled=\"disabled\"></div>"
    ));
    assert!(!equal("<!--<?p>-->", "<?p>"));
    assert!(!equal(
        "<root xmlns=\"urn:x\"><br></root>",
        "<root xmlns=\"urn:x\"><br/></root>"
    ));
    assert!(!equal(
        "<root xmlns=\"urn:x\"><script>&lt;</script></root>",
        "<root xmlns=\"urn:x\"><script><</script></root>"
    ));
    assert!(!equal(
        "<meta content=\"text/html; charset=utf-8\">",
        "<meta content=\"text/html; charset=utf-16\">"
    ));
    assert!(!equal(
        "<!DOCTYPE html SYSTEM \"a\"><p>x</p>",
        "<!DOCTYPE html SYSTEM \"b\"><p>x</p>"
    ));
}
