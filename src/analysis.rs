//! Item-level binding against local declarations and imported module snapshots.
//! Each item stores relative positions so it can move after edits.

mod completion;
mod diagnostics;

use crate::builtins::{self, Builtin};
use crate::pragma;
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
    Module,
    Error,
}

impl Role {
    /// Declarations whose indented lines are members, such as the fields of an event.
    fn has_members(self) -> bool {
        matches!(self, Self::Type | Self::Event | Self::Error)
    }

    /// LSP has no constant token. IntelliJ styles static properties as constants.
    fn semantic_token(self, flags: u32) -> (u32, u32) {
        match self {
            Self::Constant => (Self::Property as u32, flags | STATIC | READONLY),
            // Immutables are set once per deployment.
            Self::Immutable => (Self::Property as u32, flags | READONLY),
            Self::Module => (NAMESPACE, flags),
            Self::Error => (Self::Type as u32, flags),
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
const NAMESPACE: u32 = 13;

pub const LEGEND: [&str; 14] = [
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
    "namespace",
];

#[derive(Clone, Debug, Eq, PartialEq)]
struct Binding {
    origin: Option<Arc<str>>,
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
pub struct Globals(HashMap<String, Option<Binding>>);

impl Globals {
    fn lookup(&self, k: &str) -> Option<&Binding> {
        self.0.get(k)?.as_ref()
    }

    fn insert(&mut self, key: String, role: Role, ty: &str) {
        let b = Binding {
            origin: None,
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

#[derive(Clone, Debug)]
pub struct Import {
    pub alias: String,
    pub path: Vec<String>,
    pub dots: usize,
    leaf: usize,
}

impl Import {
    fn parse(s: &[Word<'_>]) -> Option<Self> {
        let from = match name(s, 0) {
            "from" => true,
            "import" => false,
            _ => return None,
        };
        let mut i = 1;
        while name(s, i) == "." {
            i += 1;
        }
        let dots = i - 1;
        let mut path = vec![];
        if !from || name(s, i) != "import" {
            loop {
                let t = s.get(i)?.token;
                if t.kind != Kind::Name {
                    return None;
                }
                path.push(t.text.clone());
                i += 1;
                if name(s, i) != "." {
                    break;
                }
                i += 1;
            }
        } else if dots == 0 {
            return None;
        }
        if from {
            if name(s, i) != "import" || s.get(i + 1)?.token.kind != Kind::Name {
                return None;
            }
            path.push(name(s, i + 1).into());
            i += 2;
        }
        let leaf = i - 1;
        let alias = if name(s, i) == "as" && s.get(i + 1)?.token.kind == Kind::Name {
            i += 2;
            name(s, i - 1)
        } else {
            name(s, leaf)
        };
        (i == s.len()).then(|| Self {
            alias: alias.into(),
            path,
            dots,
            leaf,
        })
    }
}

#[derive(PartialEq, Eq)]
struct Module {
    uri: Arc<str>,
    globals: Arc<Globals>,
}

#[derive(Default, PartialEq, Eq)]
pub struct Modules(HashMap<String, Option<Module>>);

impl Modules {
    pub fn insert(&mut self, alias: String, target: Option<(String, Arc<Globals>)>) {
        self.0
            .entry(alias)
            .and_modify(|slot| *slot = None)
            .or_insert_with(|| {
                target.map(|(uri, globals)| Module {
                    uri: uri.into(),
                    globals,
                })
            });
    }
}

struct Scope<'a> {
    local: &'a Globals,
    modules: &'a Modules,
}

impl Scope<'_> {
    fn lookup(&self, key: &str) -> Option<Binding> {
        let (alias, member) = key.split_once('.').unwrap_or((key, ""));
        let Some(module) = self.modules.0.get(alias) else {
            return self.local.lookup(key).cloned();
        };
        if self.local.0.contains_key(alias) {
            return None;
        }
        let Module { uri, globals } = module.as_ref()?;
        if matches!(member, "" | "__interface__" | "__at__") {
            return Some(Binding {
                origin: Some(uri.clone()),
                key: String::new(),
                role: Role::Module,
                ty: alias.into(),
            });
        }
        let mut b = globals.lookup(member)?.clone();
        b.origin = Some(uri.clone());
        if !b.ty.is_empty() {
            b.ty = format!("{alias}.{}", b.ty);
        }
        Some(b)
    }
}

fn type_name(s: &[Word<'_>], i: usize) -> String {
    if name(s, i + 1) == "." && name(s, i + 2) != "__interface__" {
        format!("{}.{}", name(s, i), name(s, i + 2))
    } else {
        name(s, i).into()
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
        "struct" | "flag" | "enum" | "interface" | "event" | "error"
            if s[0].token.kind == Kind::Keyword && !second.is_empty() =>
        {
            (
                1,
                second.into(),
                match first {
                    "event" => Role::Event,
                    "error" => Role::Error,
                    _ => Role::Type,
                },
                second,
            )
        }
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
            let key = if owner.is_empty() {
                first.into()
            } else {
                format!("{owner}.{first}")
            };
            return Some((0, key, role, type_name(s, j)));
        }
        _ => return None,
    };
    Some((i, key, role, ty.into()))
}

/// Shared by binding and completion. A loop variable enters the next indented
/// block, while a normal local becomes visible after its initializer.
#[derive(Default)]
struct Locals {
    stack: Vec<(usize, HashMap<String, Binding>)>,
    pending: Option<(String, Binding)>,
}

impl Locals {
    fn enter(&mut self, indent: usize) {
        while self.stack.last().is_some_and(|(level, _)| *level > indent) {
            self.stack.pop();
        }
        if self.stack.last().is_none_or(|(level, _)| *level < indent) {
            let mut scope = HashMap::new();
            if let Some((key, value)) = self.pending.take() {
                scope.insert(key, value);
            }
            self.stack.push((indent, scope));
        }
        self.pending = None;
    }

    fn declare(
        &mut self,
        s: &[Word<'_>],
        indent: usize,
        in_type: bool,
        decls: &mut HashMap<usize, Binding>,
    ) -> Option<(String, Binding)> {
        let mut local = |i: usize, role: Role, ty: &str| {
            let p = s[i].span().start;
            let b = Binding {
                origin: None,
                key: format!("#{}:{}", p.line, p.character),
                role,
                ty: ty.into(),
            };
            decls.insert(i, b.clone());
            b
        };
        let first = name(s, 0);
        let mut after = None;
        if first == "def" {
            let mut depth = 0i32;
            for i in 2..s.len() {
                match name(s, i) {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    id if depth == 1 && s[i].token.kind == Kind::Name && name(s, i + 1) == ":" => {
                        let b = local(i, Role::Parameter, &type_name(s, i + 2));
                        if !in_type {
                            self.stack[0].1.insert(id.into(), b);
                        }
                    }
                    _ => {}
                }
            }
        } else if indent > 0 && !in_type {
            if first == "for" && s.get(1).is_some_and(|w| w.token.kind == Kind::Name) {
                let ty = if name(s, 2) == ":" {
                    type_name(s, 3)
                } else {
                    String::new()
                };
                self.pending = Some((name(s, 1).to_owned(), local(1, Role::Variable, &ty)));
            } else if s[0].token.kind == Kind::Name && name(s, 1) == ":" {
                after = Some((first.to_owned(), local(0, Role::Variable, &type_name(s, 2))));
            }
        }
        after
    }

    fn finish(&mut self, after: Option<(String, Binding)>) {
        if let Some((k, b)) = after {
            self.stack.last_mut().unwrap().1.insert(k, b);
        }
    }
}

#[derive(Default)]
struct Item {
    import: Option<Import>,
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
            if role.has_members() {
                for sub in &ss[1..] {
                    if let Some((_, field, kind, t)) = header(sub, &key) {
                        exported.push((field, kind, t));
                    }
                }
            }
            exported.push((key, role, ty));
        }
        let import = ss
            .first()
            .filter(|_| lines[0].indent == 0)
            .and_then(|s| Import::parse(s));
        Self {
            import,
            lines,
            exported,
            sites: vec![],
        }
    }

    fn bind(&mut self, globals: &Scope<'_>) {
        self.sites.clear();
        let mut locals = Locals::default();
        let mut owner = "";
        let ss = statements(&self.lines);
        for s in &ss {
            let indent = self.lines[s[0].line as usize].indent;
            locals.enter(indent);
            let mut decls = HashMap::new();
            let first = name(s, 0);
            if matches!(first, "from" | "import") {
                if indent == 0
                    && let Some(import) = &self.import
                    && let Some(b) = globals
                        .lookup(&import.alias)
                        .filter(|b| b.role == Role::Module)
                {
                    if import.leaf < s.len() - 1 {
                        self.sites
                            .push((s[import.leaf].span(), b.clone(), Access::Read));
                    }
                    self.sites
                        .push((s.last().unwrap().span(), b, Access::Declare));
                }
                continue;
            }
            if (indent == 0 || !owner.is_empty())
                && let Some((i, key, role, _)) = header(s, owner)
            {
                if indent == 0 && role.has_members() {
                    owner = name(s, 1);
                }
                if let Some(b) = globals.lookup(&key) {
                    decls.insert(i, b);
                }
            }
            let after = locals.declare(s, indent, !owner.is_empty(), &mut decls);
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
                    Some(d.clone())
                } else if first == "initializes" && name(s, i + 1) == ":=" {
                    // In child[dependency := supplied], the dependency name belongs
                    // to the child. Follow the module supplied by this contract.
                    globals
                        .lookup(name(s, i + 2))
                        .filter(|b| b.role == Role::Module)
                } else if i > 0 && name(s, i - 1) == "." {
                    if i < 2 {
                        None
                    } else if name(s, i - 2) == "self" {
                        globals
                            .lookup(id)
                            .filter(|b| matches!(b.role, Role::Function | Role::Property))
                    } else {
                        // Interface casts such as Token(addr).balanceOf(...).
                        let receiver = i - 2;
                        let base = if name(s, receiver) == ")" {
                            caller[receiver]
                                .and_then(|open| open.checked_sub(1))
                                .and_then(|j| bound[j].as_ref())
                                .filter(|b| matches!(b.role, Role::Type | Role::Module))
                        } else {
                            bound[receiver].as_ref()
                        };
                        base.and_then(|b| globals.lookup(&format!("{}.{id}", b.ty)))
                    }
                } else if i > 0 && matches!(name(s, i - 1), "(" | ",") && name(s, i + 1) == "=" {
                    // Named arguments to struct, event and error constructors.
                    caller[i]
                        .and_then(|j| j.checked_sub(1))
                        .and_then(|j| bound[j].as_ref())
                        .and_then(|b| globals.lookup(&format!("{}.{id}", b.ty)))
                } else {
                    locals
                        .stack
                        .iter()
                        .rev()
                        .find_map(|(_, m)| m.get(id).cloned())
                        .or_else(|| globals.lookup(id).filter(|b| b.role != Role::Property))
                };
                if let Some(b) = b {
                    // Attribute the write to the container in balances[account] += amount.
                    let mut next = i + 1;
                    while name(s, next) == "[" {
                        let Some(close) = closing[next] else { break };
                        next = close + 1;
                    }
                    let access = if def.is_some() {
                        Access::Declare
                    } else if b.role != Role::Module && is_assignment(name(s, next)) {
                        Access::Write
                    } else {
                        Access::Read
                    };
                    self.sites.push((w.span(), b.clone(), access));
                    bound[i] = Some(b);
                }
            }
            locals.finish(after);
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

struct Group {
    origin: Option<Arc<str>>,
    key: String,
    sites: Vec<Site>,
}

#[derive(Default)]
pub struct Document {
    pub version: i32,
    lines: Lines,
    items: Vec<Item>,
    globals: Arc<Globals>,
    modules: Modules,
    positions: BTreeMap<Position, (Site, usize)>,
    groups: Vec<Group>,
    #[cfg(test)]
    pub rebound: usize,
}

impl Document {
    pub fn lines(&self) -> &Lines {
        &self.lines
    }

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
        let invalidate = globals != *self.globals;
        if invalidate {
            self.globals = Arc::new(globals);
        }
        self.index(dirty, invalidate);
    }

    pub fn imports(&self) -> impl Iterator<Item = &Import> {
        self.items.iter().filter_map(|item| item.import.as_ref())
    }

    pub fn globals(&self) -> Arc<Globals> {
        self.globals.clone()
    }

    pub fn link(&mut self, modules: Modules) {
        if self.modules != modules {
            self.modules = modules;
            self.index(vec![true; self.items.len()], true);
        }
    }

    fn index(&mut self, dirty: Vec<bool>, invalidate: bool) {
        let scope = Scope {
            local: &self.globals,
            modules: &self.modules,
        };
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
                item.bind(&scope);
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
                let group = *keys.entry((b.origin.as_deref(), key)).or_insert_with(|| {
                    self.groups.push(Group {
                        origin: b.origin.clone(),
                        key: b.key.clone(),
                        sites: vec![],
                    });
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
                self.groups[group].sites.push(site);
            }
            base += item.lines.len() as u32;
        }
    }

    fn resolve(&self, p: Position) -> Option<(&Site, &Group)> {
        let (_, (site, group)) = self.positions.range(..=p).next_back()?;
        (p < site.range.end).then_some((site, &self.groups[*group]))
    }

    /// Local variables have item-relative keys and never cross a file boundary.
    pub fn symbol(&self, p: Position) -> Option<(Option<&str>, &str)> {
        let (_, group) = self.resolve(p)?;
        (!group.key.starts_with('#')).then_some((group.origin.as_deref(), &group.key))
    }

    pub fn sites(&self, origin: Option<&str>, key: &str) -> &[Site] {
        self.groups
            .iter()
            .find(|g| g.origin.as_deref() == origin && g.key == key)
            .map_or(&[], |g| &g.sites)
    }

    /// Scan a document once even if many contracts implement a method.
    pub fn matching_sites(
        &self,
        matches: impl Fn(Option<&str>, &str) -> bool,
    ) -> impl Iterator<Item = Site> {
        self.groups
            .iter()
            .filter(move |g| !g.key.starts_with('#') && matches(g.origin.as_deref(), &g.key))
            .flat_map(|g| g.sites.iter().copied())
    }

    pub fn occurrences(&self, p: Position) -> &[Site] {
        self.resolve(p).map_or(&[], |(_, group)| &group.sites)
    }

    pub fn range_at(&self, p: Position) -> Option<Range> {
        self.resolve(p).map(|(site, _)| site.range)
    }

    /// Return the last bound name of each path in a top-level directive.
    /// For `implements: api.Token` only Token identifies the interface.
    pub fn directive(&self, keyword: &str) -> Vec<Site> {
        let mut sites = vec![];
        let mut base = 0;
        for item in &self.items {
            let first = &item.lines[0];
            if first.indent == 0
                && first.tokens.first().is_some_and(|t| t.text == keyword)
                && first.tokens.get(1).is_some_and(|t| t.text == ":")
                && let Some(s) = statements(&item.lines).first()
            {
                for path in s[2..].split(|w| matches!(w.token.text.as_str(), "(" | ")" | ",")) {
                    let Some(last) = path.last() else { continue };
                    let pos = Position::new(base + last.line, last.token.col);
                    if let Some((site, _)) = self.resolve(pos) {
                        sites.push(*site);
                    }
                }
            }
            base += item.lines.len() as u32;
        }
        sites
    }

    /// The URIs of the modules whose `method` this document overrides, from the
    /// `@override(module)` decorators above its definition.
    pub fn overrides(&self, method: &str) -> Vec<&str> {
        let mut found = vec![];
        let mut modules = vec![];
        let mut base = 0;
        for item in &self.items {
            let start = base;
            base += item.lines.len() as u32;
            // Each top-level decorator, comment and definition is an item of its own.
            let tokens = &item.lines[0].tokens;
            match tokens.first() {
                Some(t) if t.kind == Kind::Comment => {}
                Some(t) if t.text == "@" => {
                    let s = statements(&item.lines);
                    if let Some([_, decorator, open, module, ..]) = s.first().map(|s| &s[..])
                        && decorator.token.text == "override"
                        && open.token.text == "("
                        && let Some((site, group)) =
                            self.resolve(Position::new(start + module.line, module.token.col))
                        && site.role == Role::Module
                    {
                        modules.extend(group.origin.as_deref());
                    }
                }
                Some(t) if t.text == "def" && tokens.get(1).is_some_and(|t| t.text == method) => {
                    found.append(&mut modules);
                }
                _ => modules.clear(),
            }
        }
        found
    }

    pub fn declaration_site(&self, key: &str) -> Option<Site> {
        self.sites(None, key)
            .iter()
            .find(|s| s.access == Access::Declare)
            .copied()
    }

    pub fn is_interface(&self, key: &str) -> bool {
        self.declaration_site(key).is_some_and(|s| {
            self.lines[s.range.start.line as usize]
                .tokens
                .first()
                .is_some_and(|t| t.text == "interface")
        })
    }

    /// The external ABI includes generated getters for public state variables.
    pub fn external_member(&self, key: &str) -> Option<Site> {
        let site = self.declaration_site(key)?;
        let line = site.range.start.line as usize;
        let public = match site.role {
            Role::Function => self.lines[..line]
                .iter()
                .rev()
                .filter_map(|l| l.tokens.first().map(|t| (l, t)))
                .take_while(|(_, t)| t.text == "@" || t.kind == Kind::Comment)
                .any(|(l, _)| l.tokens.get(1).is_some_and(|t| t.text == "external")),
            Role::Property | Role::Constant | Role::Immutable => {
                self.lines[line].tokens.iter().any(|t| t.text == "public")
            }
            _ => false,
        };
        public.then_some(site)
    }

    /// The text of the token that starts at `p`.
    pub fn word(&self, p: Position) -> Option<&str> {
        let tokens = &self.lines.get(p.line as usize)?.tokens;
        let token = tokens.iter().find(|t| t.col == p.character)?;
        Some(&token.text)
    }

    /// Whether calling the declaration at `p` `name` would collide with another
    /// declaration or capture a reference in the same scope.
    pub fn conflicts(&self, p: Position, name: &str) -> bool {
        let Some((_, own)) = self.resolve(p) else {
            return false;
        };
        if let Some((owner, _)) = own.key.split_once('.') {
            return self.globals.0.contains_key(&format!("{owner}.{name}"));
        }
        // A local only competes with names used in its own item.
        let lines = if own.key.starts_with('#') {
            let mut base = 0;
            let mut span = 0..0;
            for item in &self.items {
                let end = base + item.lines.len() as u32;
                if (base..end).contains(&p.line) {
                    span = base..end;
                    break;
                }
                base = end;
            }
            span
        } else if self.globals.0.contains_key(name) {
            return true;
        } else {
            0..self.lines.len() as u32
        };
        self.groups.iter().any(|g| {
            !std::ptr::eq(g, own)
                && (g.key.is_empty() || (g.origin.is_none() && !g.key.contains('.')))
                && g.sites.iter().any(|s| {
                    lines.contains(&s.range.start.line) && self.word(s.range.start) == Some(name)
                })
        })
    }

    pub fn hover(&self, p: Position, kind: &lsp_types::MarkupKind) -> Option<lsp_types::Hover> {
        if let Some((site, group)) = self.resolve(p) {
            let declaration = group.sites.iter().find(|s| s.access == Access::Declare)?;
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
            Kind::Comment => {
                let (value, range) = pragma::hover(token, p)?;
                return Some(value.render(kind, range));
            }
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
