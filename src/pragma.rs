//! Compiler settings written in comments, such as `#pragma version 0.4.3`.
use crate::builtins;
use crate::hover::Documentation;
use crate::syntax::{self, Kind, Lines, Token};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, Position, Range, TextEdit,
};

/// The words of a comment after its `#`, with their byte offsets.
fn split(comment: &str) -> Vec<(usize, &str)> {
    let mut words = vec![];
    let mut rest = comment.strip_prefix('#').unwrap_or(comment).trim_start();
    while !rest.is_empty() {
        let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        words.push((comment.len() - rest.len(), &rest[..len]));
        rest = rest[len..].trim_start();
    }
    words
}

/// The compiler rejects a setting given twice, even under its other name.
fn canonical(name: &str) -> &str {
    match name {
        "venom-experimental" => "experimental-codegen",
        "@version" => "version",
        _ => name,
    }
}

/// The word that names the setting. `# @version` is the older form of `#pragma version`.
fn setting<'a>(words: &[(usize, &'a str)]) -> Option<(usize, &'a str)> {
    match *words {
        [(_, "pragma"), name, ..] => Some(name),
        [name @ (_, "@version"), ..] => Some(name),
        _ => None,
    }
}

fn values(name: &str) -> &'static [(&'static str, &'static str)] {
    match name {
        "optimize" => &[
            ("gas", "Default"),
            ("codesize", ""),
            ("none", ""),
            ("O1", "Vyper 0.5"),
            ("O2", "Vyper 0.5, same as gas"),
            ("O3", "Vyper 0.5"),
            ("Os", "Vyper 0.5, same as codesize"),
        ],
        "evm-version" => &[
            ("prague", "Default since Vyper 0.4.3"),
            ("cancun", ""),
            ("shanghai", ""),
            ("paris", ""),
            ("london", ""),
        ],
        "nonreentrancy" => &[("on", ""), ("off", "Default")],
        _ => &[],
    }
}

/// The range of bytes `start..end` of a token.
fn range(token: &Token, line: u32, start: usize, end: usize) -> Range {
    let column = |byte: usize| token.col + token.text[..byte].encode_utf16().count() as u32;
    Range::new(
        Position::new(line, column(start)),
        Position::new(line, column(end)),
    )
}

/// `None` outside a comment, where ordinary completion applies.
pub fn complete(
    lines: &Lines,
    pos: Position,
    interface: bool,
    installed: impl FnOnce() -> Option<String>,
) -> Option<Vec<CompletionItem>> {
    let line = lines.get(pos.line as usize)?;
    let [token] = &line.tokens[..] else {
        return None;
    };
    if token.kind != Kind::Comment || pos.character <= token.col {
        return None;
    }
    let cursor = syntax::byte_at(&token.text, pos.character - token.col)?;
    let words = split(&token.text);
    let index = words.partition_point(|(start, word)| start + word.len() < cursor);
    let (start, word) = words
        .get(index)
        .filter(|(start, _)| *start <= cursor)
        .copied()
        .unwrap_or((cursor, ""));
    let prefix = &word[..cursor - start];
    let range = range(token, pos.line, start, start + word.len());

    let mut items = vec![];
    let mut add = |label: String, text: String, kind, detail: &str, docs: Option<&str>| {
        if label.starts_with(prefix) {
            items.push(CompletionItem {
                label,
                kind: Some(kind),
                detail: (!detail.is_empty()).then(|| detail.into()),
                documentation: docs.map(|s| lsp_types::Documentation::String(s.into())),
                sort_text: Some(format!("{:02}", items.len())),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(range, text))),
                ..CompletionItem::default()
            });
        }
    };
    let lead = match (index, words.first()) {
        // Offer whole settings until `pragma` is written out. Leave other comments alone.
        (0, _) if words.len() <= 1 && "pragma".starts_with(word) => "pragma ",
        (1, Some((_, "pragma"))) => "",
        _ => {
            let (_, name) = setting(&words[..index])?;
            let position = if name == "@version" { 1 } else { 2 };
            if index != position {
                return Some(vec![]);
            }
            let kind = CompletionItemKind::VALUE;
            if canonical(name) == "version" {
                if let Some(version) = installed() {
                    for operator in ["", "^", ">="] {
                        let value = format!("{operator}{version}");
                        add(value.clone(), value, kind, "Installed Vyper", None);
                    }
                }
            } else {
                for &(value, detail) in values(name) {
                    add(value.into(), value.into(), kind, detail, None);
                }
            }
            return Some(items);
        }
    };
    let used: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(n, _)| *n != pos.line as usize)
        .filter_map(|(_, line)| line.tokens.last().filter(|t| t.kind == Kind::Comment))
        .filter_map(|token| Some(canonical(setting(&split(&token.text))?.1)))
        .collect();
    let end = start + word.len() == token.text.len();
    for &name in builtins::PRAGMAS {
        if canonical(name) != name || used.contains(&name) || interface && name == "nonreentrancy" {
            continue;
        }
        let label = format!("{lead}{name}");
        // Leave the cursor where the value goes.
        let value = end && (name == "version" || !values(name).is_empty());
        let text = format!("{label}{}", if value { " " } else { "" });
        add(
            label,
            text,
            CompletionItemKind::KEYWORD,
            "",
            builtins::pragma(name),
        );
    }
    Some(items)
}

/// Describe the setting if its name is at `pos`.
pub fn hover(token: &Token, pos: Position) -> Option<(Documentation, Range)> {
    let words = split(&token.text);
    let (start, name) = setting(&words)?;
    let range = range(token, pos.line, start, start + name.len());
    if pos < range.start || pos >= range.end {
        return None;
    }
    let description = builtins::pragma(canonical(name))?;
    let signature = if name == "@version" {
        "# @version".into()
    } else {
        format!("#pragma {name}")
    };
    Some((
        Documentation::builtin("pragma", signature, description),
        range,
    ))
}
