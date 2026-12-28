//! Where absolute imports go after the workspace: installed Python packages and the Vyper
//! standard library. Found by looking at files on disk; nothing runs Python.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// What the server process inherited. Tests pass their own to stay hermetic.
#[derive(Default)]
pub struct Environment {
    pub virtual_env: Option<OsString>,
    pub path: Option<OsString>,
}

impl Environment {
    pub fn inherited() -> Self {
        Self {
            virtual_env: std::env::var_os("VIRTUAL_ENV"),
            path: std::env::var_os("PATH"),
        }
    }
}

#[derive(Default)]
pub struct Libraries {
    /// Searched in order after the workspace roots.
    pub paths: Vec<PathBuf>,
    /// Installed packages, never edited by a rename.
    pub external: Vec<PathBuf>,
    /// `vyper/builtins/interfaces`, which `ethereum.ercs` names.
    pub stdlib: Option<PathBuf>,
}

impl Libraries {
    /// Configured search paths come first, like `vyper -p`, then the active virtualenv,
    /// then a `.venv` or `venv` in each workspace root.
    pub fn discover(roots: &[PathBuf], search_paths: &[PathBuf], env: &Environment) -> Self {
        let mut libraries = Self::default();
        for dir in search_paths {
            libraries.push(dir.clone(), false);
        }
        let venvs = env.virtual_env.iter().map(PathBuf::from).chain(
            roots
                .iter()
                .flat_map(|root| [root.join(".venv"), root.join("venv")]),
        );
        for venv in venvs {
            for packages in site_packages(&venv) {
                libraries.add_site_packages(packages);
            }
        }
        if libraries.stdlib.is_none() {
            libraries.stdlib = env
                .path
                .as_ref()
                .and_then(launcher_environment)
                .into_iter()
                .flat_map(|venv| site_packages(&venv))
                .map(|packages| packages.join("vyper/builtins/interfaces"))
                .find(|dir| dir.is_dir());
        }
        if let Some(dir) = &libraries.stdlib {
            libraries.external.push(dir.clone());
        }
        libraries
    }

    /// The version of the Vyper package that provides the standard library, from the
    /// `vyper-0.4.3.dist-info` folder installers write next to it.
    pub fn vyper_version(&self) -> Option<String> {
        let packages = self.stdlib.as_ref()?.ancestors().nth(3)?;
        fs::read_dir(packages).ok()?.flatten().find_map(|entry| {
            let name = entry.file_name();
            let version = name
                .to_str()?
                .strip_prefix("vyper-")?
                .strip_suffix(".dist-info")?;
            // Development builds append a commit, which a version pragma can't match.
            Some(version.split('+').next()?.to_owned())
        })
    }

    fn push(&mut self, dir: PathBuf, external: bool) {
        if dir.is_dir() && !self.paths.contains(&dir) {
            if external {
                self.external.push(dir.clone());
            }
            self.paths.push(dir);
        }
    }

    /// A site-packages folder, then the folders its `.pth` files add, as Python orders them.
    fn add_site_packages(&mut self, packages: PathBuf) {
        let interfaces = packages.join("vyper/builtins/interfaces");
        if self.stdlib.is_none() && interfaces.is_dir() {
            self.stdlib = Some(interfaces);
        }
        let mut pth: Vec<_> = fs::read_dir(&packages)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|file| file.extension().is_some_and(|e| e == "pth"))
            .collect();
        pth.sort();
        self.push(packages.clone(), true);
        for file in pth {
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            // Lines that start with `import` run code. Editable installs that rely on
            // them (setuptools finders) are out of reach without Python.
            for line in text.lines().map(str::trim) {
                if !line.is_empty() && !line.starts_with('#') && !line.starts_with("import") {
                    self.push(normalize(&packages.join(line)), false);
                }
            }
        }
    }

    /// The folder and remaining path for a standard library import such as
    /// `ethereum.ercs.IERC20`.
    pub fn stdlib<'a, S: AsRef<str>>(&self, path: &'a [S]) -> Option<(&Path, &'a [S])> {
        match path {
            [ethereum, ercs, rest @ ..]
                if ethereum.as_ref() == "ethereum" && ercs.as_ref() == "ercs" =>
            {
                Some((self.stdlib.as_deref()?, rest))
            }
            _ => None,
        }
    }
}

/// Drop `.` and resolve `..` without touching the disk, so paths compare with the
/// workspace roots, which are not canonical either.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            _ => out.push(part),
        }
    }
    out
}

/// `lib/python3.X/site-packages` on Unix and `Lib/site-packages` on Windows.
fn site_packages(venv: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    let windows = venv.join("Lib/site-packages");
    if windows.is_dir() {
        found.push(windows);
    }
    let mut versions: Vec<_> = fs::read_dir(venv.join("lib"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("python"))
        .map(|entry| entry.path().join("site-packages"))
        .filter(|dir| dir.is_dir())
        .collect();
    versions.sort();
    found.extend(versions);
    found
}

/// The environment of the `vyper` script on `PATH`, from its `#!` line. pip, pipx and
/// `uv tool` all install such a script next to the environment's interpreter.
fn launcher_environment(path: &OsString) -> Option<PathBuf> {
    let script = std::env::split_paths(path)
        .map(|dir| dir.join("vyper"))
        .find(|file| file.is_file())?;
    let text = fs::read(&script).ok()?;
    let text = String::from_utf8_lossy(&text[..text.len().min(4096)]);
    let mut lines = text.lines();
    let shebang = lines.next()?.strip_prefix("#!")?.trim();
    // A #! line cannot name a path with spaces, so installers then write a shell
    // trampoline: `'''exec' "/path/to/python" "$0" "$@"` on the next line.
    let interpreter = if shebang == "/bin/sh" {
        let exec = lines.next()?.strip_prefix("'''exec' \"")?;
        &exec[..exec.find('"')?]
    } else {
        shebang.split_whitespace().next()?
    };
    // .../env/bin/python -> .../env
    Some(Path::new(interpreter).parent()?.parent()?.to_owned())
}
