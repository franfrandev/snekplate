//! A recovery-oriented lexer. Columns and lengths use LSP UTF-16 units.

use lsp_types::{Position, Range};
use std::sync::Arc;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Kind {
    Name,
    Punct,
    Keyword,
    Number,
    String,
    Comment,
    Decorator,
    Builtin,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub text: String,
    pub col: u32,
    pub end: u32,
    pub kind: Kind,
}

impl Token {
    pub fn range(&self, line: u32) -> Range {
        Range::new(Position::new(line, self.col), Position::new(line, self.end))
    }
}

#[derive(Default, Copy, Clone, PartialEq, Eq, Debug)]
struct State {
    triple: Option<char>,
    depth: usize,
    continued: bool,
}

#[derive(Debug)]
pub struct Line {
    pub raw: String,
    pub tokens: Vec<Token>,
    pub indent: usize,
    // Column of a string opened on this line without its closing quote.
    pub unclosed_string: Option<u32>,
    before: State,
    after: State,
}

impl Line {
    pub fn starts_item(&self) -> bool {
        self.indent == 0
            && self.before.triple.is_none()
            && self
                .tokens
                .first()
                .is_some_and(|t| t.kind != Kind::Punct || t.text == "@")
    }

    pub fn in_triple_string(&self) -> bool {
        self.before.triple.is_some()
    }

    pub fn ends_in_triple_string(&self) -> bool {
        self.after.triple.is_some()
    }

    pub fn continued(&self) -> bool {
        self.after.depth > 0 || self.after.triple.is_some() || self.after.continued
    }
}

macro_rules! keywords {
    ($($word:literal)|+) => {
        pub const KEYWORDS: &[&str] = &[$($word),+];

        fn is_keyword(s: &str) -> bool {
            matches!(s, $($word)|+)
        }
    };
}

keywords! {
        "def" | "struct" | "event" | "error" | "interface" | "flag" | "enum" | "if" | "elif" | "else"
        | "for" | "in" | "return" | "log" | "assert" | "raise" | "break" | "continue" | "pass"
        | "and" | "or" | "not" | "True" | "False" | "import" | "from" | "as" | "extcall"
        | "staticcall" | "implements" | "initializes" | "uses" | "exports" | "self" | "public"
        | "immutable" | "constant" | "transient" | "indexed"
}

/// Vyper reserves these words only where they start a top-level line. Elsewhere they are
/// ordinary names.
fn is_contextual(s: &str) -> bool {
    matches!(
        s,
        "error" | "flag" | "implements" | "initializes" | "uses" | "exports"
    )
}

fn classify(s: &str, top_level: bool) -> Kind {
    match s {
        _ if is_keyword(s) && (top_level || !is_contextual(s)) => Kind::Keyword,
        "bool" | "address" | "decimal" | "Bytes" | "String" | "DynArray" | "HashMap" => {
            Kind::Builtin
        }
        _ if ["uint", "int", "bytes"].iter().any(|prefix| {
            s.strip_prefix(prefix)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        }) =>
        {
            Kind::Builtin
        }
        _ => Kind::Name,
    }
}

fn lex(raw: &str, before: State) -> Line {
    let indent = raw
        .chars()
        .take_while(|c| matches!(c, ' ' | '\t'))
        .map(|c| if c == '\t' { 8 } else { 1 })
        .sum();
    let mut tokens: Vec<Token> = vec![];
    let mut unclosed_string = None;
    let mut state = before;
    state.continued = false;
    let mut rest = raw.strip_suffix('\r').unwrap_or(raw);
    let mut col = 0;
    while let Some(c) = rest.chars().next() {
        let start = rest;
        let kind;
        if state.triple.is_some() || matches!(c, '\'' | '"') {
            let quote = state.triple.unwrap_or(c);
            let triple = if quote == '\'' { "'''" } else { "\"\"\"" };
            if state.triple.is_none() {
                unclosed_string = Some(col);
                if rest.starts_with(triple) {
                    state.triple = Some(quote);
                    rest = &rest[3..];
                } else {
                    rest = &rest[1..];
                }
            }
            while let Some(next) = rest.chars().next() {
                if state.triple.is_some() && rest.starts_with(triple) {
                    state.triple = None;
                    unclosed_string = None;
                    rest = &rest[3..];
                    break;
                }
                rest = &rest[next.len_utf8()..];
                if next == '\\' {
                    if let Some(escaped) = rest.chars().next() {
                        rest = &rest[escaped.len_utf8()..];
                    }
                } else if state.triple.is_none() && next == quote {
                    unclosed_string = None;
                    break;
                }
            }
            kind = Kind::String;
        } else if c.is_whitespace() {
            rest = &rest[c.len_utf8()..];
            col += c.len_utf16() as u32;
            continue;
        } else if c == '#' {
            rest = "";
            kind = Kind::Comment;
        } else if c.is_alphanumeric() || c == '_' {
            rest = rest.trim_start_matches(|x: char| x.is_alphanumeric() || x == '_');
            let word = &start[..start.len() - rest.len()];
            kind = if c.is_ascii_digit() {
                Kind::Number
            } else if tokens.last().is_some_and(|t| t.text == "@") {
                Kind::Decorator
            } else if matches!(word, "b" | "x") && rest.starts_with(['\'', '"']) {
                Kind::String
            } else {
                // Before Vyper 0.5 added errors, `error: uint256` declared a variable.
                let variable = word == "error" && rest.trim_start().starts_with(':');
                classify(word, tokens.is_empty() && indent == 0 && !variable)
            };
        } else {
            // A new top-level declaration recovers from an unclosed expression.
            if tokens.is_empty() && indent == 0 && c == '@' {
                state.depth = 0;
            }
            match c {
                '(' | '[' | '{' => state.depth += 1,
                ')' | ']' | '}' => state.depth = state.depth.saturating_sub(1),
                '\\' => state.continued = true,
                _ => {}
            }
            let n = [
                "**=", "//=", "<<=", ">>=", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=",
                "|=", "&=", "^=", "->", "**", "//", ":=",
            ]
            .iter()
            .find(|p| rest.starts_with(**p))
            .map_or(c.len_utf8(), |p| p.len());
            rest = &rest[n..];
            kind = Kind::Punct;
        }
        if tokens.is_empty()
            && indent == 0
            && before.triple.is_none()
            && matches!(kind, Kind::Keyword | Kind::Name)
        {
            state.depth = 0;
        }
        let text = &start[..start.len() - rest.len()];
        let end = col + text.encode_utf16().count() as u32;
        tokens.push(Token {
            text: text.into(),
            col,
            end,
            kind,
        });
        col = end;
    }
    Line {
        raw: raw.into(),
        tokens,
        indent,
        unclosed_string,
        before,
        after: state,
    }
}

pub type Lines = Vec<Arc<Line>>;

pub fn parse(text: &str) -> Lines {
    let mut state = State::default();
    text.split('\n')
        .map(|s| {
            let line = lex(s, state);
            state = line.after;
            Arc::new(line)
        })
        .collect()
}

pub fn byte_at(s: &str, col: u32) -> Option<usize> {
    let s = s.strip_suffix('\r').unwrap_or(s);
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n == col {
            return Some(i);
        }
        n += c.len_utf16() as u32;
        if n > col {
            return None;
        }
    }
    Some(s.len())
}

/// Apply one change. Relex the suffix only while the incoming lexical state differs.
pub fn edit(lines: &mut Lines, range: Range, text: &str) -> Option<()> {
    let (a, b) = (range.start.line as usize, range.end.line as usize);
    let first = &lines.get(a)?.raw;
    let last = &lines.get(b)?.raw;
    let x = byte_at(first, range.start.character)?;
    let y = byte_at(last, range.end.character)?;
    if (a, x) > (b, y) {
        return None;
    }
    let replacement = format!("{}{}{}", &first[..x], text, &last[y..]);
    let mut state = if a == 0 {
        State::default()
    } else {
        lines[a - 1].after
    };
    let mut idx = a;
    let changed = replacement.split('\n').map(|s| {
        let line = lex(s, state);
        state = line.after;
        idx += 1;
        Arc::new(line)
    });
    drop(lines.splice(a..=b, changed));
    for old in &mut lines[idx..] {
        if old.before == state {
            break;
        }
        let line = lex(&old.raw, state);
        state = line.after;
        *old = Arc::new(line);
    }
    Some(())
}
