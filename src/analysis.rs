//! Single-file binding. Each item stores relative positions so it can move after edits.

use crate::builtins::{self, Builtin};
use crate::syntax::{self, Kind, Line, Lines, Token};
use lsp_types::{Position, Range};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Variable,
    Parameter,
    Property,
    Function,
    Type,
    Event,
    Member,
    Constant,
    Immutable,
}

impl Role {
    /// LSP has no constant token. IntelliJ styles static properties as constants.
    fn semantic_token(self, flags: u32) -> (u32, u32) {
        match self {
            Self::Constant => (Self::Property as u32, flags | STATIC | READONLY),
            // Immutables are set once per deployment.
            Self::Immutable => (Self::Property as u32, flags | READONLY),
            // The other variants are in LEGEND order.
            _ => (self as u32, flags),
        }
    }
}

// Modifier bits follow the order advertised in the semantic token legend.
pub const MODIFIERS: [&str; 4] = ["declaration", "defaultLibrary", "readonly", "static"];
const DECLARATION: u32 = 1;
const DEFAULT_LIBRARY: u32 = 1 << 1;
const READONLY: u32 = 1 << 2;
const STATIC: u32 = 1 << 3;

const KEYWORD: u32 = 7;
const NUMBER: u32 = 8;
const STRING: u32 = 9;
const COMMENT: u32 = 10;
const DECORATOR: u32 = 11;
const OPERATOR: u32 = 12;

pub const LEGEND: [&str; 13] = [
    "variable",
    "parameter",
    "property",
    "function",
    "type",
    "event",
    "enumMember",
    "keyword",
    "number",
    "string",
    "comment",
    "decorator",
    "operator",
];

#[derive(Clone, Debug, Eq, PartialEq)]
struct Binding {
    key: String,
    role: Role,
    ty: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Declare,
    Read,
    Write,
}

#[derive(Clone, Copy)]
struct Word<'a> {
    line: u32,
    token: &'a Token,
}

impl Word<'_> {
    fn span(self) -> Range {
        self.token.range(self.line)
    }
}

type Statement<'a> = Vec<Word<'a>>;

fn name<'a>(s: &[Word<'a>], i: usize) -> &'a str {
    s.get(i).map_or("", |t| &t.token.text)
}

fn statements(lines: &[Arc<Line>]) -> Vec<Statement<'_>> {
    let mut all = Vec::new();
    let mut current = vec![];
    for (n, line) in lines.iter().enumerate() {
        for token in &line.tokens {
            if token.kind != Kind::Comment && token.text != "\\" {
                current.push(Word {
                    line: n as u32,
                    token,
                });
            }
        }
        if !line.continued() && !current.is_empty() {
            all.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        all.push(current);
    }
    all
}

#[derive(Default, Clone, PartialEq, Eq)]
struct Globals(HashMap<String, Option<Binding>>);

impl Globals {
    fn lookup(&self, k: &str) -> Option<&Binding> {
        self.0.get(k)?.as_ref()
    }

    fn insert(&mut self, key: String, role: Role, ty: &str) {
        let b = Binding {
            key: key.clone(),
            role,
            ty: ty.into(),
        };
        // Never choose an arbitrary target for two competing declarations.
        self.0
            .entry(key)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(b));
    }
}

fn header(s: &[Word<'_>], owner: &str) -> Option<(usize, String, Role, String)> {
    let first = name(s, 0);
    let second = name(s, 1);
    let (i, key, role, ty) = match first {
        "def" if !second.is_empty() => (
            1,
            if owner.is_empty() {
                second.into()
            } else {
                format!("{owner}.{second}")
            },
            Role::Function,
            "",
        ),
        "struct" | "flag" | "enum" | "interface" | "event" if !second.is_empty() => (
            1,
            second.into(),
            if first == "event" {
                Role::Event
            } else {
                Role::Type
            },
            second,
        ),
        _ if s[0].token.kind == Kind::Name
            && (second == ":" || (!owner.is_empty() && second.is_empty())) =>
        {
            let mut role = if !owner.is_empty() && second.is_empty() {
                Role::Member
            } else {
                Role::Property
            };
            let mut j = 2;
            while name(s, j + 1) == "(" {
                match name(s, j) {
                    "constant" if owner.is_empty() => role = Role::Constant,
                    "immutable" if owner.is_empty() => role = Role::Immutable,
                    "public" | "transient" | "indexed" => {}
                    _ => break,
                }
                j += 2;
            }
            (
                0,
                if owner.is_empty() {
                    first.into()
                } else {
                    format!("{owner}.{first}")
                },
                role,
                name(s, j),
            )
        }
        _ => return None,
    };
    Some((i, key, role, ty.into()))
}

#[derive(Default)]
struct Item {
    lines: Lines,
    exported: Vec<(String, Role, String)>,
    sites: Vec<(Range, Binding, Access)>,
}

impl Item {
    fn new(lines: Lines) -> Self {
        let mut exported = vec![];
        let ss = statements(&lines);
        if let Some(top) = ss.first()
            && lines[0].indent == 0
            && let Some((_, key, role, ty)) = header(top, "")
        {
            if matches!(role, Role::Type | Role::Event) {
                for sub in &ss[1..] {
                    if let Some((_, field, kind, t)) = header(sub, &key) {
                        exported.push((field, kind, t));
                    }
                }
            }
            exported.push((key, role, ty));
        }
        Self {
            lines,
            exported,
            sites: vec![],
        }
    }

    fn bind(&mut self, globals: &Globals) {
        self.sites.clear();
        let mut scopes: Vec<(usize, HashMap<String, Binding>)> = vec![(0, HashMap::new())];
        let mut owner = "";
        let mut pending = None;
        let ss = statements(&self.lines);
        for s in &ss {
            let indent = self.lines[s[0].line as usize].indent;
            while scopes.last().unwrap().0 > indent {
                scopes.pop();
            }
            if scopes.last().unwrap().0 < indent {
                let mut scope = HashMap::new();
                if let Some((key, value)) = pending.take() {
                    scope.insert(key, value);
                }
                scopes.push((indent, scope));
            }
            pending = None;
            let mut decls = HashMap::new();
            let first = name(s, 0);
            if (indent == 0 || !owner.is_empty())
                && let Some((i, key, role, _)) = header(s, owner)
            {
                if indent == 0 && matches!(role, Role::Type | Role::Event) {
                    owner = name(s, 1);
                }
                if let Some(b) = globals.lookup(&key) {
                    decls.insert(i, b.clone());
                }
            }
            let mut local = |i: usize, role: Role, ty: &str| {
                let p = s[i].span().start;
                let b = Binding {
                    key: format!("#{}:{}", p.line, p.character),
                    role,
                    ty: ty.into(),
                };
                decls.insert(i, b.clone());
                b
            };
            let mut after = None;
            if first == "def" {
                let mut depth = 0i32;
                for i in 2..s.len() {
                    match name(s, i) {
                        "(" | "[" | "{" => depth += 1,
                        ")" | "]" | "}" => depth -= 1,
                        id if depth == 1
                            && s[i].token.kind == Kind::Name
                            && name(s, i + 1) == ":" =>
                        {
                            let b = local(i, Role::Parameter, name(s, i + 2));
                            if owner.is_empty() {
                                scopes[0].1.insert(id.into(), b);
                            }
                        }
                        _ => {}
                    }
                }
            } else if indent > 0 && owner.is_empty() {
                if first == "for" && s.get(1).is_some_and(|w| w.token.kind == Kind::Name) {
                    let ty = if name(s, 2) == ":" { name(s, 3) } else { "" };
                    pending = Some((name(s, 1).to_owned(), local(1, Role::Variable, ty)));
                } else if s[0].token.kind == Kind::Name && name(s, 1) == ":" {
                    after = Some((first.to_owned(), local(0, Role::Variable, name(s, 2))));
                }
            }
            // Match pairs once, even in a long call with many named arguments.
            let mut stack = Vec::new();
            let mut caller = vec![None; s.len()];
            let mut closing = vec![None; s.len()];
            for (i, enclosing) in caller.iter_mut().enumerate() {
                *enclosing = stack.last().copied();
                match name(s, i) {
                    "(" | "[" | "{" => stack.push(i),
                    ")" | "]" | "}" => {
                        if let Some(open) = stack.pop() {
                            closing[open] = Some(i)
                        }
                    }
                    _ => {}
                }
            }
            let mut bound: Vec<Option<Binding>> = vec![None; s.len()];
            for (i, w) in s.iter().enumerate() {
                if w.token.kind != Kind::Name {
                    continue;
                }
                let id = name(s, i);
                let def = decls.get(&i);
                let b = if let Some(d) = def {
                    Some(d)
                } else if i > 0 && name(s, i - 1) == "." {
                    if i < 2 {
                        None
                    } else if name(s, i - 2) == "self" {
                        globals
                            .lookup(id)
                            .filter(|b| matches!(b.role, Role::Function | Role::Property))
                    } else {
                        bound[i - 2]
                            .as_ref()
                            .and_then(|b| globals.lookup(&format!("{}.{id}", b.ty)))
                    }
                } else if i > 0 && matches!(name(s, i - 1), "(" | ",") && name(s, i + 1) == "=" {
                    // Named arguments to struct and event constructors.
                    caller[i]
                        .and_then(|j| j.checked_sub(1))
                        .and_then(|j| bound[j].as_ref())
                        .and_then(|b| globals.lookup(&format!("{}.{id}", b.ty)))
                } else {
                    scopes
                        .iter()
                        .rev()
                        .find_map(|(_, m)| m.get(id))
                        .or_else(|| globals.lookup(id).filter(|b| b.role != Role::Property))
                };
                if let Some(b) = b.cloned() {
                    // Attribute the write to the container in balances[account] += amount.
                    let mut next = i + 1;
                    while name(s, next) == "[" {
                        let Some(close) = closing[next] else { break };
                        next = close + 1;
                    }
                    let access = if def.is_some() {
                        Access::Declare
                    } else if is_assignment(name(s, next)) {
                        Access::Write
                    } else {
                        Access::Read
                    };
                    self.sites.push((w.span(), b.clone(), access));
                    bound[i] = Some(b);
                }
            }
            if let Some((k, b)) = after {
                scopes.last_mut().unwrap().1.insert(k, b);
            }
        }
    }
}

/// `=` or a compound assignment such as `+=`, but not a comparison.
fn is_assignment(op: &str) -> bool {
    op.ends_with('=') && !matches!(op, "==" | "!=" | "<=" | ">=")
}

#[derive(Clone, Copy)]
pub struct Site {
    pub range: Range,
    pub access: Access,
    pub role: Role,
}

#[derive(Default)]
pub struct Document {
    pub version: i32,
    lines: Lines,
    items: Vec<Item>,
    globals: Globals,
    positions: BTreeMap<Position, (Site, usize)>,
    groups: Vec<Vec<Site>>,
    #[cfg(test)]
    pub rebound: usize,
}

impl Document {
    pub fn open(text: &str, version: i32) -> Self {
        let mut d = Self {
            lines: syntax::parse(text),
            version,
            ..Self::default()
        };
        d.rebuild();
        d
    }

    pub fn change(
        &mut self,
        changes: Vec<lsp_types::TextDocumentContentChangeEvent>,
        version: i32,
    ) -> Option<()> {
        if version <= self.version {
            return None;
        }
        let mut next = self.lines.clone();
        for change in changes {
            if let Some(r) = change.range {
                syntax::edit(&mut next, r, &change.text)?;
            } else {
                next = syntax::parse(&change.text);
            }
        }
        self.lines = next;
        self.version = version;
        self.rebuild();
        Some(())
    }

    fn rebuild(&mut self) {
        // Use shared line identity, not hashes of text, to reuse unaffected items.
        let mut old: HashMap<_, _> = self
            .items
            .drain(..)
            .map(|item| (Arc::as_ptr(&item.lines[0]), item))
            .collect();
        let mut globals = Globals::default();
        let mut dirty = vec![];
        let mut start = 0;
        for end in 1..=self.lines.len() {
            if end != self.lines.len() && !self.lines[end].starts_item() {
                continue;
            }
            let part = &self.lines[start..end];
            let cached = old.remove(&Arc::as_ptr(&part[0])).filter(|item| {
                item.lines.len() == part.len()
                    && item.lines.iter().zip(part).all(|(a, b)| Arc::ptr_eq(a, b))
            });
            dirty.push(cached.is_none());
            let item = cached.unwrap_or_else(|| Item::new(part.to_vec()));
            for (key, role, ty) in &item.exported {
                globals.insert(key.clone(), *role, ty);
            }
            self.items.push(item);
            start = end;
        }
        let invalidate = globals != self.globals;
        self.globals = globals;
        self.positions.clear();
        self.groups.clear();
        #[cfg(test)]
        {
            self.rebound = 0;
        }
        let mut keys = HashMap::new();
        let mut base = 0u32;
        for (item, changed) in self.items.iter_mut().zip(dirty) {
            if changed || invalidate {
                item.bind(&self.globals);
                #[cfg(test)]
                {
                    self.rebound += 1;
                }
            }
            for &(mut range, ref b, access) in &item.sites {
                let key = if b.key.starts_with('#') {
                    (base, b.key.as_str())
                } else {
                    (0, b.key.as_str())
                };
                let group = *keys.entry(key).or_insert_with(|| {
                    self.groups.push(vec![]);
                    self.groups.len() - 1
                });
                range.start.line += base;
                range.end.line += base;
                let site = Site {
                    range,
                    access,
                    role: b.role,
                };
                self.positions.insert(range.start, (site, group));
                self.groups[group].push(site);
            }
            base += item.lines.len() as u32;
        }
    }

    fn resolve(&self, p: Position) -> Option<(&Site, &[Site])> {
        let (_, (site, group)) = self.positions.range(..=p).next_back()?;
        (p < site.range.end).then_some((site, &self.groups[*group]))
    }

    pub fn occurrences(&self, p: Position) -> &[Site] {
        self.resolve(p).map_or(&[], |(_, sites)| sites)
    }

    pub fn hover(&self, p: Position, kind: &lsp_types::MarkupKind) -> Option<lsp_types::Hover> {
        if let Some((site, sites)) = self.resolve(p) {
            let declaration = sites.iter().find(|s| s.access == Access::Declare)?;
            return Some(crate::hover::describe(&self.lines, declaration).render(kind, site.range));
        }

        let tokens = &self.lines.get(p.line as usize)?.tokens;
        let i = tokens.partition_point(|t| t.end <= p.character);
        let token = tokens.get(i).filter(|t| t.col <= p.character)?;
        let name = token.text.as_str();
        let value = match token.kind {
            Kind::Name => self.builtin_name(p.line, tokens, i)?.describe(name),
            Kind::Keyword if name == "self" => {
                Builtin::Environment(builtins::environment(name)?).describe(name)
            }
            Kind::Builtin => builtins::type_description(name)?,
            Kind::Decorator => builtins::decorator(name)?,
            _ => return None,
        };
        Some(value.render(kind, token.range(p.line)))
    }

    // Only classify unresolved names. Builtins have no source location to navigate to.
    fn builtin_name<'a>(&self, line: u32, tokens: &'a [Token], i: usize) -> Option<Builtin<'a>> {
        let id = tokens[i].text.as_str();
        let next = tokens.get(i + 1).map(|t| t.text.as_str());

        if tokens[..i].last().is_some_and(|t| t.text == ".") {
            let owner = tokens.get(i.checked_sub(2)?)?;
            let member = builtins::environment(&owner.text)?
                .iter()
                .find(|m| m.0 == id)?;
            if self.positions.contains_key(&Position::new(line, owner.col))
                || (i >= 3 && tokens[i - 3].text == ".")
            {
                return None;
            }
            return Some(Builtin::Property(&owner.text, member));
        }

        match next {
            Some("(") => builtins::function(id),
            Some(".") => builtins::environment(id).map(Builtin::Environment),
            _ => builtins::constant(id),
        }
    }

    pub fn tokens(&self) -> Vec<u32> {
        let mut data = vec![];
        let mut prev = Position::new(0, 0);

        for (line, l) in self.lines.iter().enumerate() {
            for (i, t) in l.tokens.iter().enumerate() {
                let p = Position::new(line as u32, t.col);
                let (kind, flags) = if let Some((s, _)) = self.positions.get(&p) {
                    s.role.semantic_token(if s.access == Access::Declare {
                        DECLARATION
                    } else {
                        0
                    })
                } else {
                    match t.kind {
                        Kind::Name => match self.builtin_name(p.line, &l.tokens, i) {
                            Some(Builtin::Function(..)) => {
                                Role::Function.semantic_token(DEFAULT_LIBRARY)
                            }
                            // IntelliJ renders ordinary variables as plain text.
                            Some(Builtin::Environment(_)) => (KEYWORD, DEFAULT_LIBRARY),
                            Some(Builtin::Property(owner, _)) => {
                                let flags = if owner == "self" { 0 } else { STATIC };
                                Role::Property.semantic_token(DEFAULT_LIBRARY | READONLY | flags)
                            }
                            Some(Builtin::Constant(_)) => {
                                Role::Constant.semantic_token(DEFAULT_LIBRARY)
                            }
                            None => continue,
                        },
                        Kind::Builtin => Role::Type.semantic_token(DEFAULT_LIBRARY),
                        Kind::Keyword => (KEYWORD, 0),
                        Kind::Number => (NUMBER, 0),
                        Kind::String => (STRING, 0),
                        Kind::Comment => (COMMENT, 0),
                        Kind::Decorator => (DECORATOR, 0),
                        Kind::Punct
                            if matches!(
                                t.text.as_str(),
                                "(" | ")" | "[" | "]" | "{" | "}" | "," | ":" | "." | "\\"
                            ) =>
                        {
                            continue;
                        }
                        Kind::Punct => (OPERATOR, 0),
                    }
                };
                data.extend([
                    p.line - prev.line,
                    if p.line == prev.line {
                        p.character - prev.character
                    } else {
                        p.character
                    },
                    t.end - t.col,
                    kind,
                    flags,
                ]);
                prev = p;
            }
        }
        data
    }
}
