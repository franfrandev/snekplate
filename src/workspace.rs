//! Open buffers shadow disk snapshots. Only reference searches enumerate the workspace.
mod checks;
use crate::analysis::{Access, Document, Import, Modules, Role, Site};
use crate::builtins;
use crate::formatting;
use crate::libraries::{Environment, Libraries};
use crate::pragma;
use crate::syntax::{self, Kind};
pub use checks::Check;
use lsp_types::{CompletionItem, FormattingOptions, Hover, MarkupKind, Position, Range, TextEdit};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use url::Url;

/// The file name a person would recognize, for messages.
pub fn name(uri: &str) -> String {
    path(uri)
        .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| uri.to_owned())
}

fn path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    url.to_file_path().ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Search {
    Exact,
    Usages,
    Implementations,
}

// A symbol keeps its defining file even when accessed through an alias.
type Symbol = (String, String);

struct Snapshot {
    modified: SystemTime,
    size: u64,
    doc: Document,
}

#[derive(Default)]
pub struct Workspace {
    checks: HashMap<String, checks::Saved>,
    compiler_path: Option<PathBuf>,
    disable_checks: bool,
    roots: Vec<PathBuf>,
    open: HashMap<String, Document>,
    buffers: HashMap<PathBuf, String>,
    disk: HashMap<String, Snapshot>,
    search_paths: Vec<PathBuf>,
    env: Environment,
    libraries: Libraries,
    discovered: Option<Instant>,
}

/// How long a failed import waits before the libraries are looked up again, so that a
/// virtualenv created after startup is picked up without rescanning on every keystroke.
const REDISCOVER: Duration = Duration::from_secs(5);

impl Workspace {
    pub fn new(init: &Value) -> Self {
        Self::configure(init, Environment::inherited())
    }

    pub fn configure(init: &Value, env: Environment) -> Self {
        let mut roots: Vec<_> = init["workspaceFolders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|folder| path(folder["uri"].as_str()?))
            .collect();
        if roots.is_empty() {
            roots.extend(init["rootUri"].as_str().and_then(path).or_else(|| {
                init["rootPath"]
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
            }));
        }
        // Relative search paths start at the first workspace folder, like `vyper -p` from
        // the project directory.
        let search_paths = init["initializationOptions"]["searchPaths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|dir| {
                let dir = Path::new(dir);
                if dir.is_absolute() {
                    Some(dir.to_owned())
                } else {
                    roots.first().map(|root| root.join(dir))
                }
            })
            .collect();
        let mut ws = Self {
            compiler_path: init["initializationOptions"]["compilerPath"]
                .as_str()
                .map(PathBuf::from),
            disable_checks: init["initializationOptions"]["checkOnSave"] == false,
            roots,
            search_paths,
            env,
            ..Self::default()
        };
        ws.discover();
        ws
    }

    /// Let the next failed import look for libraries again at once.
    #[cfg(test)]
    pub fn expire_libraries(&mut self) {
        self.discovered = None;
    }

    fn discover(&mut self) {
        self.libraries = Libraries::discover(&self.roots, &self.search_paths, &self.env);
        self.discovered = Some(Instant::now());
    }

    /// Whether `file` belongs to an installed package or a library outside the project.
    /// An editable install of the project itself stays part of the project.
    fn external(&self, file: &Path) -> bool {
        let inside = |dirs: &[PathBuf]| dirs.iter().any(|dir| file.starts_with(dir));
        inside(&self.libraries.external) || (inside(&self.libraries.paths) && !inside(&self.roots))
    }

    pub fn open(&mut self, uri: String, doc: Document) {
        if let Some(p) = path(&uri) {
            if let Ok(url) = Url::from_file_path(&p) {
                self.disk.remove(url.as_str());
            }
            self.buffers.insert(p, uri.clone());
        }
        self.open.insert(uri, doc);
    }

    pub fn buffer(&mut self, uri: &str) -> Option<&mut Document> {
        self.open.get_mut(uri)
    }

    pub fn format(
        &self,
        uri: &str,
        options: FormattingOptions,
    ) -> Result<Option<Vec<TextEdit>>, String> {
        let Some(doc) = self.open.get(uri) else {
            return Ok(None);
        };
        let (options, rules) = match path(uri) {
            Some(file) if self.external(&file) => return Ok(Some(vec![])),
            Some(file) => formatting::config::resolve(&file, &self.roots, options)?,
            None => (options, formatting::Rules::default()),
        };
        Ok(Some(formatting::format(doc.lines(), &options, rules)))
    }

    pub fn close(&mut self, uri: &str) {
        self.open.remove(uri);
        if let Some(p) = path(uri)
            && self.buffers.get(&p).is_some_and(|open| open == uri)
        {
            self.buffers.remove(&p);
        }
    }

    fn document(&self, uri: &str) -> &Document {
        self.open.get(uri).unwrap_or_else(|| &self.disk[uri].doc)
    }

    fn load(&mut self, file: &Path) -> Option<String> {
        if let Some(uri) = self.buffers.get(file) {
            return Some(uri.clone());
        }
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        let uri = Url::from_file_path(file).ok()?.to_string();
        let size = metadata.len();
        let modified = metadata.modified().ok()?;
        if !self
            .disk
            .get(&uri)
            .is_some_and(|s| s.size == size && s.modified == modified)
        {
            let text = fs::read_to_string(file).ok()?;
            self.disk.insert(
                uri.clone(),
                Snapshot {
                    modified,
                    size,
                    doc: Document::open(&text, 0),
                },
            );
        }
        Some(uri)
    }

    fn bases(&self, source: &Path, dots: usize) -> Vec<PathBuf> {
        let Some(base) = source.ancestors().nth(dots.max(1)) else {
            return vec![];
        };
        let mut bases = vec![base.to_owned()];
        if dots == 0 {
            for dir in self.roots.iter().chain(&self.libraries.paths) {
                if !bases.contains(dir) {
                    bases.push(dir.clone());
                }
            }
        }
        bases
    }

    fn resolve(&mut self, source: &Path, import: &Import) -> Option<String> {
        let found = self.find(source, import);
        if found.is_some() || self.discovered.is_some_and(|t| t.elapsed() < REDISCOVER) {
            return found;
        }
        self.discover();
        self.find(source, import)
    }

    fn find(&mut self, source: &Path, import: &Import) -> Option<String> {
        let candidates = if let Some((dir, rest)) = self
            .libraries
            .stdlib(&import.path)
            .filter(|_| import.dots == 0)
        {
            vec![dir.join(rest.iter().collect::<PathBuf>())]
        } else {
            let path: PathBuf = import.path.iter().collect();
            let bases = self.bases(source, import.dots);
            bases.into_iter().map(|base| base.join(&path)).collect()
        };
        for mut file in candidates {
            for ext in ["vy", "vyi"] {
                file.set_extension(ext);
                if let Some(uri) = self.load(&file) {
                    return Some(uri);
                }
            }
        }
        None
    }

    pub fn complete(&self, uri: &str, pos: Position, arguments_only: bool) -> Vec<CompletionItem> {
        let imports = |dots: usize, parts: &[&str]| {
            let Some(source) = path(uri) else {
                return vec![];
            };
            let mut candidates = BTreeSet::new();
            let dirs = match (dots, parts, &self.libraries.stdlib) {
                (0, [], Some(_)) => {
                    candidates.insert(("ethereum".to_owned(), true));
                    self.bases(&source, dots)
                }
                (0, ["ethereum"], Some(_)) => {
                    candidates.insert(("ercs".to_owned(), true));
                    vec![]
                }
                _ => match self.libraries.stdlib(parts).filter(|_| dots == 0) {
                    Some((dir, rest)) => vec![dir.join(rest.iter().collect::<PathBuf>())],
                    None => self
                        .bases(&source, dots)
                        .into_iter()
                        .map(|dir| dir.join(parts.iter().collect::<PathBuf>()))
                        .collect(),
                },
            };
            for dir in dirs {
                let mut add = |file: &Path, folder: bool| {
                    if file == source {
                        return;
                    }
                    let name = if folder {
                        file.file_name()
                    } else if matches!(
                        file.extension().and_then(|e| e.to_str()),
                        Some("vy" | "vyi")
                    ) {
                        file.file_stem()
                    } else {
                        return;
                    };
                    if let Some(name) = name.and_then(|n| n.to_str())
                        && name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                    {
                        candidates.insert((name.to_owned(), folder));
                    }
                };
                if let Ok(entries) = fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        if let Ok(kind) = entry.file_type()
                            && (kind.is_file() || kind.is_dir())
                        {
                            add(&entry.path(), kind.is_dir());
                        }
                    }
                }
                for file in self.buffers.keys() {
                    if let Ok(relative) = file.strip_prefix(&dir)
                        && let Some(child) = relative.iter().next()
                    {
                        add(&dir.join(child), relative.components().count() > 1);
                    }
                }
            }
            candidates.into_iter().collect()
        };
        let doc = self.document(uri);
        let installed = || self.libraries.vyper_version();
        if let Some(items) = pragma::complete(doc.lines(), pos, uri.ends_with(".vyi"), installed) {
            return items;
        }
        doc.complete(pos, arguments_only, |target| self.document(target), imports)
    }

    // Only borrow the target's own declarations, never its imports. Cycles need no recursion.
    fn link(&mut self, uri: &str) {
        let Some(source) = path(uri) else { return };
        let imports: Vec<_> = self.document(uri).imports().cloned().collect();
        let mut modules = Modules::default();
        for import in imports {
            let target = self.resolve(&source, &import).map(|uri| {
                let globals = self.document(&uri).globals();
                (uri, globals)
            });
            modules.insert(import.alias, target);
        }
        let doc = self
            .open
            .get_mut(uri)
            .unwrap_or_else(|| &mut self.disk.get_mut(uri).unwrap().doc);
        doc.link(modules);
    }

    pub fn prepare(&mut self, uri: &str) -> Option<&Document> {
        self.open.get(uri)?;
        self.link(uri);
        self.open.get(uri)
    }

    /// Include unresolved imports so opening a new, unsaved module clears
    /// warnings in its callers. Only relink buffers with a matching leaf.
    pub fn importers(&self, uri: &str) -> Vec<String> {
        let Some(file) = path(uri) else { return vec![] };
        let Some(stem) = file.file_stem().and_then(|s| s.to_str()) else {
            return vec![];
        };
        self.open
            .iter()
            .filter(|(other, doc)| {
                other.as_str() != uri
                    && doc
                        .imports()
                        .any(|i| i.path.last().is_some_and(|s| s == stem))
            })
            .map(|(uri, _)| uri.clone())
            .collect()
    }

    fn declaration<'a>(&'a self, uri: &'a str, pos: Position) -> Option<(&'a str, Range)> {
        let doc = self.document(uri);
        let (target, sites) = match doc.symbol(pos) {
            Some((Some(target), "")) => return Some((target, Range::default())),
            Some((Some(target), key)) => (target, self.document(target).sites(None, key)),
            _ => (uri, doc.occurrences(pos)),
        };
        let decl = sites.iter().find(|s| s.access == Access::Declare)?;
        Some((target, decl.range))
    }

    pub fn definition(&self, uri: &str, pos: Position) -> Value {
        let Some((target, range)) = self.declaration(uri, pos) else {
            return Value::Null;
        };
        if target == uri && range.start <= pos && pos < range.end {
            return Value::Null;
        }
        json!({"uri":target, "range":range})
    }

    pub fn hover(&self, uri: &str, pos: Position, format: &MarkupKind) -> Option<Hover> {
        let doc = self.document(uri);
        if let Some((Some(target), key)) = doc.symbol(pos) {
            let range = doc.range_at(pos)?;
            if key.is_empty() {
                return doc.hover(pos, format);
            }
            let (_, declaration) = self.declaration(uri, pos)?;
            let mut hover = self.document(target).hover(declaration.start, format)?;
            hover.range = Some(range);
            return Some(hover);
        }
        doc.hover(pos, format)
    }

    fn sources(&mut self) -> BTreeSet<String> {
        let mut sources: BTreeSet<_> = self.open.keys().cloned().collect();
        let mut dirs = self.roots.clone();
        while let Some(dir) = dirs.pop() {
            if dir.parent().is_none() {
                continue;
            }
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let file = entry.path();
                if kind.is_dir() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    // Installed packages are reached through imports, never by a scan.
                    if !name.starts_with('.')
                        && !matches!(
                            &*name,
                            "target" | "node_modules" | "__pycache__" | "site-packages"
                        )
                        && !file.join("pyvenv.cfg").exists()
                        && !self.external(&file)
                    {
                        dirs.push(file);
                    }
                } else if kind.is_file()
                    && matches!(
                        file.extension().and_then(|e| e.to_str()),
                        Some("vy" | "vyi")
                    )
                    && let Some(uri) = self.load(&file)
                {
                    sources.insert(uri);
                }
            }
        }
        sources
    }

    /// Resolve an explicit export to the original module declaration.
    fn implementation(&self, file: &str, name: &str) -> Option<Symbol> {
        let doc = self.document(file);
        if doc.external_member(name).is_some() {
            return Some((file.into(), name.into()));
        }
        let mut exports = doc.directive("exports").into_iter().filter_map(|site| {
            let (origin, key) = doc.symbol(site.range.start)?;
            let target = origin?;
            if (key == name
                || (key.is_empty() && doc.word(site.range.start) == Some("__interface__")))
                && self.document(target).external_member(name).is_some()
            {
                Some((target.into(), name.into()))
            } else {
                None
            }
        });
        let first = exports.next()?;
        exports.next().is_none().then_some(first)
    }

    /// Expand only via explicit implements clauses, never by workspace-wide spelling.
    fn related(
        &self,
        file: &str,
        query: &Symbol,
        search: Search,
        symbols: &mut BTreeSet<Symbol>,
        hits: &mut Vec<(String, Site)>,
    ) {
        let doc = self.document(file);
        let name = query.1.rsplit('.').next().unwrap();
        for site in doc.directive("implements") {
            let pos = site.range.start;
            let Some((origin, owner)) = doc.symbol(pos) else {
                continue;
            };
            let target = origin.unwrap_or(file);
            let interface = self.document(target);
            let module = owner.is_empty() && doc.word(pos) == Some("__interface__");
            if owner.is_empty() {
                if !module && !target.ends_with(".vyi") {
                    continue;
                }
            } else if !interface.is_interface(owner) {
                continue;
            }
            if search == Search::Implementations && target == query.0 && owner == query.1 {
                hits.push((file.into(), site));
                continue;
            }
            if name.is_empty() {
                continue;
            }
            let key = if owner.is_empty() {
                name.into()
            } else {
                format!("{owner}.{name}")
            };
            if module {
                if interface.external_member(&key).is_none() {
                    continue;
                }
            } else if !interface
                .declaration_site(&key)
                .is_some_and(|s| s.role == Role::Function)
            {
                continue;
            }
            let method = (target.to_owned(), key);
            let Some(body) = self.implementation(file, name) else {
                continue;
            };
            if &method == query {
                symbols.insert(body);
            } else if search == Search::Usages && &body == query {
                symbols.insert(method);
            }
        }
    }

    /// Every method that `symbol` overrides. An abstract module can itself override a
    /// method of another module and leave the implementation to its own users.
    fn overridden(&mut self, symbol: &Symbol) -> BTreeSet<Symbol> {
        let mut found = BTreeSet::new();
        let mut pending = vec![symbol.clone()];
        while let Some((file, name)) = pending.pop() {
            // Modules in installed packages aren't part of the workspace scan.
            self.link(&file);
            for module in self.document(&file).overrides(&name) {
                let base = (module.to_owned(), name.clone());
                if self
                    .document(module)
                    .declaration_site(&name)
                    .is_some_and(|s| s.role == Role::Function)
                    && found.insert(base.clone())
                {
                    pending.push(base);
                }
            }
        }
        found
    }

    /// Methods that override `query`, directly or through another abstract module.
    fn overriding(&mut self, sources: &BTreeSet<String>, query: &Symbol) -> BTreeSet<Symbol> {
        let mut found = BTreeSet::new();
        for file in sources {
            if self.document(file).overrides(&query.1).is_empty() {
                continue;
            }
            let method = (file.clone(), query.1.clone());
            let bases = self.overridden(&method);
            if bases.contains(query) {
                found.insert(method);
                for base in bases {
                    if self.overridden(&base).contains(query) {
                        found.insert(base);
                    }
                }
            }
        }
        found
    }

    fn every(&mut self, uri: &str, pos: Position, search: Search) -> Vec<(String, Site)> {
        let doc = self.document(uri);
        let Some((origin, key)) = doc.symbol(pos) else {
            if search == Search::Implementations {
                return vec![];
            }
            return doc
                .occurrences(pos)
                .iter()
                .map(|s| (uri.to_owned(), *s))
                .collect();
        };
        let query = (origin.unwrap_or(uri).to_owned(), key.to_owned());
        let mut sources = self.sources();
        sources.insert(query.0.clone());
        let mut all = vec![];
        let mut symbols = BTreeSet::new();
        for file in &sources {
            self.link(file);
            if search != Search::Exact {
                self.related(file, &query, search, &mut symbols, &mut all);
            }
        }
        if search != Search::Exact {
            symbols.extend(self.overriding(&sources, &query));
        }
        if search == Search::Usages {
            symbols.extend(self.overridden(&query));
        }
        if search == Search::Implementations {
            for (file, key) in symbols {
                if let Some(site) = self.document(&file).declaration_site(&key) {
                    all.push((file, site));
                }
            }
        } else {
            symbols.insert(query);
            sources.extend(symbols.iter().map(|(target, _)| target.clone()));
            let selected: BTreeSet<_> = symbols
                .iter()
                .map(|(target, key)| (target.as_str(), key.as_str()))
                .collect();
            for file in sources {
                let sites = self.document(&file).matching_sites(|origin, key| {
                    selected.contains(&(origin.unwrap_or(&file), key))
                });
                all.extend(sites.map(|s| (file.clone(), s)));
            }
        }
        all.sort_by(|(a, x), (b, y)| (a, x.range.start).cmp(&(b, y.range.start)));
        all.dedup_by(|(a, x), (b, y)| a == b && x.range == y.range);
        all
    }

    pub fn implementations(&mut self, uri: &str, pos: Position) -> Value {
        Value::Array(
            self.every(uri, pos, Search::Implementations)
                .into_iter()
                .filter(|(file, s)| !(file == uri && contains(s, pos)))
                .map(|(file, s)| json!({"uri":file,"range":s.range}))
                .collect(),
        )
    }

    pub fn references(&mut self, uri: &str, pos: Position, include_decl: bool) -> Value {
        let results = self
            .every(uri, pos, Search::Usages)
            .into_iter()
            .filter(|(file, s)| {
                (include_decl || s.access != Access::Declare) && !(file == uri && contains(s, pos))
            })
            .map(|(file, s)| json!({"uri":file,"range":s.range}))
            .collect();
        Value::Array(results)
    }

    /// The range and current name of a renameable symbol at `pos`. Modules, builtins and
    /// reserved names such as `__init__` stay as they are.
    pub fn prepare_rename(
        &self,
        uri: &str,
        pos: Position,
    ) -> Result<Option<(Range, &str)>, String> {
        let doc = self.document(uri);
        let Some(range) = doc.range_at(pos) else {
            return Ok(None);
        };
        if matches!(doc.symbol(pos), Some((_, ""))) {
            return Err("Renaming a module means renaming its file".into());
        }
        let name = doc.word(range.start).ok_or("Nothing to rename here")?;
        // Vyper 0.4 contracts can declare INF, so let them rename it.
        if name != "INF" && reserved(name) {
            return Err(format!("`{name}` is a reserved name"));
        }
        Ok(Some((range, name)))
    }

    pub fn rename(&mut self, uri: &str, pos: Position, name: &str) -> Result<Value, String> {
        let Some((_, old)) = self.prepare_rename(uri, pos)? else {
            return Err("Nothing to rename here".into());
        };
        if old != name {
            let top_level = self
                .declaration(uri, pos)
                .is_some_and(|(_, range)| range.start.character == 0);
            if !identifier(name, top_level) {
                return Err(format!("`{name}` is not a valid Vyper name"));
            }
            if reserved(name) {
                return Err(format!("`{name}` is a reserved name"));
            }
            let (target, declaration) = self
                .declaration(uri, pos)
                .ok_or("The declaration could not be found")?;
            if path(target).is_some_and(|file| self.external(&file)) {
                return Err("The declaration is in a library outside the project".into());
            }
            if self.document(target).conflicts(declaration.start, name) {
                return Err(format!("`{name}` is already used in this scope"));
            }
        }
        let mut changes: BTreeMap<String, BTreeMap<Position, Range>> = BTreeMap::new();
        for (file, site) in self.every(uri, pos, Search::Exact) {
            changes
                .entry(file)
                .or_default()
                .insert(site.range.start, site.range);
        }
        let changes: serde_json::Map<_, _> = changes
            .into_iter()
            .map(|(file, ranges)| {
                let edits = ranges
                    .into_values()
                    .map(|range| json!({"range":range,"newText":name}))
                    .collect();
                (file, Value::Array(edits))
            })
            .collect();
        Ok(json!({ "changes": changes }))
    }
}

/// Some names are only keywords at the start of a top-level line.
fn identifier(name: &str, top_level: bool) -> bool {
    let line = if top_level {
        name.to_owned()
    } else {
        format!(" {name}")
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && matches!(&syntax::parse(&line)[0].tokens[..], [t] if t.kind == Kind::Name)
}

/// Dunder methods and builtin names cannot be declared, so they cannot be rename targets.
fn reserved(name: &str) -> bool {
    (name.starts_with("__") && name.ends_with("__"))
        || builtins::function(name).is_some()
        || builtins::constant(name).is_some()
        || builtins::environment(name).is_some()
}

fn contains(site: &Site, pos: Position) -> bool {
    site.range.start <= pos && pos < site.range.end
}
