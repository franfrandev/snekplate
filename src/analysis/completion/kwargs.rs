//! Keyword arguments belong to the innermost call. Look on both sides of
//! the cursor, including when a call is incomplete or spans several lines.
use super::{
    Builtin, CompletionItem, CompletionTextEdit, Document, Kind, KindOf, Role, Suggestions,
    TextEdit, builtins, statements,
};
use crate::analysis::{Access, Word, name};
use lsp_types::Position;
use std::collections::HashSet;

/// Split only at commas at this call's depth. The last argument can be empty.
fn arguments<'a>(tokens: &'a [Word<'a>]) -> impl Iterator<Item = &'a [Word<'a>]> {
    let mut remaining = Some(tokens);
    std::iter::from_fn(move || {
        let s = remaining.take()?;
        let mut depth = 0;
        for (i, w) in s.iter().enumerate() {
            if w.token.kind != Kind::Punct {
                continue;
            }
            match w.token.text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" if depth == 0 => return Some(&s[..i]),
                ")" | "]" | "}" => depth -= 1,
                "," if depth == 0 => {
                    remaining = Some(&s[i + 1..]);
                    return Some(&s[..i]);
                }
                _ => {}
            }
        }
        Some(s)
    })
}

fn enclosing_call(s: &[Word<'_>], cursor: usize) -> Option<usize> {
    let mut stack = Vec::new();
    for (i, w) in s[..cursor].iter().enumerate() {
        if w.token.kind != Kind::Punct {
            continue;
        }
        match w.token.text.as_str() {
            "(" | "[" | "{" => stack.push(i),
            ")" | "]" | "}" => {
                stack.pop()?;
            }
            _ => {}
        }
    }
    let open = stack.pop()?;
    if name(s, open) != "(" {
        return None;
    }
    open.checked_sub(1)
}

type Options<'a> = Vec<(&'a str, &'a str)>;

// The builtin catalog spells optional named arguments as name=default.
// Keep the positional parameters available for ordinary expression completion.
fn builtin_options(label: &str, positional: usize) -> Option<Options<'static>> {
    let Builtin::Function(signature, _) = builtins::function(label)? else {
        return None;
    };
    let params = signature.strip_prefix('(')?.split_once(')')?.0;
    let mut options = vec![];
    let mut required = 0;
    for arg in params.split(", ") {
        if let Some((key, _)) = arg.split_once('=') {
            options.push((key, arg));
        } else if !arg.starts_with('*') {
            required += 1;
        }
    }
    (positional >= required && !options.is_empty()).then_some(options)
}

fn external_options(doc: &Document, decl: Position, positional: usize) -> Option<Options<'_>> {
    let start = decl.line as usize;
    let mut end = start;
    while end + 1 < doc.lines.len() && doc.lines[end].continued() {
        end += 1;
    }
    let headers = statements(&doc.lines[start..=end]);
    let header = headers.first()?;
    // Function parameters are positional. Only call options are named.
    let required = arguments(header.get(3..)?)
        .take_while(|arg| !arg.is_empty() && !arg.iter().any(|w| w.token.text == "="))
        .count();
    if positional < required {
        return None;
    }
    let mut options = vec![("gas", "uint256")];
    let payable = header.last()?.token.text == "payable"
        || doc.lines[..start]
            .iter()
            .rev()
            .filter_map(|line| line.tokens.first().map(|t| (line, t)))
            .take_while(|(_, t)| t.text == "@" || t.kind == Kind::Comment)
            .any(|(l, _)| l.tokens.get(1).is_some_and(|t| t.text == "payable"));
    if payable {
        options.push(("value", "uint256"));
    }
    options.push(("skip_contract_check", "bool"));
    if let Some(i) = header.iter().position(|w| w.token.text == "->") {
        options.push(("default_return_value", name(header, i + 1)));
    }
    Some(options)
}

fn options<'a>(
    doc: &'a Document,
    module: impl FnOnce(&str) -> &'a Document,
    before: &[Word<'_>],
    target: Position,
    positional: usize,
) -> Option<Options<'a>> {
    let Some((site, group)) = doc.resolve(target) else {
        if before
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|w| matches!(w.token.text.as_str(), "." | "def"))
        {
            return None;
        }
        return builtin_options(&before.last()?.token.text, positional);
    };
    if site.access == Access::Declare
        || !matches!(
            site.role,
            Role::Event | Role::Error | Role::Type | Role::Function
        )
    {
        return None;
    }
    let source = group.origin.as_deref().map_or(doc, module);
    let decl = source.declaration_site(&group.key)?.range.start;
    if site.role == Role::Function {
        // Ignore an outer extcall when completing a nested argument expression.
        let mut depth = 0;
        for w in before.iter().rev() {
            match w.token.text.as_str() {
                ")" | "]" => depth += 1,
                "(" | "[" if depth > 0 => depth -= 1,
                _ if depth > 0 => {}
                "extcall" | "staticcall" => return external_options(source, decl, positional),
                "." | "self" => {}
                _ if w.token.kind == Kind::Name => {}
                _ => break,
            }
        }
        return None;
    }
    // Vyper does not allow mixing positional and named event arguments, and errors only
    // take named ones.
    let (item, _) = source.item_at(decl.line)?;
    if positional != 0
        || !matches!(
            item.lines[0].tokens.first()?.text.as_str(),
            "event" | "error" | "struct"
        )
    {
        return None;
    }
    // Item exports retain declaration order, including for imported events.
    Some(
        item.exported
            .iter()
            .filter_map(|(key, role, ty)| {
                if *role != Role::Property || source.globals.lookup(key).is_none() {
                    return None;
                }
                Some((key.split_once('.')?.1, ty.as_str()))
            })
            .collect(),
    )
}

pub(super) fn complete<'a>(
    doc: &'a Document,
    out: &Suggestions,
    module: impl FnOnce(&str) -> &'a Document,
) -> Option<Vec<CompletionItem>> {
    let pos = out.range.start;
    // Include a blank continuation line even if it has no tokens of its own.
    let mut start = pos.line as usize;
    let mut end = start;
    while start > 0 && doc.lines[start - 1].continued() && !doc.lines[start].starts_item() {
        start -= 1;
    }
    while doc.lines[end].continued() && doc.lines.get(end + 1).is_some_and(|l| !l.starts_item()) {
        end += 1;
    }
    let ss = statements(&doc.lines[start..=end]);
    let s = ss.first()?;
    let cursor =
        s.partition_point(|w| (w.line + start as u32, w.token.end) <= (pos.line, pos.character));
    if !matches!(name(s, cursor.checked_sub(1)?), "(" | ",") {
        return None;
    }
    let callee = enclosing_call(s, cursor)?;
    let mut target = s[callee].span().start;
    target.line += start as u32;
    let mut used = HashSet::new();
    let mut positional = 0usize;
    for arg in arguments(&s[callee + 2..]) {
        if arg.is_empty()
            || (arg[0].line + start as u32, arg[0].token.col) == (pos.line, pos.character)
        {
            continue;
        }
        if name(arg, 1) == "=" {
            used.insert(name(arg, 0));
        } else {
            positional += 1;
        }
    }
    let has_equals = name(s, cursor + usize::from(out.range.start != out.range.end)) == "=";
    let choices = options(doc, module, &s[..=callee], target, positional)?;
    let mut items = vec![];
    for (label, detail) in choices {
        if !label.starts_with(&out.prefix) || used.contains(label) {
            continue;
        }
        let text = if has_equals {
            label.to_owned()
        } else {
            format!("{label}=")
        };
        items.push(CompletionItem {
            label: label.to_owned(),
            kind: Some(KindOf::FIELD),
            detail: Some(detail.to_owned()),
            sort_text: Some(format!("{:06}", items.len())),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(out.range, text))),
            ..CompletionItem::default()
        });
    }
    // A positional expression can still be typed in a variadic builtin
    // such as abi_encode. Fall back to normal names for an unmatched prefix.
    if items.is_empty()
        && !out.prefix.is_empty()
        && used.is_empty()
        && !has_equals
        && doc.resolve(target).is_none()
    {
        return None;
    }
    Some(items)
}
