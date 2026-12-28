use super::Rules;
use crate::syntax::{Kind, Line, Lines};

#[derive(PartialEq)]
enum Column {
    Type,
    Assignment,
    TypedAssignment,
    Comment,
}

fn declaration(line: &Line, text: &str) -> Option<(Column, usize)> {
    let [name, colon, ty, ..] = line.tokens.as_slice() else {
        return None;
    };
    (matches!(name.kind, Kind::Name | Kind::Builtin)
        && colon.text == ":"
        && (matches!(ty.kind, Kind::Name | Kind::Builtin)
            || matches!(
                ty.text.as_str(),
                "public" | "constant" | "immutable" | "transient" | "("
            ))
        && text.starts_with(&name.text))
    .then_some((Column::Type, name.text.len() + 1))
}

fn assignment(line: &Line, text: &str) -> Option<(Column, usize)> {
    let first = line.tokens.first()?;
    if !matches!(first.kind, Kind::Name | Kind::Builtin) && first.text != "self" {
        return None;
    }
    // Follow the original tokens through normalized spacing. An index can
    // contain strings with '=' or a call with its own keyword arguments.
    let mut rest = text;
    let mut depth = 0;
    let mut column = Column::Assignment;
    for (i, token) in line.tokens.iter().enumerate() {
        rest = rest.trim_start();
        let byte = text.len() - rest.len();
        rest = rest.strip_prefix(&token.text)?;
        match token.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            ":" if i == 1 => column = Column::TypedAssignment,
            "," if depth == 0 => return None,
            "=" if depth == 0 => {
                return (line.tokens.get(i + 1)?.kind != Kind::Comment).then_some((column, byte));
            }
            _ => {}
        }
    }
    None
}

fn comment(line: &Line, text: &str) -> Option<(Column, usize)> {
    let [first, .., last] = line.tokens.as_slice() else {
        return None;
    };
    if last.kind != Kind::Comment || line.in_triple_string() {
        return None;
    }
    // Definition spacing may insert or remove blank lines before these headers.
    if line.indent == 0
        && (first.text == "@"
            || first.kind == Kind::Keyword
                && matches!(
                    first.text.as_str(),
                    "def" | "event" | "error" | "interface" | "enum" | "flag" | "struct"
                ))
    {
        return None;
    }
    let code = text.trim_end().strip_suffix(last.text.trim_end())?;
    Some((Column::Comment, code.len()))
}

/// Group adjacent anchors by indentation and kind. Coupling byte offsets to
/// character widths keeps UTF-8 insertion points separate from the padding.
fn pad_runs(formatted: &mut [String], anchor: impl Fn(usize, &str) -> Option<(Column, usize)>) {
    let mut sites = Vec::new();
    let mut start = 0;
    while start < formatted.len() {
        let mut group = None;
        let mut widest = 0;
        for (i, text) in formatted.iter().enumerate().skip(start) {
            let Some((column, byte)) = anchor(i, text) else {
                break;
            };
            let indent = text.len() - text.trim_start().len();
            let key = (column, indent);
            if group.as_ref().is_some_and(|previous| *previous != key) {
                break;
            }
            group = Some(key);
            let width = text[indent..byte].chars().count();
            widest = widest.max(width);
            sites.push((byte, width));
        }
        // A single pathological line must not expand the entire document.
        if widest <= 256 {
            for (text, &(byte, width)) in formatted[start..].iter_mut().zip(&sites) {
                if width < widest {
                    text.insert_str(byte, &" ".repeat(widest - width));
                }
            }
        }
        start += sites.len().max(1);
        sites.clear();
    }
}

pub(super) fn align(
    lines: &Lines,
    formatted: &mut [String],
    skipped: &[bool],
    ends: &[bool],
    rules: &Rules,
) {
    let single = |i: usize| !skipped[i] && ends[i] && (i == 0 || ends[i - 1]);
    // Each pass sees the columns produced by the previous one.
    if rules.align_declarations {
        pad_runs(formatted, |i, text| {
            single(i).then(|| declaration(&lines[i], text))?
        });
    }
    if rules.align_assignments {
        pad_runs(formatted, |i, text| {
            single(i).then(|| assignment(&lines[i], text))?
        });
    }
    if rules.align_inline_comments {
        pad_runs(formatted, |i, text| {
            (!skipped[i]).then(|| comment(&lines[i], text))?
        });
    }
}
