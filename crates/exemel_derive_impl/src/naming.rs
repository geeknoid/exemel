use core::mem;
pub(super) fn rename(value: &str, rule: &str) -> Result<String, &'static str> {
    let mut words = Vec::new();
    let mut word = String::new();
    let chars: Vec<_> = value.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '_' || ch == '-' {
            if !word.is_empty() {
                words.push(mem::take(&mut word));
            }
        } else {
            if ch.is_uppercase()
                && !word.is_empty()
                && (chars[i - 1].is_lowercase()
                    || chars.get(i + 1).is_some_and(|c| c.is_lowercase()))
            {
                words.push(mem::take(&mut word));
            }
            word.extend(ch.to_lowercase());
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    let title = |word: &str| {
        let mut chars = word.chars();
        chars.next().map_or_else(String::new, |ch| {
            ch.to_uppercase().collect::<String>() + chars.as_str()
        })
    };
    Ok(match rule {
        "lowercase" => value.to_lowercase(),
        "UPPERCASE" => value.to_uppercase(),
        "snake_case" => words.join("_"),
        "SCREAMING_SNAKE_CASE" => words.join("_").to_uppercase(),
        "kebab-case" => words.join("-"),
        "SCREAMING-KEBAB-CASE" => words.join("-").to_uppercase(),
        "PascalCase" => words.iter().map(|w| title(w)).collect(),
        "camelCase" => words
            .iter()
            .enumerate()
            .map(|(i, w)| if i == 0 { w.clone() } else { title(w) })
            .collect(),
        _ => return Err("unsupported rename_all convention"),
    })
}

#[cfg(test)]
mod tests {
    use super::rename;

    #[test]
    fn separators_and_unicode_word_boundaries_do_not_create_empty_words() {
        for (value, rule, expected) in [
            ("__HTTP--response__", "PascalCase", "HttpResponse"),
            ("__HTTP--response__", "camelCase", "httpResponse"),
            ("__HTTP--response__", "kebab-case", "http-response"),
            ("ÉclairHTTPResponse", "snake_case", "éclair_http_response"),
            ("__--", "PascalCase", ""),
            ("", "camelCase", ""),
        ] {
            assert_eq!(rename(value, rule), Ok(String::from(expected)));
        }
    }
}
