//! Our own C-style preprocessor for the Wallpaper Engine shader dialect: includes with cycle
//! protection, object/function-like macros (with `#` and `##`), conditional compilation with a
//! full integer expression evaluator, `#require`, and annotation harvesting (`// [COMBO] {...}`
//! and `uniform ... // {...}`). Output is fully macro-expanded tokens with no directives left.

use crate::lex::{Kind, Tok, join, lex, matching, skip_ws, split_args, trim};
use crate::{ComboInfo, ShaderError};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const MAX_INCLUDE_DEPTH: usize = 32;

#[derive(Clone, Debug)]
struct Macro {
    params: Option<Vec<String>>,
    body: Vec<Tok>,
}

pub(crate) struct Preprocessed {
    pub toks: Vec<Tok>,
    pub combos: Vec<ComboInfo>,
    /// Uniform name -> JSON annotation found on its declaration line.
    pub annotations: HashMap<String, serde_json::Value>,
    pub requires: Vec<String>,
}

pub(crate) struct Preprocessor<'a> {
    macros: HashMap<String, Macro>,
    include_dirs: &'a [PathBuf],
    /// Engine libraries pulled in by `#require <name>`.
    libraries: &'a [(&'a str, &'a str)],
    stack: Vec<PathBuf>,
    /// Files already included: each is included once per stage, like `#pragma once`.
    included: std::collections::HashSet<PathBuf>,
    out: Vec<Tok>,
    combos: Vec<ComboInfo>,
    annotations: HashMap<String, serde_json::Value>,
    requires: Vec<String>,
}

struct Cond {
    active: bool,
    taken: bool,
    parent: bool,
}

impl<'a> Preprocessor<'a> {
    pub fn new(include_dirs: &'a [PathBuf], libraries: &'a [(&'a str, &'a str)]) -> Self {
        Preprocessor {
            macros: HashMap::new(),
            include_dirs,
            libraries,
            stack: Vec::new(),
            included: std::collections::HashSet::new(),
            out: Vec::new(),
            combos: Vec::new(),
            annotations: HashMap::new(),
            requires: Vec::new(),
        }
    }

    /// Defines (or redefines) an object-like macro from text.
    pub fn define(&mut self, name: &str, value: &str) {
        self.macros.insert(name.to_owned(), Macro { params: None, body: trim(&lex(value)).to_vec() });
    }

    /// Feeds a `#define` line body like `NAME(a,b) body`.
    pub fn define_line(&mut self, line: &str) -> Result<(), ShaderError> {
        self.directive_define(line)
    }

    pub fn run(mut self, src: &str, name: &str) -> Result<Preprocessed, ShaderError> {
        self.process(src, name, None)?;
        Ok(Preprocessed { toks: self.out, combos: self.combos, annotations: self.annotations, requires: self.requires })
    }

    fn process(&mut self, src: &str, name: &str, dir: Option<&Path>) -> Result<(), ShaderError> {
        let lines = split_lines(src);
        let mut conds: Vec<Cond> = Vec::new();
        let mut pending = String::new();
        let err = |line: usize, msg: String| ShaderError::Preprocess(format!("{name}:{}: {msg}", line + 1));
        for (ln, (code, comment)) in lines.iter().enumerate() {
            let active = conds.last().is_none_or(|c| c.active);
            let t = code.trim_start();
            if let Some(d) = t.strip_prefix('#') {
                let d = d.trim_start();
                let (word, rest) = d.split_at(d.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(d.len()));
                let rest = rest.trim();
                match word {
                    "if" | "ifdef" | "ifndef" => {
                        let v = if !active {
                            false
                        } else if word == "if" {
                            self.flush(&mut pending);
                            self.eval(rest).map_err(|e| err(ln, e))? != 0
                        } else {
                            let id = rest.split_whitespace().next().unwrap_or("");
                            self.macros.contains_key(id) == (word == "ifdef")
                        };
                        conds.push(Cond { active: v, taken: v, parent: active });
                    }
                    "elif" => {
                        let c = conds.last().ok_or_else(|| err(ln, "#elif without #if".into()))?;
                        let (parent, taken) = (c.parent, c.taken);
                        let v = parent && !taken && {
                            self.flush(&mut pending);
                            self.eval(rest).map_err(|e| err(ln, e))? != 0
                        };
                        let c = conds.last_mut().expect("checked above");
                        c.active = v;
                        c.taken |= v;
                    }
                    "else" => {
                        let c = conds.last_mut().ok_or_else(|| err(ln, "#else without #if".into()))?;
                        c.active = c.parent && !c.taken;
                        c.taken = true;
                    }
                    "endif" => {
                        // a stray #endif is tolerated: some published workshop shaders have one
                        conds.pop();
                    }
                    _ if !active => {}
                    "define" => {
                        self.flush(&mut pending);
                        self.directive_define(rest).map_err(|e| err(ln, e.to_string()))?;
                    }
                    "undef" => {
                        self.flush(&mut pending);
                        self.macros.remove(rest.split_whitespace().next().unwrap_or(""));
                    }
                    "include" => {
                        self.flush(&mut pending);
                        let file = rest.trim_matches(|c| c == '"' || c == '<' || c == '>');
                        self.include(file, dir).map_err(|e| match e {
                            ShaderError::Preprocess(m) => ShaderError::Preprocess(format!("{name}:{}: {m}", ln + 1)),
                            other => other,
                        })?;
                    }
                    "require" => {
                        if !rest.is_empty() && !self.requires.iter().any(|r| r == rest) {
                            self.requires.push(rest.to_owned());
                            if let Some((_, lib)) = self.libraries.iter().find(|(n, _)| *n == rest) {
                                self.flush(&mut pending);
                                self.process(lib, rest, dir)?;
                            }
                        }
                    }
                    "error" => return Err(err(ln, format!("#error {rest}"))),
                    // version/extension/pragma/line carry nothing we need
                    _ => {}
                }
                pending.push('\n');
                continue;
            }
            if !active {
                pending.push('\n');
                continue;
            }
            if let Some(c) = comment {
                self.harvest(code, c);
            }
            pending.push_str(code);
            pending.push('\n');
        }
        if !conds.is_empty() {
            return Err(ShaderError::Preprocess(format!("{name}: unterminated #if")));
        }
        self.flush(&mut pending);
        Ok(())
    }

    fn harvest(&mut self, code: &str, comment: &str) {
        if let Some(p) = comment.find("[COMBO]") {
            let Some(json) = first_json(&comment[p + 7..]) else { return };
            let Some(name) = json.get("combo").and_then(|v| v.as_str()).map(str::to_owned) else { return };
            let default = json.get("default").and_then(json_int).unwrap_or(0);
            if !self.macros.contains_key(&name) {
                self.define(&name, &default.to_string());
            }
            if !self.combos.iter().any(|c| c.name == name) {
                self.combos.push(ComboInfo { name, default, annotation: json });
            }
            return;
        }
        let code = code.trim();
        if !(code.starts_with("uniform") && comment.trim_start().starts_with('{')) {
            return;
        }
        let Some(json) = first_json(comment) else { return };
        let decl = code.split(['[', '=', ';']).next().unwrap_or("");
        if let Some(name) = decl.split_whitespace().last() {
            self.annotations.insert(name.to_owned(), json);
        }
    }

    fn include(&mut self, file: &str, dir: Option<&Path>) -> Result<(), ShaderError> {
        let candidates = dir.into_iter().chain(self.include_dirs.iter().map(PathBuf::as_path));
        let path = candidates
            .map(|d| d.join(file))
            .find(|p| p.is_file())
            .ok_or_else(|| ShaderError::Preprocess(format!("include not found: {file}")))?;
        let canon = path.canonicalize().unwrap_or(path.clone());
        if self.stack.contains(&canon) {
            return Err(ShaderError::Preprocess(format!("include cycle at {file}")));
        }
        if !self.included.insert(canon.clone()) {
            return Ok(());
        }
        if self.stack.len() >= MAX_INCLUDE_DEPTH {
            return Err(ShaderError::Preprocess(format!("includes nested too deeply at {file}")));
        }
        let src = std::fs::read_to_string(&path).map_err(|e| ShaderError::Preprocess(format!("{file}: {e}")))?;
        self.stack.push(canon);
        let r = self.process(&src, file, path.parent());
        self.stack.pop();
        r
    }

    fn directive_define(&mut self, rest: &str) -> Result<(), ShaderError> {
        let toks = lex(rest);
        let Some(name) = toks.first().filter(|t| t.kind == Kind::Ident) else {
            return Err(ShaderError::Preprocess(format!("bad #define: {rest}")));
        };
        // function-like only when "(" touches the name
        if toks.get(1).is_some_and(|t| t.is("(")) {
            let close = matching(&toks, 1).ok_or_else(|| ShaderError::Preprocess(format!("bad #define: {rest}")))?;
            let params = split_args(&toks[2..close])
                .into_iter()
                .map(|a| join(trim(a)))
                .filter(|a| !a.is_empty())
                .collect();
            self.macros.insert(name.text.clone(), Macro { params: Some(params), body: trim(&toks[close + 1..]).to_vec() });
        } else {
            self.macros.insert(name.text.clone(), Macro { params: None, body: trim(&toks[1..]).to_vec() });
        }
        Ok(())
    }

    fn flush(&mut self, pending: &mut String) {
        if pending.is_empty() {
            return;
        }
        let toks = lex(pending);
        pending.clear();
        let expanded = self.expand(toks);
        for t in expanded {
            // keep tokens from different sources apart (`-` + `-1.3` must not become `--1.3`)
            if let Some(prev) = self.out.last()
                && !prev.is_ws()
                && !t.is_ws()
                && lex(&format!("{}{}", prev.text, t.text)).len() != 2
            {
                self.out.push(Tok::new(Kind::Space, " "));
            }
            self.out.push(t);
        }
    }

    /// Macro expansion with hide sets (rescans results together with the rest of the input).
    fn expand(&self, toks: Vec<Tok>) -> Vec<Tok> {
        let mut input: std::collections::VecDeque<Tok> = toks.into();
        let mut out = Vec::new();
        while let Some(t) = input.pop_front() {
            let m = (t.kind == Kind::Ident && !t.hide.contains(&t.text)).then(|| self.macros.get(&t.text)).flatten();
            let Some(m) = m else {
                out.push(t);
                continue;
            };
            match &m.params {
                None => {
                    let mut hide = t.hide.clone();
                    hide.push(t.text.clone());
                    for mut b in m.body.iter().rev().cloned() {
                        b.hide.extend(hide.iter().cloned());
                        input.push_front(b);
                    }
                }
                Some(params) => {
                    let open = input.iter().position(|x| !x.is_ws());
                    let close = open.filter(|&o| input[o].is("(")).and_then(|o| {
                        let mut depth = 0i32;
                        for (j, x) in input.iter().enumerate().skip(o) {
                            if x.kind == Kind::Punct {
                                match x.text.as_str() {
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
                        }
                        None
                    });
                    let (Some(open), Some(close)) = (open, close) else {
                        out.push(t);
                        continue;
                    };
                    let inner: Vec<Tok> = input.range(open + 1..close).cloned().collect();
                    let mut args: Vec<Vec<Tok>> = split_args(&inner).into_iter().map(|a| trim(a).to_vec()).collect();
                    if params.is_empty() && args.len() == 1 && args[0].is_empty() {
                        args.clear();
                    }
                    let mut hide: Vec<String> = t.hide.iter().filter(|h| input[close].hide.contains(h)).cloned().collect();
                    hide.push(t.text.clone());
                    let body = self.substitute(&m.body, params, &args);
                    input.drain(..=close);
                    for mut b in body.into_iter().rev() {
                        b.hide.extend(hide.iter().cloned());
                        input.push_front(b);
                    }
                }
            }
        }
        out
    }

    fn substitute(&self, body: &[Tok], params: &[String], args: &[Vec<Tok>]) -> Vec<Tok> {
        let arg = |name: &str| params.iter().position(|p| p == name).map(|i| args.get(i).cloned().unwrap_or_default());
        let mut out: Vec<Tok> = Vec::new();
        let mut i = 0;
        while i < body.len() {
            let t = &body[i];
            if t.is("#") {
                let j = skip_ws(body, i + 1);
                if let Some(a) = body.get(j).and_then(|n| arg(&n.text)) {
                    out.push(Tok::new(Kind::Str, format!("\"{}\"", join(&a))));
                    i = j + 1;
                    continue;
                }
            }
            if t.is("##") {
                // paste: last non-ws output token with the next operand's first token
                while out.last().is_some_and(Tok::is_ws) {
                    out.pop();
                }
                let j = skip_ws(body, i + 1);
                let mut right = match body.get(j) {
                    Some(n) => arg(&n.text).unwrap_or_else(|| vec![n.clone()]),
                    None => vec![],
                };
                let left = out.pop().map(|l| l.text).unwrap_or_default();
                let first = if right.is_empty() { String::new() } else { right.remove(0).text };
                out.extend(lex(&format!("{left}{first}")));
                out.extend(right);
                i = j + 1;
                continue;
            }
            if let Some(a) = arg(&t.text).filter(|_| t.kind == Kind::Ident) {
                let next_is_paste = body.get(skip_ws(body, i + 1)).is_some_and(|n| n.is("##"));
                if next_is_paste {
                    out.extend(a);
                } else {
                    out.extend(self.expand(a));
                }
            } else {
                out.push(t.clone());
            }
            i += 1;
        }
        out
    }

    fn eval(&self, expr: &str) -> Result<i64, String> {
        // resolve defined(...) before expansion
        let toks = lex(expr);
        let mut pre = Vec::new();
        let mut i = 0;
        while i < toks.len() {
            if toks[i].is("defined") {
                let mut j = skip_ws(&toks, i + 1);
                let paren = toks.get(j).is_some_and(|t| t.is("("));
                if paren {
                    j = skip_ws(&toks, j + 1);
                }
                let name = toks.get(j).map(|t| t.text.clone()).unwrap_or_default();
                let v = self.macros.contains_key(&name);
                if paren {
                    j = skip_ws(&toks, j + 1);
                }
                pre.push(Tok::new(Kind::Number, if v { "1" } else { "0" }));
                i = j + 1;
                continue;
            }
            pre.push(toks[i].clone());
            i += 1;
        }
        let toks: Vec<Tok> = self.expand(pre).into_iter().filter(|t| !t.is_ws()).collect();
        let mut p = ExprParser { toks: &toks, pos: 0 };
        let v = p.ternary()?;
        if p.pos != toks.len() {
            return Err(format!("unexpected `{}` in #if {expr}", toks[p.pos].text));
        }
        Ok(v)
    }
}

/// Integer expression evaluator for `#if`.
struct ExprParser<'t> {
    toks: &'t [Tok],
    pos: usize,
}

impl ExprParser<'_> {
    fn peek(&self) -> Option<&str> {
        self.toks.get(self.pos).map(|t| t.text.as_str())
    }

    fn ternary(&mut self) -> Result<i64, String> {
        let c = self.binary(0)?;
        if self.peek() == Some("?") {
            self.pos += 1;
            let a = self.ternary()?;
            if self.peek() != Some(":") {
                return Err("expected `:`".into());
            }
            self.pos += 1;
            let b = self.ternary()?;
            return Ok(if c != 0 { a } else { b });
        }
        Ok(c)
    }

    fn binary(&mut self, min_prec: u8) -> Result<i64, String> {
        let mut lhs = self.unary()?;
        while let Some(op) = self.peek() {
            let prec = match op {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | "<=" | ">" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if prec < min_prec {
                break;
            }
            let op = op.to_owned();
            self.pos += 1;
            let rhs = self.binary(prec + 1)?;
            lhs = match op.as_str() {
                "||" => i64::from(lhs != 0 || rhs != 0),
                "&&" => i64::from(lhs != 0 && rhs != 0),
                "|" => lhs | rhs,
                "^" => lhs ^ rhs,
                "&" => lhs & rhs,
                "==" => i64::from(lhs == rhs),
                "!=" => i64::from(lhs != rhs),
                "<" => i64::from(lhs < rhs),
                "<=" => i64::from(lhs <= rhs),
                ">" => i64::from(lhs > rhs),
                ">=" => i64::from(lhs >= rhs),
                "<<" => lhs.wrapping_shl(rhs as u32),
                ">>" => lhs.wrapping_shr(rhs as u32),
                "+" => lhs.wrapping_add(rhs),
                "-" => lhs.wrapping_sub(rhs),
                "*" => lhs.wrapping_mul(rhs),
                "/" | "%" if rhs == 0 => return Err("division by zero in #if".into()),
                "/" => lhs.wrapping_div(rhs),
                _ => lhs.wrapping_rem(rhs),
            };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<i64, String> {
        let t = self.toks.get(self.pos).ok_or("unexpected end of #if expression")?;
        self.pos += 1;
        match (t.kind, t.text.as_str()) {
            (_, "!") => Ok(i64::from(self.unary()? == 0)),
            (_, "~") => Ok(!self.unary()?),
            (_, "-") => Ok(self.unary()?.wrapping_neg()),
            (_, "+") => self.unary(),
            (_, "(") => {
                let v = self.ternary()?;
                if self.peek() != Some(")") {
                    return Err("expected `)`".into());
                }
                self.pos += 1;
                Ok(v)
            }
            (Kind::Number, n) => parse_int(n).ok_or_else(|| format!("bad number `{n}` in #if")),
            // identifiers left after expansion are 0, like C
            (Kind::Ident, _) => Ok(0),
            (_, other) => Err(format!("unexpected `{other}` in #if")),
        }
    }
}

/// Evaluates an already macro-expanded constant expression (array sizes).
pub(crate) fn eval_const(toks: &[Tok]) -> Option<i64> {
    let toks: Vec<Tok> = toks.iter().filter(|t| !t.is_ws()).cloned().collect();
    let mut p = ExprParser { toks: &toks, pos: 0 };
    let v = p.ternary().ok()?;
    (p.pos == toks.len()).then_some(v)
}

fn parse_int(n: &str) -> Option<i64> {
    let s = n.trim_end_matches(['u', 'U', 'l', 'L']);
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        return i64::from_str_radix(h, 16).ok();
    }
    s.parse::<i64>().ok().or_else(|| s.trim_end_matches(['f', 'F']).parse::<f64>().ok().map(|f| f as i64))
}

fn json_int(v: &serde_json::Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_bool().map(i64::from)).or_else(|| v.as_str()?.trim().parse().ok())
}

/// Parses the first JSON object in `s`, ignoring anything after it.
pub(crate) fn first_json(s: &str) -> Option<serde_json::Value> {
    let s = &s[s.find('{')?..];
    serde_json::Deserializer::from_str(s).into_iter::<serde_json::Value>().next()?.ok()
}

/// Joins `\` continuations and splits into (code, line comment) pairs with block comments removed.
fn split_lines(src: &str) -> Vec<(String, Option<String>)> {
    let src = src.replace("\r\n", "\n").replace("\\\n", "");
    let mut lines = Vec::new();
    let mut code = String::new();
    let mut comment: Option<String> = None;
    let mut chars = src.chars().peekable();
    let mut in_block = false;
    while let Some(c) = chars.next() {
        if in_block {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                in_block = false;
                code.push(' ');
            } else if c == '\n' {
                lines.push((std::mem::take(&mut code), comment.take()));
            }
            continue;
        }
        match c {
            '\n' => lines.push((std::mem::take(&mut code), comment.take())),
            '/' if chars.peek() == Some(&'/') => {
                let mut text = String::new();
                for d in chars.by_ref() {
                    if d == '\n' {
                        break;
                    }
                    text.push(d);
                }
                comment = Some(text[1..].to_owned());
                lines.push((std::mem::take(&mut code), comment.take()));
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                in_block = true;
            }
            _ => code.push(c),
        }
    }
    lines.push((code, comment));
    lines
}

/// Convenience used by the translator and tests: preprocess a single stage.
pub(crate) fn preprocess(
    src: &str,
    name: &str,
    include_dirs: &[PathBuf],
    defines: &BTreeMap<String, i64>,
    builtins: &[&str],
    libraries: &[(&str, &str)],
) -> Result<Preprocessed, ShaderError> {
    let mut pp = Preprocessor::new(include_dirs, libraries);
    for line in builtins {
        pp.define_line(line)?;
    }
    for (k, v) in defines {
        pp.define(k, &v.to_string());
    }
    pp.run(src, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pp(src: &str, defs: &[(&str, i64)]) -> String {
        let d = defs.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let p = preprocess(src, "test", &[], &d, &[], &[]).unwrap();
        join(&p.toks).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn if_elif_else_with_combo_values() {
        let src = "#if A == 1\none\n#elif A == 2 && defined(B)\ntwo\n#elif !defined(B) || (A * 2 + 1) % 4 == 3\nthree\n#else\nfour\n#endif\n";
        assert_eq!(pp(src, &[("A", 1)]), "one");
        assert_eq!(pp(src, &[("A", 2), ("B", 1)]), "two");
        assert_eq!(pp(src, &[("A", 2)]), "three");
        assert_eq!(pp(src, &[("A", 5), ("B", 0)]), "three");
        assert_eq!(pp(src, &[("A", 4), ("B", 0)]), "four");
    }

    #[test]
    fn nested_inactive_branches_stay_inactive() {
        let src = "#if 0\n#if 1\nx\n#else\ny\n#endif\n#else\nz\n#endif\n#ifdef Q\nq\n#endif\n#ifndef Q\nnq\n#endif";
        assert_eq!(pp(src, &[]), "z nq");
    }

    #[test]
    fn expression_operators() {
        let src = "#if (1 << 3) == 8 && 7 / 2 == 3 && -1 < 0 && (0x10 | 1) == 17 && (2 > 1 ? 5 : 6) == 5 && UNDEFINED == 0 && ~0 == -1\nok\n#endif";
        assert_eq!(pp(src, &[]), "ok");
        let err = preprocess("#if 1 / 0\n#endif", "t", &[], &BTreeMap::new(), &[], &[]);
        assert!(err.is_err());
    }

    #[test]
    fn function_like_macros_paste_and_rescan() {
        let src = "#define CAT(a,b) a##b\n#define TWICE(x) (x + x)\n#define ALIAS g_Texture1\n#define F TWICE\nCAT(g_, Tex) TWICE(ALIAS) F(1) TWICE(TWICE(y))";
        assert_eq!(pp(src, &[]), "g_Tex (g_Texture1 + g_Texture1) (1 + 1) ((y + y) + (y + y))");
    }

    #[test]
    fn self_referential_macro_does_not_loop() {
        assert_eq!(pp("#define x x + 1\nx", &[]), "x + 1");
    }

    #[test]
    fn multiline_macro_invocation_and_continuations() {
        let src = "#define ADD(a, b) a + \\\n b\nADD(1,\n 2)";
        assert_eq!(pp(src, &[]), "1 + 2");
    }

    #[test]
    fn combos_annotations_and_require() {
        let src = "// [COMBO] {\"material\":\"ui\",\"combo\":\"MODE\",\"type\":\"options\",\"default\":2}\n\
            #require LightingV1\n\
            uniform float g_Speed; // {\"material\":\"speed\",\"default\":1.5,\"range\":[0,4]}\n\
            #if MODE == 2\nmode2\n#endif\n#if 0\nuniform float g_Hidden; // {\"material\":\"h\"}\n#endif";
        let p = preprocess(src, "t", &[], &BTreeMap::new(), &[], &[]).unwrap();
        assert_eq!(p.combos.len(), 1);
        assert_eq!(p.combos[0].name, "MODE");
        assert_eq!(p.combos[0].default, 2);
        assert_eq!(p.requires, ["LightingV1"]);
        assert_eq!(p.annotations["g_Speed"]["material"], "speed");
        assert!(!p.annotations.contains_key("g_Hidden"));
        assert!(join(&p.toks).contains("mode2"));
        // a caller-provided combo wins over the default
        let given = BTreeMap::from([("MODE".to_string(), 1)]);
        let p = preprocess(src, "t", &[], &given, &[], &[]).unwrap();
        assert!(!join(&p.toks).contains("mode2"));
    }

    #[test]
    fn block_comments_and_error_directive() {
        assert_eq!(pp("a /* b \n c */ d // e", &[]), "a d");
        assert!(preprocess("#error nope", "t", &[], &BTreeMap::new(), &[], &[]).is_err());
        assert!(preprocess("#if 1\n", "t", &[], &BTreeMap::new(), &[], &[]).is_err());
    }

    #[test]
    fn includes_resolve_and_cycles_are_rejected() {
        let dir = std::env::temp_dir().join(format!("wf-shader-inc-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("common.h"), "#include \"sub/inner.h\"\nfloat common;").unwrap();
        std::fs::write(dir.join("sub/inner.h"), "#ifndef INNER\n#define INNER\nfloat inner;\n#endif").unwrap();
        std::fs::write(dir.join("a.h"), "#include \"b.h\"").unwrap();
        std::fs::write(dir.join("b.h"), "#include \"a.h\"").unwrap();
        let dirs = [dir.clone()];
        let p = preprocess("#include \"common.h\"\n#include \"sub/inner.h\"\nmain", "t", &dirs, &BTreeMap::new(), &[], &[]).unwrap();
        let s = join(&p.toks);
        assert_eq!(s.matches("inner").count(), 1, "{s}");
        assert!(s.contains("common") && s.contains("main"));
        let e = preprocess("#include \"a.h\"", "t", &dirs, &BTreeMap::new(), &[], &[]).err().unwrap();
        assert!(e.to_string().contains("cycle"), "{e}");
        assert!(preprocess("#include \"missing.h\"", "t", &dirs, &BTreeMap::new(), &[], &[]).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
