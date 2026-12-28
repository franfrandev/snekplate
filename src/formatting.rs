//! A whitespace-only formatter. Use lexical tokens verbatim and infer block depth
//! from the existing indentation so formatting never invents or removes a suite.
mod alignment;
pub(crate) mod config;
mod directives;
mod spacing;

use crate::syntax::{Kind, Line, Lines, Token};
pub(crate) use config::Rules;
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

fn gap(tokens: &[Token], i: usize, layout: &Layout) -> &'static str {
    let brackets = &layout.brackets;
    let prev = &tokens[i - 1];
    let next = &tokens[i];
    let (a, b) = (prev.text.as_str(), next.text.as_str());
    if next.kind == Kind::Comment {
        return "  ";
    }
    if layout.rules.compact_power
        && (b == "**" && operand(prev)
            || a == "**" && (operand(next) || matches!(b, "(" | "+" | "-" | "~")))
    {
        return "";
    }
    if matches!(a, "(" | "[" | "{" | "@") || matches!(b, ")" | "]" | "}" | "," | ":") {
        return "";
    }
    if matches!(a, "+" | "-" | "~") {
        // An operator at the start of a line can continue the previous one.
        let binary = i
            .checked_sub(2)
            .map_or(layout.operand, |n| operand(&tokens[n]));
        if !binary {
            return "";
        }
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
        && !(layout.signature && brackets.len() == 1)
    {
        return "";
    }
    " "
}

#[derive(Default)]
struct Layout {
    rules: Rules,
    indents: Vec<usize>,
    brackets: Vec<char>,
    signature: bool,
    backslash: bool,
    /// Whether the statement so far ends with a value, ignoring comments.
    operand: bool,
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
            self.operand = false;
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
            if self.signature && self.rules.indent_multiline_signatures {
                depth += 1;
            }
        }
        // Avoid expanding a run of unmatched brackets into arbitrarily large edits.
        if depth > 256 {
            return None;
        }
        let mut text = unit.repeat(depth);
        for (i, t) in tokens.iter().enumerate() {
            if i > 0 {
                text.push_str(gap(tokens, i, self));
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
        if let Some(t) = tokens
            .iter()
            .rfind(|t| t.kind != Kind::Comment && t.text != "\\")
        {
            self.operand = operand(t);
        }
        if line.in_triple_string() {
            // Leading and trailing whitespace here can be part of a literal.
            return Some(raw.to_owned());
        }
        if tokens.last()?.kind == Kind::Comment {
            if let Some(space) = self.rules.space_after_pragma_hash
                && first.kind == Kind::Comment
                && first.col == 0
                && let Some(directive) = text.strip_prefix('#')
                && directive.split_whitespace().next() == Some("pragma")
            {
                let offset = text.len() - directive.trim_start_matches([' ', '\t']).len();
                text.replace_range(1..offset, if space { " " } else { "" });
            }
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
pub fn format(lines: &Lines, options: &FormattingOptions, rules: Rules) -> Vec<TextEdit> {
    let unit = if options.insert_spaces {
        " ".repeat(options.tab_size.clamp(1, 16) as usize)
    } else {
        "\t".into()
    };
    let mut layout = Layout {
        rules,
        indents: vec![0],
        ..Layout::default()
    };
    let trim = options.trim_trailing_whitespace.unwrap_or(true);
    let mut statement_ends = Vec::with_capacity(lines.len());
    let mut formatted = Vec::with_capacity(lines.len());
    for line in lines {
        let Some(text) = layout.line(line, &unit, trim) else {
            return vec![];
        };
        formatted.push(text);
        statement_ends
            .push(layout.brackets.is_empty() && !layout.backslash && !line.ends_in_triple_string());
    }
    if statement_ends.last() != Some(&true) {
        return vec![];
    }
    let skipped = directives::preserve(lines, &mut formatted, &statement_ends);
    alignment::align(lines, &mut formatted, &skipped, &statement_ends, &rules);
    let newline = if lines[0].raw.ends_with('\r') {
        "\r\n"
    } else {
        "\n"
    };
    let mut gaps = rules
        .top_level_blank_lines
        .map(|count| spacing::gaps(lines, &statement_ends, &skipped, count.into()))
        .unwrap_or_default()
        .into_iter()
        .peekable();
    let separator = newline.repeat(rules.top_level_blank_lines.unwrap_or_default().into());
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
    for (n, mut text) in formatted.into_iter().take(last + 1).enumerate() {
        // Merge a changed gap with its following line so edits never overlap.
        let mut start = n;
        if let Some(gap) = gaps.peek().filter(|gap| gap.start <= n) {
            if n < gap.end {
                continue;
            }
            start = gap.start;
            text.insert_str(0, &separator);
            gaps.next();
        }
        let mut original = lines[n].raw.trim_end_matches('\r');
        let tail;
        let mut to = n;
        if n == last {
            to = lines.len() - 1;
            if last < to {
                tail = lines[n..]
                    .iter()
                    .map(|l| l.raw.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                original = &tail;
            }
            if n < to || options.insert_final_newline == Some(true) && !text.is_empty() {
                text.push_str(newline);
            }
        }
        if start != n || original != text {
            edits.push(TextEdit::new(
                Range::new(Position::new(start as u32, 0), end(to)),
                text,
            ));
        }
    }
    edits
}
