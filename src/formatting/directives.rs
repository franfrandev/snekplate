use crate::syntax::{Kind, Lines};

/// Preserve whole statements so an inline directive on the closing line
/// also protects the opening line and all continuations.
pub(super) fn preserve(lines: &Lines, formatted: &mut [String], ends: &[bool]) -> Vec<bool> {
    let mut skipped = vec![false; lines.len()];
    let mut start = 0;
    let mut pending = false;
    for (n, line) in lines.iter().enumerate() {
        let comment = line
            .tokens
            .last()
            .filter(|t| t.kind == Kind::Comment)
            .map(|t| t.text.trim_end());
        let standalone = line.tokens.len() == 1 && comment.is_some();
        let directive = comment == Some("# fmt: skip")
            || standalone && comment == Some("# fmt: skip-next-line");
        pending |= directive;
        if !ends[n] {
            continue;
        }

        // A standalone directive stays pending across blank lines and comments.
        let trivia = start == n && (standalone || line.tokens.is_empty());
        if directive || pending && !trivia {
            for i in start..=n {
                let raw = lines[i].raw.strip_suffix('\r').unwrap_or(&lines[i].raw);
                if i == start {
                    // Keep the statement in the same suite as its siblings.
                    let text = &mut formatted[i];
                    text.truncate(text.len() - text.trim_start_matches([' ', '\t']).len());
                    text.push_str(raw.trim_start_matches([' ', '\t']));
                } else {
                    raw.clone_into(&mut formatted[i]);
                }
                skipped[i] = true;
            }
            pending = trivia;
        }
        start = n + 1;
    }
    skipped
}
