//! Complete the identifier under the cursor, including any suffix to its right.
mod kwargs;

use super::{Binding, Document, Globals, Item, Locals, Role, statements};
use crate::builtins::{self, Builtin};
use crate::syntax::{self, Kind, Line, Token};
use lsp_types::{
    CompletionItem, CompletionItemKind as KindOf, CompletionTextEdit, Position, Range, TextEdit,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

struct Suggestions {
    prefix: String,
    range: Range,
    items: BTreeMap<String, CompletionItem>,
}

impl Suggestions {
    fn at(line: &Line, pos: Position) -> Option<(Self, &[Token])> {
        syntax::byte_at(&line.raw, pos.character)?;
        if line.in_triple_string() && line.tokens.first().is_none_or(|t| pos.character <= t.end) {
            return None;
        }
        let mut range = Range::new(pos, pos);
        let mut prefix = String::new();
        let mut end = line.tokens.partition_point(|t| t.end < pos.character);
        // At the boundary in `self.|field`, the dot belongs to the receiver
        // and the whole following name should be replaced.
        if line
            .tokens
            .get(end)
            .is_some_and(|t| t.kind == Kind::Punct && t.end == pos.character)
        {
            end += 1;
        }
        if let Some(t) = line.tokens.get(end).filter(|t| t.col <= pos.character) {
            match t.kind {
                Kind::Comment | Kind::String | Kind::Number => return None,
                Kind::Punct => {}
                _ => {
                    range = t.range(pos.line);
                    let offset = syntax::byte_at(&t.text, pos.character - t.col)?;
                    prefix.push_str(&t.text[..offset]);
                }
            }
        }
        Some((
            Self {
                prefix,
                range,
                items: BTreeMap::new(),
            },
            &line.tokens[..end],
        ))
    }

    fn add(&mut self, label: &str, kind: KindOf, detail: &str) {
        if !label.starts_with(&self.prefix) || self.items.contains_key(label) {
            return;
        }
        // Keep locals and common types above the full list of integer widths.
        let rank = match kind {
            KindOf::VARIABLE => 0,
            KindOf::CLASS
                if matches!(label, "uint256" | "int256" | "address" | "bool" | "bytes32") =>
            {
                1
            }
            KindOf::CLASS => 3,
            KindOf::KEYWORD => 2,
            _ => 1,
        };
        self.items.insert(
            label.into(),
            CompletionItem {
                label: label.into(),
                kind: Some(kind),
                sort_text: Some(format!("{rank}{label}")),
                detail: (!detail.is_empty()).then(|| detail.into()),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
                    self.range,
                    label.into(),
                ))),
                ..CompletionItem::default()
            },
        );
    }

    fn binding(&mut self, label: &str, b: &Binding) {
        let kind = match b.role {
            Role::Variable | Role::Parameter => KindOf::VARIABLE,
            Role::Function => KindOf::FUNCTION,
            Role::Type | Role::Error => KindOf::STRUCT,
            Role::Property => KindOf::FIELD,
            Role::Constant | Role::Immutable => KindOf::CONSTANT,
            Role::Member => KindOf::ENUM_MEMBER,
            Role::Event => KindOf::EVENT,
            Role::Module => KindOf::MODULE,
        };
        self.add(label, kind, &b.ty);
    }

    fn environment(&mut self, owner: &str) {
        if let Some(fields) = builtins::environment(owner) {
            for &(label, ty, _) in fields {
                self.add(label, KindOf::PROPERTY, ty);
            }
        }
    }

    fn types(&mut self) {
        for label in [
            "address", "bool", "decimal", "String", "Bytes", "DynArray", "HashMap",
        ] {
            self.add(label, KindOf::CLASS, "Vyper type");
        }
        for width in 1..=32 {
            for label in [
                format!("uint{}", width * 8),
                format!("int{}", width * 8),
                format!("bytes{width}"),
            ] {
                self.add(&label, KindOf::CLASS, "Vyper type");
            }
        }
    }

    fn builtins(&mut self) {
        for &label in builtins::FUNCTIONS {
            if label.starts_with(&self.prefix)
                && let Some(Builtin::Function(signature, _)) = builtins::function(label)
            {
                self.add(label, KindOf::FUNCTION, &format!("{label}{signature}"));
            }
        }
        for label in ["self", "msg", "block", "tx", "chain"] {
            self.add(label, KindOf::MODULE, "Vyper environment");
        }
        for &label in builtins::CONSTANTS {
            self.add(label, KindOf::CONSTANT, "Vyper constant");
        }
        for &label in syntax::KEYWORDS {
            self.add(label, KindOf::KEYWORD, "");
        }
    }

    fn import_path(
        &mut self,
        before: &[Token],
        imports: impl FnOnce(usize, &[&str]) -> Vec<(String, bool)>,
    ) {
        let path = &before[1..];
        if path.iter().any(|t| t.text == "as") {
            return;
        }
        let from = before[0].text == "from";
        let leaf = path.iter().any(|t| t.text == "import");
        let last = before.last().unwrap();
        if last.kind == Kind::Name {
            self.add(
                if from && !leaf { "import" } else { "as" },
                KindOf::KEYWORD,
                "",
            );
            return;
        }
        let dots = path.iter().take_while(|t| t.text == ".").count();
        if from && dots > 0 && dots == path.len() && self.range.start.character > last.end {
            self.add("import", KindOf::KEYWORD, "");
            return;
        }
        let parts: Vec<_> = path
            .iter()
            .filter(|t| t.kind == Kind::Name)
            .map(|t| t.text.as_str())
            .collect();
        for (label, folder) in imports(dots, &parts) {
            if !folder {
                self.add(&label, KindOf::MODULE, "");
            } else if !leaf {
                self.add(&label, KindOf::FOLDER, "");
            }
        }
    }

    fn members(&mut self, globals: &Globals, owner: &str) {
        for b in globals.0.values().flatten() {
            let (parent, label) = b.key.rsplit_once('.').unwrap_or(("", &b.key));
            if parent == owner {
                self.binding(label, b);
            }
        }
    }
}

impl Item {
    // Replay declarations only in the enclosing function, stopping before
    // the current statement. Blank lines have no statement of their own.
    fn local_names(&self, line: u32, out: &mut Suggestions) {
        let indent = self.lines[line as usize].indent;
        if indent == 0
            || !self.lines[0]
                .tokens
                .first()
                .is_some_and(|t| t.text == "def")
        {
            return;
        }
        let mut locals = Locals::default();
        for s in statements(&self.lines) {
            if s.last().unwrap().line >= line {
                break;
            }
            let level = self.lines[s[0].line as usize].indent;
            locals.enter(level);
            let after = locals.declare(&s, level, false, &mut HashMap::new());
            locals.finish(after);
        }
        locals.enter(indent);
        for (_, scope) in locals.stack.iter().rev() {
            for (label, b) in scope {
                out.binding(label, b);
            }
        }
    }
}

// For an interface cast, use the binding of the constructor before the call.
fn receiver(tokens: &[Token]) -> Option<&Token> {
    let last = tokens.last()?;
    if last.text != ")" {
        return Some(last);
    }
    let mut depth = 0;
    for (i, t) in tokens.iter().enumerate().rev() {
        match t.text.as_str() {
            ")" => depth += 1,
            "(" => {
                depth -= 1;
                if depth == 0 {
                    return tokens.get(i.checked_sub(1)?);
                }
            }
            _ => {}
        }
    }
    None
}

impl Document {
    fn member_names(&self, item: &Item, line: u32, tokens: &[Token], out: &mut Suggestions) {
        let Some(token) = receiver(tokens) else {
            return;
        };
        if token.text == "self" {
            for b in self.globals.0.values().flatten() {
                if !b.key.contains('.') && matches!(b.role, Role::Property | Role::Function) {
                    out.binding(&b.key, b);
                }
            }
            out.environment("self");
            return;
        }
        let Some((_, b, _)) = item
            .sites
            .iter()
            .find(|(r, _, _)| r.start == Position::new(line, token.col))
        else {
            if !tokens.iter().rev().nth(1).is_some_and(|t| t.text == ".") {
                out.environment(&token.text);
            }
            return;
        };
        match b.ty.as_str() {
            "" => return,
            "address" => return out.environment("self"),
            "DynArray" => {
                out.add("append", KindOf::METHOD, "append(value)");
                out.add("pop", KindOf::METHOD, "pop()");
                out.add("extend", KindOf::METHOD, "extend(values), Vyper 0.5");
                return;
            }
            _ => {}
        }
        let (alias, owner) = b.ty.split_once('.').unwrap_or((&b.ty, ""));
        if let Some(Some(module)) = self.modules.0.get(alias) {
            out.members(&module.globals, owner);
            if owner.is_empty() && b.role == Role::Module && module.uri.ends_with(".vy") {
                out.add("__interface__", KindOf::INTERFACE, "Module interface");
                out.add("__at__", KindOf::FUNCTION, "Module interface at an address");
            }
        } else {
            out.members(&self.globals, &b.ty);
        }
    }

    pub fn complete<'a>(
        &'a self,
        pos: Position,
        arguments_only: bool,
        module: impl FnOnce(&str) -> &'a Document,
        imports: impl FnOnce(usize, &[&str]) -> Vec<(String, bool)>,
    ) -> Vec<CompletionItem> {
        let Some((mut out, before)) = self
            .lines
            .get(pos.line as usize)
            .and_then(|l| Suggestions::at(l, pos))
        else {
            return vec![];
        };
        // Words such as `uses` only start a directive when they are keywords.
        let first = before
            .first()
            .filter(|t| t.kind == Kind::Keyword)
            .map_or("", |t| t.text.as_str());
        let last = before.last().map_or("", |t| t.text.as_str());
        if let [at, decorator, open, ..] = before
            && at.text == "@"
            && decorator.text == "override"
            && open.text == "("
        {
            // It takes one argument, the module that declares the abstract method.
            if last == "(" {
                self.overridable(pos.line, &mut out);
            }
            return out.items.into_values().collect();
        }
        if matches!(last, "(" | "," | "")
            && let Some(items) = kwargs::complete(self, &out, module)
        {
            return items;
        }
        // A comma in a list or a parenthesis in a declaration should not
        // automatically open the entire global completion menu.
        if arguments_only {
            return vec![];
        }
        if matches!(first, "from" | "import") {
            out.import_path(before, imports);
        } else if last == "@" {
            for &label in builtins::DECORATORS {
                out.add(label, KindOf::KEYWORD, "Vyper decorator");
            }
        } else if let Some((item, line)) = self.item_at(pos.line) {
            if last == "." {
                self.member_names(item, line, &before[..before.len() - 1], &mut out);
            } else {
                self.names(item, line, first, last, &mut out);
            }
        }
        out.items.into_values().collect()
    }

    /// Offer imported modules, except those named by the method's other decorators.
    fn overridable(&self, line: u32, out: &mut Suggestions) {
        let line = line as usize;
        let decorators = |l: &&Arc<Line>| {
            l.tokens
                .first()
                .is_none_or(|t| t.text == "@" || t.kind == Kind::Comment)
        };
        let above = self.lines[..line].iter().rev().take_while(decorators);
        let below = self.lines[line + 1..].iter().take_while(decorators);
        let used: Vec<_> = above
            .chain(below)
            .filter(|l| l.tokens.get(1).is_some_and(|t| t.text == "override"))
            .filter_map(|l| l.tokens.get(3))
            .map(|t| t.text.as_str())
            .collect();
        for (alias, module) in &self.modules.0 {
            // Interfaces can't declare abstract methods.
            if module.as_ref().is_some_and(|m| m.uri.ends_with(".vy"))
                && !self.globals.0.contains_key(alias)
                && !used.contains(&alias.as_str())
            {
                out.add(alias, KindOf::MODULE, "Imported module");
            }
        }
    }

    fn item_at(&self, mut line: u32) -> Option<(&Item, u32)> {
        for item in &self.items {
            let len = item.lines.len() as u32;
            if line < len {
                return Some((item, line));
            }
            line -= len;
        }
        None
    }

    fn names(&self, item: &Item, line: u32, first: &str, last: &str, out: &mut Suggestions) {
        let directive = matches!(first, "initializes" | "uses" | "exports" | "implements");
        let types = matches!(last, ":" | "->");
        if !types && !directive && last != "log" {
            item.local_names(line, out);
        }
        for (alias, module) in &self.modules.0 {
            if module.is_some() && !self.globals.0.contains_key(alias) {
                out.add(alias, KindOf::MODULE, "Imported module");
            }
        }
        if directive {
            return;
        }
        for b in self.globals.0.values().flatten() {
            if !b.key.contains('.')
                && b.role != Role::Property
                && (!types || b.role == Role::Type)
                && (last != "log" || b.role == Role::Event)
                && !self.modules.0.contains_key(&b.key)
            {
                out.binding(&b.key, b);
                if last == "raise"
                    && b.role == Role::Error
                    && let Some(item) = out.items.get_mut(&b.key)
                {
                    item.sort_text = Some(format!("0{}", b.key));
                }
            }
        }
        if last == "log" {
            return;
        }
        out.types();
        if !types {
            out.builtins();
        } else if last == ":" && !matches!(first, "def" | "for") {
            for label in ["public", "immutable", "constant", "transient", "indexed"] {
                out.add(label, KindOf::KEYWORD, "");
            }
        }
    }
}
