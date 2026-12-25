//! A whitespace-only formatter. Use lexical tokens verbatim and infer block depth
//! from the existing indentation so formatting never invents or removes a suite.
use crate::syntax::{Kind, Line, Lines, Token};
use lsp_types::{FormattingOptions, Position, Range, TextEdit};

fn operand(t: &Token) -> bool {
    match t.kind {
        Kind::Punct => matches!(t.text.as_str(), ")" | "]" | "}"),
        Kind::Keyword => matches!(
            t.text.as_str(),
            "self"
                | "True"
                | "False"
                | "public"
                | "immutable"
                | "transient"
                | "constant"
                | "indexed"
        ),
        _ => true,
    }
}

// The lexer splits a signed exponent (e.g. 1.5e-8) into three tokens. Hex
// integers like 0xDE followed by addition do not have an exponent.
fn exponent(tokens: &[Token], i: usize) -> bool {
    if i == 0 || !matches!(tokens[i].text.as_str(), "+" | "-") {
        return false;
    }
    let prev = &tokens[i - 1];
    let Some(mantissa) = prev.text.strip_suffix(['e', 'E']) else {
        return false;
    };
    let numeric = if mantissa.is_empty() {
        // A decimal such as 1.e-5 has no digits between the dot and e.
        i >= 3 && tokens[i - 2].text == "." && tokens[i - 3].kind == Kind::Number
    } else {
        prev.kind == Kind::Number && mantissa.bytes().all(|b| b.is_ascii_digit() || b == b'_')
    };
    numeric
        && prev.end == tokens[i].col
        && tokens
            .get(i + 1)
            .is_some_and(|next| next.kind == Kind::Number && tokens[i].end == next.col)
}

fn gap(tokens: &[Token], i: usize, brackets: &[char], signature: bool) -> &'static str {
    let prev = &tokens[i - 1];
    let next = &tokens[i];
    let (a, b) = (prev.text.as_str(), next.text.as_str());
    if next.kind == Kind::Comment {
        return "  ";
    }
    if matches!(a, "(" | "[" | "{" | "@") || matches!(b, ")" | "]" | "}" | "," | ":") {
        return "";
    }
    if matches!(a, "+" | "-" | "~") && (i == 1 || !operand(&tokens[i - 2])) {
        return "";
    }
    // A dot can also start a relative import, an ellipsis, or a decimal.
    if b == "." {
        return if operand(prev) || a == "." { "" } else { " " };
    }
    if a == "." {
        return if b == "import" { " " } else { "" };
    }
    // Shift operators are two adjacent punctuation tokens in the lexer.
    if prev.end == next.col && matches!((a, b), ("<", "<") | (">", ">")) {
        return "";
    }
    if matches!(b, "(" | "[") && operand(prev)
        || a == ":" && brackets.last() == Some(&']')
        || prev.end == next.col
            && matches!(prev.kind, Kind::String | Kind::Name)
            && next.kind == Kind::String
        || exponent(tokens, i - 1)
        || exponent(tokens, i)
    {
        return "";
    }
    // Named arguments use x=1, annotated default parameters use x: T = 1.
    if (a == "=" || b == "=")
        && brackets.last() == Some(&')')
        && !(signature && brackets.len() == 1)
    {
        return "";
    }
    " "
}

#[derive(Default)]
struct Layout {
    indents: Vec<usize>,
    brackets: Vec<char>,
    signature: bool,
    backslash: bool,
}

impl Layout {
    fn line(&mut self, line: &Line, unit: &str, trim: bool) -> Option<String> {
        if line.unclosed_string.is_some() && !line.ends_in_triple_string() {
            return None;
        }
        let raw = line.raw.strip_suffix('\r').unwrap_or(&line.raw);
        let tokens = &line.tokens;
        let Some(first) = tokens.first() else {
            return Some(if trim && !line.in_triple_string() {
                String::new()
            } else {
                raw.to_owned()
            });
        };
        let mut depth = self.indents.len() - 1;
        if self.brackets.is_empty() && !self.backslash && !line.in_triple_string() {
            let width = raw
                .chars()
                .take_while(|c| matches!(c, ' ' | '\t'))
                .fold(0, |col, c| {
                    if c == '\t' {
                        col + 8 - col % 8
                    } else {
                        col + 1
                    }
                });
            match self.indents.binary_search(&width) {
                Ok(level) => depth = level,
                Err(level) if level == self.indents.len() || first.kind == Kind::Comment => {
                    depth = level
                }
                // A dedent must land on a previous block boundary.
                Err(_) => return None,
            }
            if first.kind != Kind::Comment {
                self.indents.truncate(depth);
                self.indents.push(width);
                self.signature = first.text == "def";
            }
        } else {
            let closing = tokens
                .iter()
                .take_while(|t| matches!(t.text.as_str(), ")" | "]" | "}"))
                .count();
            depth += self.brackets.len().saturating_sub(closing) + usize::from(self.backslash);
        }
        // Avoid expanding a run of unmatched brackets into arbitrarily large edits.
        if depth > 256 {
            return None;
        }
        let mut text = unit.repeat(depth);
        for (i, t) in tokens.iter().enumerate() {
            if i > 0 {
                text.push_str(gap(tokens, i, &self.brackets, self.signature));
            }
            text.push_str(&t.text);
            if t.kind == Kind::Punct {
                match t.text.as_str() {
                    "(" => self.brackets.push(')'),
                    "[" => self.brackets.push(']'),
                    "{" => self.brackets.push('}'),
                    ")" | "]" | "}" if self.brackets.pop()? != t.text.chars().next()? => {
                        return None;
                    }
                    _ => {}
                }
            }
        }
        self.backslash = tokens.last()?.kind == Kind::Punct && tokens.last()?.text == "\\";
        if line.in_triple_string() {
            // Leading and trailing whitespace here can be part of a literal.
            return Some(raw.to_owned());
        }
        if tokens.last()?.kind == Kind::Comment {
            if trim {
                text.truncate(text.trim_end_matches([' ', '\t']).len());
            }
        } else if !trim && !line.ends_in_triple_string() {
            text.push_str(&raw[raw.trim_end_matches([' ', '\t']).len()..]);
        }
        Some(text)
    }
}

/// Return per-line edits. The last edit also covers any final newline changes.
pub fn format(lines: &Lines, options: &FormattingOptions) -> Vec<TextEdit> {
    let unit = if options.insert_spaces {
        " ".repeat(options.tab_size.clamp(1, 16) as usize)
    } else {
        "\t".into()
    };
    let mut layout = Layout {
        indents: vec![0],
        ..Layout::default()
    };
    let trim = options.trim_trailing_whitespace.unwrap_or(true);
    let mut edits = Vec::new();
    let mut last = lines.len() - 1;
    if options.trim_final_newlines == Some(true) {
        while last > 0 && lines[last].raw.trim().is_empty() {
            last -= 1;
        }
    }
    let end = |n: usize| {
        Position::new(
            n as u32,
            lines[n].raw.trim_end_matches('\r').encode_utf16().count() as u32,
        )
    };
    for (n, line) in lines[..=last].iter().enumerate() {
        let Some(mut text) = layout.line(line, &unit, trim) else {
            return vec![];
        };
        let mut original = line.raw.trim_end_matches('\r').to_owned();
        let mut to = n;
        if n == last {
            to = lines.len() - 1;
            if last < to {
                original = lines[n..]
                    .iter()
                    .map(|l| l.raw.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            if n < to || options.insert_final_newline == Some(true) && !text.is_empty() {
                text.push_str(if lines.first().unwrap().raw.ends_with('\r') {
                    "\r\n"
                } else {
                    "\n"
                });
            }
        }
        if original != text {
            edits.push(TextEdit::new(
                Range::new(Position::new(n as u32, 0), end(to)),
                text,
            ));
        }
    }
    if !layout.brackets.is_empty()
        || layout.backslash
        || lines.last().unwrap().ends_in_triple_string()
    {
        return vec![];
    }
    edits
}
