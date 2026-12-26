//! Optional Vyper checks. Only the worker accesses the subprocess. The LSP
//! thread owns the snapshots and invalidates a job when any input changes.
use crate::syntax::Lines;
use crossbeam_channel::{Receiver, Sender, unbounded};
use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position, Range};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

pub struct Job {
    pub program: PathBuf,
    pub uri: String,
    pub target: PathBuf,
    pub sources: BTreeMap<PathBuf, Lines>,
    pub search_paths: Vec<PathBuf>,
    pub cancelled: Arc<AtomicBool>,
}

pub struct Report {
    pub uri: String,
    pub diagnostics: Vec<Diagnostic>,
    /// Why the compiler produced no usable output.
    pub error: Option<String>,
    pub cancelled: Arc<AtomicBool>,
}

pub fn worker() -> (Sender<Job>, Receiver<Report>, thread::JoinHandle<()>) {
    let (submit, jobs) = unbounded::<Job>();
    let (send, results) = unbounded();
    let handle = thread::spawn(move || {
        for job in jobs {
            if job.cancelled.load(Ordering::Relaxed) {
                continue;
            }
            let (diagnostics, error) = match job.run() {
                Ok(diagnostics) => (diagnostics, None),
                Err(e) => {
                    eprintln!("Vyper check failed for {}: {e}", job.uri);
                    (vec![], Some(e.to_string()))
                }
            };
            if send
                .send(Report {
                    uri: job.uri,
                    diagnostics,
                    error,
                    cancelled: job.cancelled,
                })
                .is_err()
            {
                break;
            }
        }
    });
    (submit, results, handle)
}

fn filename(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

impl Job {
    pub fn input(&self) -> Value {
        let sources: BTreeMap<_, _> = self
            .sources
            .iter()
            .map(|(file, lines)| {
                let text = lines
                    .iter()
                    .map(|l| l.raw.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                (filename(file), json!({"content":text}))
            })
            .collect();
        let paths: Vec<_> = self
            .search_paths
            .iter()
            .rev()
            .map(|p| filename(p))
            .collect();
        json!({
            "language":"Vyper", "sources":sources,
            "settings": {
                "search_paths":paths,
                "outputSelection":{(filename(&self.target)):["abi"]}
            }
        })
    }

    fn run(&self) -> io::Result<Vec<Diagnostic>> {
        let input = self.input();
        let mut child = Command::new(&self.program)
            .arg("--standard-json")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = io::BufWriter::new(child.stdin.take().unwrap());
        let stdout = child.stdout.take().unwrap();
        // Drain stdout concurrently with stdin so a large response cannot
        // deadlock the writer or prevent cancellation.
        let writer = thread::spawn(move || -> io::Result<()> {
            serde_json::to_writer(&mut stdin, &input)?;
            stdin.write_all(b"\n")?;
            stdin.flush()
        });
        let reader = thread::spawn(move || {
            let mut output = Vec::new();
            stdout.take(16 * 1024 * 1024).read_to_end(&mut output)?;
            io::Result::Ok(output)
        });
        let start = Instant::now();
        let mut status = None;
        while {
            status = status.or(child.try_wait()?);
            status.is_none() || !writer.is_finished() || !reader.is_finished()
        } {
            if self.cancelled.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                child.wait()?;
                if self.cancelled.load(Ordering::Relaxed) {
                    return Ok(vec![]);
                }
                return Err(io::Error::other("compiler timed out"));
            }
            thread::sleep(Duration::from_millis(20));
        }
        // A compiler that exits without reading its input breaks the pipe.
        // Its status explains more, so the write error alone is not reported.
        let _ = writer.join();
        let output = reader
            .join()
            .map_err(|_| io::Error::other("compiler stdout failed"))??;
        // Vyper returns JSON diagnostics even when its exit code is zero.
        let result: Value = serde_json::from_slice(&output).map_err(|_| {
            let status = status.map_or("an unknown status".into(), |s| s.to_string());
            io::Error::other(format!(
                "the compiler stopped with {status} and no JSON output"
            ))
        })?;
        Ok(diagnostics(
            &result,
            &self.target,
            &self.sources[&self.target],
        ))
    }
}

fn position(lines: &Lines, mut offset: usize) -> Option<Position> {
    for (i, line) in lines.iter().enumerate() {
        if offset <= line.raw.len() {
            let prefix = line.raw.get(..offset)?.trim_end_matches('\r');
            return Some(Position::new(
                i as u32,
                prefix.encode_utf16().count() as u32,
            ));
        }
        offset -= line.raw.len() + 1;
    }
    None
}

fn location(lines: &Lines, loc: &Value, formatted: &str) -> Option<Range> {
    if let Some(offset) = loc["start"].as_u64() {
        let start = position(lines, offset as usize)?;
        let end = loc["end"]
            .as_u64()
            .and_then(|n| position(lines, n as usize))
            .unwrap_or(start);
        return Some(Range::new(start, end.max(start)));
    }
    // Vyper 0.4.3 often includes only the filename in sourceLocation and
    // puts the actual coordinates in the formatted message.
    let (row, col) = if let Some(row) = loc["lineno"].as_u64() {
        (
            row as usize,
            loc["col_offset"].as_u64().unwrap_or(0) as usize,
        )
    } else {
        formatted.lines().find_map(|line| {
            let (_, rest) = line.rsplit_once("line ")?;
            let (row, col) = rest.split_whitespace().next()?.split_once(':')?;
            Some((row.parse().ok()?, col.parse().ok()?))
        })?
    };
    let i = row.checked_sub(1)?;
    let line = lines.get(i)?;
    let column = line.raw.get(..col)?.encode_utf16().count() as u32;
    let start = Position::new(i as u32, column);
    let end = line
        .tokens
        .iter()
        .find(|t| t.col <= column && column < t.end)
        .map_or(start, |t| Position::new(i as u32, t.end));
    Some(Range::new(start, end))
}

struct Issue<'a> {
    code: Option<&'a str>,
    message: &'a str,
    formatted: &'a str,
}

/// Vyper's ExceptionList combines several exceptions into one JSON error.
/// Each exception starts a paragraph with its class name. Source excerpts
/// and secondary annotations are indented and belong to that exception.
fn grouped_errors(text: &str) -> Vec<Issue<'_>> {
    let Some(body) = text
        .trim()
        .strip_prefix("Compilation failed with the following errors:")
    else {
        return vec![];
    };
    let body = body.trim();
    let multiline = body.contains('\n');
    // Also accept a flattened message from a wrapper that collapsed newlines.
    let mut headers = body
        .match_indices(": ")
        .filter_map(|(colon, _)| {
            let before = &body[..colon];
            let start = before.rfind(char::is_whitespace).map_or(0, |i| i + 1);
            let class = before.get(start..)?;
            if multiline && start > 0 && !before[..start].ends_with('\n') {
                return None;
            }
            if !class.starts_with(|c: char| c.is_ascii_uppercase())
                || !class.bytes().all(|c| c.is_ascii_alphanumeric())
                || !class.bytes().skip(1).any(|c| c.is_ascii_uppercase())
            {
                return None;
            }
            Some((start, class, colon + 2))
        })
        .peekable();
    let mut issues = Vec::new();
    while let Some((_, code, from)) = headers.next() {
        let end = headers.peek().map_or(body.len(), |h| h.0);
        let block = body[from..end].trim();
        let split = block
            .find('\n')
            .or_else(|| block.find("contract \""))
            .unwrap_or(block.len());
        let (message, annotation) = block.split_at(split);
        issues.push(Issue {
            code: Some(code),
            message: message.trim(),
            formatted: annotation.trim(),
        });
    }
    issues
}

pub fn diagnostics(output: &Value, target: &Path, lines: &Lines) -> Vec<Diagnostic> {
    let mut items = vec![];
    for err in output["errors"].as_array().into_iter().flatten() {
        let loc = &err["sourceLocation"];
        let formatted = err["formattedMessage"].as_str().unwrap_or_default();
        let Some(message) = err["message"]
            .as_str()
            .or_else(|| err["formattedMessage"].as_str())
        else {
            continue;
        };
        let severity = match err["severity"].as_str() {
            Some("warning") => DiagnosticSeverity::WARNING,
            Some("info") => DiagnosticSeverity::INFORMATION,
            _ => DiagnosticSeverity::ERROR,
        };
        let mut group = grouped_errors(formatted);
        if group.is_empty() {
            group = grouped_errors(message);
        }
        let location_data = if group.is_empty() {
            group.push(Issue {
                code: err["type"].as_str(),
                message,
                formatted,
            });
            loc
        } else {
            // Use each child's annotation, even if the outer error has coordinates.
            &Value::Null
        };
        for Issue {
            code,
            message,
            formatted,
        } in group
        {
            let file = formatted
                .lines()
                .find_map(|line| {
                    let text = line
                        .trim_start()
                        .strip_prefix("contract \"")?
                        .split_once('"')?
                        .0;
                    Some(text.rsplit_once(':')?.0)
                })
                .or_else(|| loc["file"].as_str());
            // The compiler sometimes attributes an imported module error to the
            // entry point. Never apply a dependency's coordinates to this buffer.
            let (range, message) = match file {
                Some(f)
                    if !target.ends_with(f)
                        && !std::env::current_dir().is_ok_and(|cwd| {
                            crate::libraries::normalize(&cwd.join(f)) == target
                        }) =>
                {
                    (Range::default(), format!("{f}: {message}"))
                }
                _ => (
                    location(lines, location_data, formatted).unwrap_or_default(),
                    message.to_owned(),
                ),
            };
            let d = Diagnostic {
                range,
                message,
                severity: Some(severity),
                source: Some("vyper".into()),
                code: code.map(|t| NumberOrString::String(t.to_owned())),
                ..Diagnostic::default()
            };
            if !items.contains(&d) {
                items.push(d);
            }
        }
    }
    items
}
