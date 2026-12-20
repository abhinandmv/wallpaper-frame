//! A tiny C-family tokenizer shared by the preprocessor and the translator.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Ident,
    Number,
    Punct,
    Str,
    Space,
}

#[derive(Clone, Debug)]
pub(crate) struct Tok {
    pub kind: Kind,
    pub text: String,
    /// Macro names that must not re-expand this token (classic hide set).
    pub hide: Vec<String>,
}

impl Tok {
    pub fn new(kind: Kind, text: impl Into<String>) -> Self {
        Tok { kind, text: text.into(), hide: Vec::new() }
    }
    pub fn ident(text: impl Into<String>) -> Self {
        Tok::new(Kind::Ident, text)
    }
    pub fn is(&self, s: &str) -> bool {
        self.kind != Kind::Space && self.text == s
    }
    pub fn is_ws(&self) -> bool {
        self.kind == Kind::Space
    }
}

const PUNCT3: [&str; 3] = ["<<=", ">>=", "..."];
const PUNCT2: [&str; 21] = [
    "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "++", "--", "+=", "-=", "*=", "/=", "%=",
    "&=", "|=", "^=", "##", "->", "::",
];

/// Tokenizes comment-free source. Whitespace (including newlines) is kept as tokens.
pub(crate) fn lex(src: &str) -> Vec<Tok> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let start = i;
        let kind = if c.is_ascii_whitespace() {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            Kind::Space
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            Kind::Ident
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            // pp-number: digits, letters, dots and exponent signs
            i += 1;
            while i < b.len() {
                let d = b[i];
                let exponent_sign = (d == b'+' || d == b'-') && matches!(b[i - 1], b'e' | b'E') && !src[start..i].starts_with("0x");
                if d.is_ascii_alphanumeric() || d == b'.' || d == b'_' || exponent_sign {
                    i += 1;
                } else {
                    break;
                }
            }
            Kind::Number
        } else if c == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' && b[i] != b'\n' {
                i += 1;
            }
            i = (i + 1).min(b.len());
            Kind::Str
        } else {
            let rest = &src[i..];
            let n = PUNCT3
                .iter()
                .chain(PUNCT2.iter())
                .find(|p| rest.starts_with(**p))
                .map_or_else(|| rest.chars().next().map_or(1, char::len_utf8), |p| p.len());
            i += n;
            Kind::Punct
        };
        out.push(Tok::new(kind, &src[start..i]));
    }
    out
}

pub(crate) fn join(toks: &[Tok]) -> String {
    toks.iter().map(|t| t.text.as_str()).collect()
}

/// Index of the next non-whitespace token at or after `i`.
pub(crate) fn skip_ws(toks: &[Tok], mut i: usize) -> usize {
    while i < toks.len() && toks[i].is_ws() {
        i += 1;
    }
    i
}

/// Given `toks[open]` == "(" (or "[" / "{"), returns the index of the matching closer.
pub(crate) fn matching(toks: &[Tok], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (j, t) in toks.iter().enumerate().skip(open) {
        if t.kind != Kind::Punct {
            continue;
        }
        match t.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits `toks` on top-level commas.
pub(crate) fn split_args(toks: &[Tok]) -> Vec<&[Tok]> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (j, t) in toks.iter().enumerate() {
        if t.kind != Kind::Punct {
            continue;
        }
        match t.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => {
                out.push(&toks[start..j]);
                start = j + 1;
            }
            _ => {}
        }
    }
    if start < toks.len() || !out.is_empty() {
        out.push(&toks[start..]);
    }
    out
}

/// Trims whitespace tokens at both ends.
pub(crate) fn trim(toks: &[Tok]) -> &[Tok] {
    let s = toks.iter().position(|t| !t.is_ws()).unwrap_or(toks.len());
    let e = toks.iter().rposition(|t| !t.is_ws()).map_or(s, |e| e + 1);
    &toks[s..e]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_numbers_punct_and_idents() {
        let t: Vec<String> = lex("a+=1.5e-3f>>=b##c 0x1Fu .5").into_iter().filter(|t| !t.is_ws()).map(|t| t.text).collect();
        assert_eq!(t, ["a", "+=", "1.5e-3f", ">>=", "b", "##", "c", "0x1Fu", ".5"]);
    }
}
