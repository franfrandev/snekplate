use crate::syntax::{Kind, Lines};
use std::ops::Range;

fn definition(lines: &Lines, start: usize, end: usize) -> bool {
    let mut tokens = lines[start..=end]
        .iter()
        .flat_map(|line| &line.tokens)
        .filter(|t| t.kind != Kind::Comment && t.text != "\\");
    let Some(keyword) = tokens.next() else {
        return false;
    };
    if !tokens
        .next()
        .is_some_and(|t| matches!(t.kind, Kind::Name | Kind::Builtin))
    {
        return false;
    }
    match keyword.text.as_str() {
        "def" if tokens.next().is_some_and(|t| t.text == "(") => {
            // Parameter annotations, including tuple types, may contain colons
            // and closing parentheses before the header is complete.
            let mut depth = 1;
            for token in tokens {
                match token.text.as_str() {
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    ":" if depth == 0 => return true,
                    _ => {}
                }
            }
            false
        }
        "event" | "error" | "struct" | "interface" | "flag" | "enum" => {
            tokens.next().is_some_and(|t| t.text == ":")
        }
        _ => false,
    }
}

/// Each range covers the blank lines to replace before a definition. An empty
/// range inserts space at the beginning of the first attached comment or decorator.
pub(super) fn gaps(
    lines: &Lines,
    ends: &[bool],
    skipped: &[bool],
    count: usize,
) -> Vec<Range<usize>> {
    let mut gaps = Vec::new();
    let mut next = 0;
    let mut decorator = None;
    for (end, &finished) in ends.iter().enumerate() {
        if !finished {
            continue;
        }
        let start = next;
        next = end + 1;
        let line = &lines[start];
        let Some(first) = line.tokens.first().filter(|t| t.kind != Kind::Comment) else {
            continue;
        };
        if line.indent == 0 && first.text == "@" {
            decorator.get_or_insert(start);
            continue;
        }
        let mut anchor = decorator.take().unwrap_or(start);
        if line.indent != 0
            || !definition(lines, start, end)
            || skipped[anchor..=end].contains(&true)
        {
            continue;
        }

        // Keep adjacent top-level comments attached. A separated heading may
        // introduce an entire section, so leave its spacing alone.
        let comment = |n: usize| {
            lines[n]
                .tokens
                .first()
                .is_some_and(|t| t.kind == Kind::Comment)
        };
        while anchor > 0 && lines[anchor - 1].indent == 0 && comment(anchor - 1) {
            anchor -= 1;
        }
        let mut from = anchor;
        while from > 0 && lines[from - 1].tokens.is_empty() {
            from -= 1;
        }
        if from > 0 && !comment(from - 1) && anchor - from != count {
            gaps.push(from..anchor);
        }
    }
    gaps
}
