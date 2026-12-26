use super::{Workspace, name, path};
use crate::compiler::{Job, Report};
use lsp_types::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The outcome of saving a document.
pub enum Check {
    Run(Job),
    /// Checks are off, or the document is not an open project contract.
    Skip,
    /// The document would be checked, but no compiler was found.
    Missing(String),
}

impl Check {
    #[cfg(test)]
    pub fn job(self) -> Option<Job> {
        match self {
            Check::Run(job) => Some(job),
            _ => None,
        }
    }
}

pub(super) struct Saved {
    inputs: BTreeSet<PathBuf>,
    missing: BTreeSet<String>,
    cancelled: Arc<AtomicBool>,
    diagnostics: Option<Vec<Diagnostic>>,
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Workspace {
    fn compiler(&self) -> Option<PathBuf> {
        if let Some(file) = &self.compiler_path {
            let file = if file.is_absolute() {
                file.clone()
            } else {
                self.roots.first()?.join(file)
            };
            return file.is_file().then_some(file);
        }
        // Only use paths supplied by the editor or its environment. A project
        // directory can contain arbitrary executables, including .venv/bin/vyper.
        let name = if cfg!(windows) { "vyper.exe" } else { "vyper" };
        let bin = if cfg!(windows) { "Scripts" } else { "bin" };
        self.env
            .virtual_env
            .iter()
            .map(|p| PathBuf::from(p).join(bin))
            .chain(self.env.path.iter().flat_map(std::env::split_paths))
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|file| file.is_file())
    }

    pub fn save(&mut self, uri: &str) -> Check {
        let Some(target) = path(uri) else {
            return Check::Skip;
        };
        if self.disable_checks
            || !self.open.contains_key(uri)
            || target.extension().is_none_or(|e| e != "vy")
            || self.external(&target)
        {
            return Check::Skip;
        }
        let Some(program) = self.compiler() else {
            return Check::Missing(match &self.compiler_path {
                Some(file) => format!(
                    "The Vyper compiler at {} was not found. Only Snekplate's own checks run.",
                    file.display()
                ),
                None => "No Vyper compiler was found in the virtual environment or on PATH. \
                    Only Snekplate's own checks run. Install vyper or set compilerPath \
                    to check contracts on save."
                    .into(),
            });
        };
        self.job(uri, target, program)
            .map_or(Check::Skip, Check::Run)
    }

    fn job(&mut self, uri: &str, target: PathBuf, program: PathBuf) -> Option<Job> {
        let mut sources = BTreeMap::new();
        let mut missing = BTreeSet::new();
        let mut todo = vec![uri.to_owned()];
        let mut search_paths = self.bases(&target, 0);
        // Follow only the target's import graph. Vyper's JSON input bundle
        // reads imports from supplied content, not the filesystem.
        while let Some(file) = todo.pop() {
            let source = path(&file)?;
            if sources.contains_key(&source) {
                continue;
            }
            let doc = self.document(&file);
            sources.insert(source.clone(), doc.lines().clone());
            let imports: Vec<_> = doc.imports().cloned().collect();
            for import in imports {
                if let Some(resolved) = self.resolve(&source, &import) {
                    if import.dots == 0 {
                        let p = path(&resolved)?;
                        if let Some(base) = p.ancestors().nth(import.path.len())
                            && !search_paths.iter().any(|d| d == base)
                        {
                            search_paths.push(base.to_owned());
                        }
                    }
                    todo.push(resolved);
                } else if let Some(leaf) = import.path.last() {
                    missing.insert(leaf.clone());
                }
            }
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.checks.insert(
            uri.to_owned(),
            Saved {
                inputs: sources.keys().cloned().collect(),
                missing,
                cancelled: cancelled.clone(),
                diagnostics: None,
            },
        );
        Some(Job {
            program,
            uri: uri.to_owned(),
            target,
            sources,
            search_paths,
            cancelled,
        })
    }

    pub fn clear_check(&mut self, uri: &str) -> bool {
        self.checks.remove(uri).is_some()
    }

    pub fn checking(&self, uri: &str) -> bool {
        self.checks
            .get(uri)
            .is_some_and(|s| s.diagnostics.is_none())
    }

    /// Describes the checks still running, for a progress indicator.
    pub fn progress(&self) -> Option<String> {
        let mut names = self
            .checks
            .iter()
            .filter(|(_, s)| s.diagnostics.is_none())
            .map(|(uri, _)| name(uri));
        let first = names.next()?;
        Some(match names.count() {
            0 => format!("Checking {first}"),
            n => format!("Checking {first} and {n} more"),
        })
    }

    pub fn finish(&mut self, report: Report) -> Option<String> {
        let saved = self.checks.get_mut(&report.uri)?;
        // A URI and version can both be reused after a close and reopen.
        if !Arc::ptr_eq(&saved.cancelled, &report.cancelled) {
            return None;
        }
        saved.diagnostics = Some(report.diagnostics);
        Some(report.uri)
    }

    pub fn invalidate(&mut self, uri: &str) -> BTreeSet<String> {
        let mut affected = BTreeSet::new();
        let file = path(uri);
        let leaf = file.as_ref().and_then(|p| p.file_stem()?.to_str());
        self.checks.retain(|name, saved| {
            if name == uri
                || file.as_ref().is_some_and(|p| saved.inputs.contains(p))
                || leaf.is_some_and(|s| saved.missing.contains(s))
            {
                if name != uri {
                    affected.insert(name.clone());
                }
                return false;
            }
            true
        });
        affected
    }

    pub fn diagnostics(&mut self, uri: &str) -> Option<(i32, Vec<Diagnostic>)> {
        let doc = self.prepare(uri)?;
        let version = doc.version;
        let mut items = doc.diagnostics();
        if let Some(extra) = self.checks.get(uri).and_then(|s| s.diagnostics.as_ref()) {
            items.retain(|native| {
                !extra.iter().any(|d| {
                    d.range.start == native.range.start
                        && d.severity == native.severity
                        && (d.message == native.message || d.range == native.range)
                })
            });
            items.extend_from_slice(extra);
            items.sort_by_key(|d| d.range.start);
        }
        Some((version, items))
    }
}
