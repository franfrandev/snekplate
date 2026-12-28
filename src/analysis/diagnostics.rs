//! Conservative checks over the same snapshots as navigation. Avoid guessing
//! the types of arbitrary expressions or treating unbound bare names as errors.
use super::{Access, Document, Kind, Role, Word, header, name, statements};
use crate::builtins;
use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position, Range};
use std::collections::{HashMap, HashSet};

fn error(range: Range, code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        range,
        severity: Some(DiagnosticSeverity::ERROR),
        source: Some("snekplate".into()),
        code: Some(NumberOrString::String(code.into())),
        message: message.into(),
        ..Diagnostic::default()
    }
}

fn delimiters(s: &[Word<'_>], out: &mut Vec<Diagnostic>) -> bool {
    let start = out.len();
    let mut stack = Vec::new();
    for &w in s.iter().filter(|w| w.token.kind == Kind::Punct) {
        match w.token.text.as_str() {
            "(" => stack.push((w, ")")),
            "[" => stack.push((w, "]")),
            "{" => stack.push((w, "}")),
            close @ (")" | "]" | "}") => match stack.pop() {
                None => out.push(error(
                    w.span(),
                    "unexpected-close",
                    format!("Unexpected '{close}'"),
                )),
                Some((_, expected)) if expected != close => out.push(error(
                    w.span(),
                    "mismatched-close",
                    format!("Expected '{expected}', found '{close}'"),
                )),
                _ => {}
            },
            _ => {}
        }
    }
    for (open, expected) in stack {
        out.push(error(
            open.span(),
            "unclosed-delimiter",
            format!("Missing closing '{expected}'"),
        ));
    }
    out.len() == start
}

/// Return the colon of a header that requires an indented body.
fn check_statement(s: &[Word<'_>], out: &mut Vec<Diagnostic>) -> Option<Range> {
    if !delimiters(s, out) {
        return None;
    }
    let first = name(s, 0);
    let last = s.last().unwrap();
    let declaration = s[0].token.kind == Kind::Keyword
        && matches!(
            first,
            "def" | "struct" | "event" | "interface" | "flag" | "enum"
        );
    if declaration && !s.get(1).is_some_and(|w| w.token.kind == Kind::Name) {
        out.push(error(
            s[0].span(),
            "missing-name",
            format!("Expected a name after '{first}'"),
        ));
        return None;
    }
    if first == "def" && name(s, 2) != "(" {
        out.push(error(
            s[1].span(),
            "missing-parameters",
            "Expected a parameter list after the function name",
        ));
        return None;
    }
    if declaration || matches!(first, "if" | "elif" | "else" | "for") {
        let mut depth = 0;
        // A loop variable can itself have a type annotation before "in".
        let mut in_header = first != "for";
        for w in s {
            match w.token.text.as_str() {
                "in" => in_header = true,
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                ":" if depth == 0 && in_header => {
                    return (w.span() == last.span()).then(|| w.span());
                }
                _ => {}
            }
        }
        out.push(error(
            last.span(),
            "missing-colon",
            format!("Expected ':' after the {first} header"),
        ));
    } else if last.token.kind == Kind::Punct
        && super::is_assignment(&last.token.text)
        && last.token.text != ":="
    {
        out.push(error(
            last.span(),
            "missing-value",
            format!("Expected a value after '{}'", last.token.text),
        ));
    } else if s.len() == 2 && name(s, 1) == ":" && s[0].token.kind == Kind::Name {
        out.push(error(
            last.span(),
            "missing-type",
            "Expected a type after ':'",
        ));
    }
    None
}

fn declare(seen: &mut HashMap<String, u32>, key: String, w: Word<'_>, out: &mut Vec<Diagnostic>) {
    let line = w.line + 1;
    let original = seen.entry(key).or_insert(line);
    if *original != line {
        out.push(error(
            w.span(),
            "duplicate-declaration",
            format!("'{}' is already declared on line {original}", w.token.text),
        ));
    }
}

impl Document {
    fn check_strings(&self, out: &mut Vec<Diagnostic>) {
        let mut triple = None;
        for (i, line) in self.lines.iter().enumerate() {
            if !line.ends_in_triple_string() {
                triple = None;
            }
            if let Some(col) = line.unclosed_string {
                let start = Position::new(i as u32, col);
                if line.ends_in_triple_string() {
                    triple = Some(start);
                } else {
                    out.push(error(
                        Range::new(start, Position::new(start.line, col + 1)),
                        "unterminated-string",
                        "Unterminated string literal",
                    ));
                }
            }
        }
        if let Some(start) = triple {
            out.push(error(
                Range::new(start, Position::new(start.line, start.character + 3)),
                "unterminated-string",
                "Unterminated triple-quoted string",
            ));
        }
    }

    fn check_members(&self, s: &[Word<'_>], out: &mut Vec<Diagnostic>) {
        for window in s.windows(3) {
            let [owner, dot, member] = window else {
                unreachable!()
            };
            if dot.token.text != "." || member.token.kind != Kind::Name {
                continue;
            }
            let id = &member.token.text;
            let receiver = &owner.token.text;
            let missing = if receiver == "self" {
                !self.globals.0.contains_key(id)
                    && !builtins::environment("self")
                        .unwrap()
                        .iter()
                        .any(|m| m.0 == id)
            } else if let Some((site, _)) = self.resolve(owner.span().start)
                && site.role == Role::Module
                && let Some(Some(module)) = self.modules.0.get(receiver)
            {
                !module.globals.0.contains_key(id)
                    && !matches!(id.as_str(), "__interface__" | "__at__")
            } else {
                false
            };
            if missing {
                out.push(error(
                    member.span(),
                    "unknown-member",
                    format!("'{receiver}' has no member '{id}'"),
                ));
            }
        }
    }

    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        self.check_strings(&mut out);
        let mut declarations = HashMap::new();
        let mut aliases = HashMap::new();
        for import in self.imports() {
            *aliases.entry(&import.alias).or_insert(0) += 1;
        }
        let mut base = 0u32;
        let mut pending = None;
        for item in &self.items {
            let mut owner = "";
            let mut scopes = Vec::<(usize, HashMap<String, u32>)>::new();
            for mut s in statements(&item.lines) {
                for w in &mut s {
                    w.line += base;
                }
                let first = name(&s, 0);
                let indent = self.lines[s[0].line as usize].indent;
                while scopes.last().is_some_and(|(level, _)| *level > indent) {
                    scopes.pop();
                }
                if let Some((level, range)) = pending.take()
                    && indent <= level
                {
                    out.push(error(range, "missing-body", "Expected an indented block"));
                }
                pending = check_statement(&s, &mut out).map(|range| (indent, range));
                if indent == 0 && matches!(first, "import" | "from") {
                    if let Some(import) = &item.import
                        && let Some(leaf) = s.get(import.leaf)
                    {
                        let alias = *s.last().unwrap();
                        let name = &import.alias;
                        if aliases[name] == 1 && matches!(self.modules.0.get(name), Some(None)) {
                            let mut issue = error(
                                leaf.span(),
                                "unresolved-import",
                                format!("Cannot resolve import '{}'", import.path.join(".")),
                            );
                            issue.severity = Some(DiagnosticSeverity::WARNING);
                            out.push(issue);
                        }
                        declare(&mut declarations, name.clone(), alias, &mut out);
                    } else {
                        out.push(error(
                            s[0].span(),
                            "invalid-import",
                            "Expected a module path and optional alias",
                        ));
                    }
                    continue;
                }
                if (indent == 0 || !owner.is_empty())
                    && let Some((i, key, role, _)) = header(&s, owner)
                    && s[i].token.kind == Kind::Name
                {
                    if indent == 0 && matches!(role, Role::Type | Role::Event) {
                        owner = name(&s, 1);
                    }
                    declare(&mut declarations, key, s[i], &mut out);
                } else if indent > 0
                    && owner.is_empty()
                    && s[0].token.kind == Kind::Name
                    && name(&s, 1) == ":"
                {
                    if scopes.last().is_none_or(|(level, _)| *level < indent) {
                        scopes.push((indent, HashMap::new()));
                    }
                    declare(
                        &mut scopes.last_mut().unwrap().1,
                        first.into(),
                        s[0],
                        &mut out,
                    );
                }
                let mut params = HashSet::new();
                for &w in &s {
                    let id = &w.token.text;
                    if w.token.kind == Kind::Builtin && builtins::type_description(id).is_none() {
                        out.push(error(
                            w.span(),
                            "invalid-type",
                            format!("Invalid Vyper type '{id}'"),
                        ));
                    }
                    if first == "def"
                        && w.token.kind == Kind::Name
                        && let Some((site, _)) = self.resolve(w.span().start)
                        && site.role == Role::Parameter
                        && site.access == Access::Declare
                        && !params.insert(id)
                    {
                        out.push(error(
                            w.span(),
                            "duplicate-parameter",
                            format!("Duplicate parameter '{id}'"),
                        ));
                    }
                }
                self.check_members(&s, &mut out);
            }
            base += item.lines.len() as u32;
        }
        if let Some((_, range)) = pending {
            out.push(error(range, "missing-body", "Expected an indented block"));
        }
        out.sort_by_key(|d| d.range.start);
        out
    }
}
