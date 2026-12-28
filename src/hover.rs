//! Read documentation from the current snapshot only when a client asks for it.
use crate::analysis::{Role, Site};
use crate::syntax::{Kind, Line, Lines};
use lsp_types::{Hover, HoverContents, MarkupContent, MarkupKind, Range};

fn comment(line: &Line) -> Option<&str> {
    let token = line.tokens.last()?;
    (token.kind == Kind::Comment).then(|| token.text.trim_start_matches('#').trim())
}

fn code(line: &Line) -> &str {
    let raw = line.raw.trim_end_matches('\r');
    if let Some(last) = line.tokens.last()
        && last.kind == Kind::Comment
    {
        return raw.trim_end_matches(last.text.as_str()).trim();
    }
    raw.trim()
}

fn statement_end(lines: &Lines, start: usize) -> usize {
    let mut end = start;
    while lines[end].continued() && end + 1 < lines.len() && !lines[end + 1].starts_item() {
        end += 1;
    }
    end
}

// Ignore surrounding ordinary comments and compiler pragmas.
fn tagged(lines: Vec<&str>) -> Vec<&str> {
    lines
        .into_iter()
        .skip_while(|line| !line.starts_with('@') || line.starts_with("@version"))
        .collect()
}

// Accept a docstring only as the first statement of the indented body.
fn body_docs(lines: &Lines, end: usize, indent: usize) -> Vec<&str> {
    let mut comments = Vec::new();
    for (i, line) in lines.iter().enumerate().skip(end + 1) {
        let Some(first) = line.tokens.first() else {
            continue;
        };
        if line.indent <= indent {
            break;
        }
        match first.kind {
            Kind::Comment => comments.push(comment(line).unwrap()),
            Kind::String => {
                let Some(quote) = ["\"\"\"", "'''", "\"", "'"]
                    .into_iter()
                    .find(|q| first.text.starts_with(q))
                else {
                    break;
                };
                let last = statement_end(lines, i);
                let mut doc: Vec<_> = lines[i..=last].iter().map(|l| code(l)).collect();
                doc[0] = doc[0].strip_prefix(quote).unwrap_or(doc[0]);
                let tail = doc.last_mut().unwrap();
                *tail = tail.strip_suffix(quote).unwrap_or(tail);
                return doc;
            }
            _ => break,
        }
    }
    tagged(comments)
}

fn tagged_comments(lines: &Lines, start: usize, end: usize) -> Vec<&str> {
    let mut docs = Vec::new();
    for line in lines[..start].iter().rev() {
        if line.indent != lines[start].indent {
            break;
        }
        match line.tokens.first().map(|t| t.text.as_str()) {
            Some("@") => continue,
            Some(s) if s.starts_with('#') => docs.push(comment(line).unwrap()),
            _ => break,
        }
    }
    docs.reverse();
    let mut docs = tagged(docs);
    docs.extend(comment(&lines[end]).filter(|s| s.starts_with('@')));
    docs
}

fn natspec(lines: Vec<&str>, parameter: Option<&str>) -> String {
    let mut entries: Vec<String> = Vec::new();
    for line in lines.into_iter().map(str::trim).filter(|s| !s.is_empty()) {
        if !line.starts_with('@')
            && let Some(entry) = entries.last_mut()
        {
            entry.push(' ');
            entry.push_str(line);
        } else {
            entries.push(line.to_owned());
        }
    }
    if let Some(name) = parameter {
        entries.retain(|entry| {
            let mut words = entry.split_whitespace();
            words.next() == Some("@param") && words.next() == Some(name)
        });
    }
    entries.join("\n")
}

pub fn describe(lines: &Lines, decl: &Site) -> Documentation {
    let pos = decl.range.start;
    let line = pos.line as usize;
    let parameter = (decl.role == Role::Parameter).then(|| {
        lines[line]
            .tokens
            .iter()
            .find(|t| t.col == pos.character)
            .unwrap()
            .text
            .as_str()
    });
    let mut start = line;
    if parameter.is_some() {
        while start > 0 && lines[start - 1].continued() && !lines[start].starts_item() {
            start -= 1;
        }
    }
    let end = statement_end(lines, start);
    let signature = lines[start..=end]
        .iter()
        .map(|l| code(l))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    let mut docs = tagged_comments(lines, start, end);
    if matches!(
        decl.role,
        Role::Function | Role::Parameter | Role::Type | Role::Event | Role::Error
    ) {
        docs.extend(body_docs(lines, end, lines[start].indent));
    }
    Documentation {
        builtin: None,
        signature,
        description: natspec(docs, parameter),
    }
}

pub struct Documentation {
    builtin: Option<&'static str>,
    signature: String,
    description: String,
}

impl Documentation {
    pub fn builtin(
        category: &'static str,
        signature: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            builtin: Some(category),
            signature: signature.into(),
            description: description.into(),
        }
    }

    pub fn render(self, kind: &MarkupKind, range: Range) -> Hover {
        let value = match kind {
            MarkupKind::Markdown => self.markdown(),
            MarkupKind::PlainText => {
                let mut value = match self.builtin {
                    Some(category) => format!("Vyper builtin {category}\n{}", self.signature),
                    None => self.signature,
                };
                if !self.description.is_empty() {
                    value.push_str("\n\n");
                    value.push_str(&self.description);
                }
                value
            }
        };
        Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: kind.clone(),
                value,
            }),
            range: Some(range),
        }
    }

    fn markdown(&self) -> String {
        // IntelliJ extracts a leading fenced block as the definition.
        let mut signature = self.signature.clone();
        if self.builtin == Some("function") && signature.len() > 76 {
            signature = signature
                .replacen('(', "(\n    ", 1)
                .replace(", ", ",\n    ")
                .replacen(')', "\n)", 1);
        }
        let mut blocks = vec![format!("```vyper\n{signature}\n```")];
        if let Some(category) = self.builtin {
            blocks.push(format!("**Vyper builtin {category}**"));
            if category == "environment" {
                blocks.push(format!("```vyper\n{}\n```", self.description));
            } else {
                blocks.extend(self.description.lines().map(escape));
            }
        } else {
            blocks.extend(self.description.lines().map(markdown_entry));
        }
        blocks.join("\n\n")
    }
}

// Treat source comments as text, especially links, images and HTML.
fn escape(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if "\\`*_{}[]<>#!|~".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn markdown_entry(line: &str) -> String {
    let (tag, body) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let body = body.trim_start();
    match tag {
        "@notice" => escape(body),
        "@dev" => format!("**Developer notes** — {}", escape(body)),
        "@return" | "@returns" => format!("**Returns** — {}", escape(body)),
        "@param" => {
            let (name, text) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                format!("**Parameter** `{name}` — {}", escape(text))
            } else {
                escape(line)
            }
        }
        _ if tag.starts_with('@') => format!("**{}** {}", escape(tag), escape(body)),
        _ => escape(line),
    }
}
