//! Open buffers shadow disk snapshots. Only reference searches enumerate the workspace.
use crate::analysis::{Access, Document, Import, Modules, Site};
use lsp_types::{CompletionItem, Hover, MarkupKind, Position, Range};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use url::Url;

fn path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    url.to_file_path().ok()
}

struct Snapshot {
    modified: SystemTime,
    size: u64,
    doc: Document,
}

#[derive(Default)]
pub struct Workspace {
    roots: Vec<PathBuf>,
    open: HashMap<String, Document>,
    buffers: HashMap<PathBuf, String>,
    disk: HashMap<String, Snapshot>,
}

impl Workspace {
    pub fn new(init: &Value) -> Self {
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
        Self {
            roots,
            ..Self::default()
        }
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
            bases.extend(self.roots.iter().filter(|root| *root != base).cloned());
        }
        bases
    }

    fn resolve(&mut self, source: &Path, import: &Import) -> Option<String> {
        let bases = self.bases(source, import.dots);
        for mut file in bases {
            file.extend(&import.path);
            for ext in ["vy", "vyi"] {
                file.set_extension(ext);
                if let Some(uri) = self.load(&file) {
                    return Some(uri);
                }
            }
        }
        None
    }

    pub fn complete(&self, uri: &str, pos: Position) -> Vec<CompletionItem> {
        self.document(uri).complete(pos, |dots, parts| {
            let Some(source) = path(uri) else {
                return vec![];
            };
            let mut candidates = BTreeSet::new();
            for mut dir in self.bases(&source, dots) {
                dir.extend(parts);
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
        })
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
                    if !name.starts_with('.')
                        && !matches!(&*name, "target" | "node_modules" | "__pycache__")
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

    pub fn references(&mut self, uri: &str, pos: Position, include_decl: bool) -> Value {
        let mut results = vec![];
        let mut collect = |file: &str, sites: &[Site]| {
            for s in sites {
                if (include_decl || s.access != Access::Declare)
                    && !(file == uri && contains(s, pos))
                {
                    results.push(json!({"uri":file,"range":s.range}));
                }
            }
        };
        let doc = self.document(uri);
        if let Some((origin, key)) = doc.symbol(pos) {
            let target = origin.unwrap_or(uri).to_owned();
            let key = key.to_owned();
            let mut sources = self.sources();
            sources.insert(target.clone());
            for file in sources {
                self.link(&file);
                let origin = (file != target).then_some(target.as_str());
                collect(&file, self.document(&file).sites(origin, &key));
            }
        } else {
            collect(uri, doc.occurrences(pos));
        }
        Value::Array(results)
    }
}

fn contains(site: &Site, pos: Position) -> bool {
    site.range.start <= pos && pos < site.range.end
}
