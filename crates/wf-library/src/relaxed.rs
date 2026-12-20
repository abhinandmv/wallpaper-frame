//! Lenient JSON: BOM, `//` and `/* */` comments, trailing commas.

use serde_json::Value;

/// Turns relaxed JSON into strict JSON; string contents are never changed.
pub fn clean_json(text: &str) -> String {
    let text = text.trim_start_matches('\u{feff}');
    drop_trailing_commas(&drop_comments(text))
}

/// Cleans `text` with [`clean_json`] and parses it.
pub fn parse_relaxed(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(&clean_json(text))
}

fn drop_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_str = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                // Keep the newline so line numbers in parse errors stay right.
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = '\0';
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                    }
                    if prev == '*' && n == '/' {
                        break;
                    }
                    prev = n;
                }
                out.push(' ');
            }
            _ => out.push(c),
        }
    }
    out
}

fn drop_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_str = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if c == '\\' {
                if let Some(&n) = chars.get(i + 1) {
                    out.push(n);
                }
                i += 1;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == ',' {
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if !matches!(next, Some(']' | '}')) {
                out.push(c);
            }
        } else {
            in_str = c == '"';
            out.push(c);
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bom_comments_and_trailing_commas_are_removed() {
        let text = "\u{feff}{\n // a note\n \"a\": 1, /* inline */ \"b\": [1, 2, ],\n /* multi\n line */ \"c\": {\"d\": true,},\n}";
        assert_eq!(
            parse_relaxed(text).unwrap(),
            json!({"a": 1, "b": [1, 2], "c": {"d": true}})
        );
    }

    #[test]
    fn string_contents_survive_untouched() {
        let text = r#"{
            "link": "http://host/path//x",
            "glob": "a/*b*/c",
            "quote": "say \"hi\" // not a comment",
            "commas": "[1, 2, ]",
            "brace": "x, }",
            "slash": "ends with \\", // real comment
        }"#;
        let v = parse_relaxed(text).unwrap();
        assert_eq!(v["link"], "http://host/path//x");
        assert_eq!(v["glob"], "a/*b*/c");
        assert_eq!(v["quote"], "say \"hi\" // not a comment");
        assert_eq!(v["commas"], "[1, 2, ]");
        assert_eq!(v["brace"], "x, }");
        assert_eq!(v["slash"], "ends with \\");
    }

    #[test]
    fn trailing_comma_before_comment_is_removed() {
        assert_eq!(parse_relaxed("[1, // last\n]").unwrap(), json!([1]));
    }

    #[test]
    fn strict_json_passes_through_and_garbage_still_fails() {
        let strict = r#"{"x":[1,{"y":"z"}]}"#;
        assert_eq!(clean_json(strict), strict);
        assert!(parse_relaxed("{ \"x\": }").is_err());
        assert!(parse_relaxed("/* unterminated").is_err());
    }
}
