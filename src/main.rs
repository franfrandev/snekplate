mod analysis;
mod builtins;
mod compiler;
mod formatting;
mod hover;
mod libraries;
mod pragma;
mod progress;
mod syntax;
mod workspace;
use analysis::{Access, Document, LEGEND};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentHighlightKind, MarkupKind, Position, TextDocumentSyncKind,
};

use serde_json::{Value, json};
use workspace::{Check, Workspace};

/// Only accepted updates invalidate diagnostics. A body-only edit does not
/// change which members are visible to other documents.
fn notify(
    docs: &mut Workspace,
    method: &str,
    params: Value,
) -> serde_json::Result<Option<(String, bool)>> {
    match method {
        "textDocument/didOpen" => {
            let d = serde_json::from_value::<DidOpenTextDocumentParams>(params)?.text_document;
            docs.open(d.uri.to_string(), Document::open(&d.text, d.version));
            Ok(Some((d.uri.to_string(), true)))
        }
        "textDocument/didChange" => {
            let p: DidChangeTextDocumentParams = serde_json::from_value(params)?;
            let uri = p.text_document.uri.to_string();
            let Some(d) = docs.buffer(&uri) else {
                return Ok(None);
            };
            let old = d.globals();
            if d.change(p.content_changes, p.text_document.version)
                .is_none()
            {
                eprintln!("Ignored invalid or outdated changes for {uri}");
                return Ok(None);
            }
            Ok(Some((uri, !std::sync::Arc::ptr_eq(&old, &d.globals()))))
        }
        "textDocument/didClose" => {
            let d = serde_json::from_value::<DidCloseTextDocumentParams>(params)?.text_document;
            docs.close(d.uri.as_str());
            Ok(Some((d.uri.to_string(), true)))
        }
        _ => Ok(None),
    }
}

fn hover_format(init: &Value) -> MarkupKind {
    init.pointer("/capabilities/textDocument/hover/contentFormat")
        .and_then(Value::as_array)
        .and_then(|formats| {
            formats.iter().find_map(|format| match format.as_str()? {
                "markdown" => Some(MarkupKind::Markdown),
                "plaintext" => Some(MarkupKind::PlainText),
                _ => None,
            })
        })
        .unwrap_or(MarkupKind::PlainText)
}

fn query(
    docs: &mut Workspace,
    method: &str,
    p: &Value,
    format: &MarkupKind,
) -> Result<Value, (ErrorCode, String)> {
    let invalid = || {
        (
            ErrorCode::InvalidParams,
            format!("Invalid params: {method}"),
        )
    };
    if !matches!(
        method,
        "textDocument/definition"
            | "textDocument/implementation"
            | "textDocument/diagnostic"
            | "textDocument/completion"
            | "textDocument/hover"
            | "textDocument/references"
            | "textDocument/documentHighlight"
            | "textDocument/prepareRename"
            | "textDocument/rename"
            | "textDocument/formatting"
            | "textDocument/semanticTokens/full"
    ) {
        return Err((
            ErrorCode::MethodNotFound,
            format!("Unknown method: {method}"),
        ));
    }
    let uri = p["textDocument"]["uri"].as_str().ok_or_else(invalid)?;
    let failed = |message| (ErrorCode::RequestFailed, message);
    if method == "textDocument/formatting" {
        let options = serde_json::from_value(p["options"].clone()).map_err(|_| invalid())?;
        return Ok(json!(docs.format(uri, options).map_err(failed)?));
    }
    if method == "textDocument/diagnostic" {
        return Ok(docs.diagnostics(uri).map_or(
            Value::Null,
            |(_, items)| json!({"kind":"full", "items":items}),
        ));
    }
    let Some(doc) = docs.prepare(uri) else {
        return Ok(Value::Null);
    };
    if method == "textDocument/semanticTokens/full" {
        return Ok(json!({"data":doc.tokens()}));
    }
    let pos: Position = serde_json::from_value(p["position"].clone()).map_err(|_| invalid())?;
    Ok(match method {
        "textDocument/completion" => {
            let arguments_only =
                matches!(p["context"]["triggerCharacter"].as_str(), Some("(" | ","));
            json!(docs.complete(uri, pos, arguments_only))
        }
        "textDocument/prepareRename" => match docs.prepare_rename(uri, pos).map_err(failed)? {
            Some((range, name)) => json!({"range":range, "placeholder":name}),
            None => Value::Null,
        },
        "textDocument/rename" => {
            let name = p["newName"].as_str().ok_or_else(invalid)?;
            docs.rename(uri, pos, name).map_err(failed)?
        }
        "textDocument/hover" => json!(docs.hover(uri, pos, format)),
        "textDocument/definition" => docs.definition(uri, pos),
        "textDocument/implementation" => docs.implementations(uri, pos),
        "textDocument/references" => docs.references(
            uri,
            pos,
            p["context"]["includeDeclaration"]
                .as_bool()
                .unwrap_or(false),
        ),
        _ => Value::Array(
            doc.occurrences(pos)
                .iter()
                .map(|s| {
                    let kind = if s.access == Access::Read {
                        DocumentHighlightKind::READ
                    } else {
                        DocumentHighlightKind::WRITE
                    };
                    json!({ "range": s.range, "kind": kind })
                })
                .collect(),
        ),
    })
}

fn reply(docs: &mut Workspace, r: Request, format: &MarkupKind) -> Message {
    let response = match query(docs, &r.method, &r.params, format) {
        Ok(result) => Response::new_ok(r.id, result),
        Err((code, message)) => Response::new_err(r.id, code as i32, message),
    };
    Message::Response(response)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().skip(1).any(|s| s == "--version") {
        println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let (conn, io) = Connection::stdio();
    let (id, init) = conn.initialize_start()?;
    let prepare = init
        .pointer("/capabilities/textDocument/rename/prepareSupport")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pull = init
        .pointer("/capabilities/textDocument/diagnostic")
        .is_some_and(Value::is_object);
    let refresh = init.pointer("/capabilities/workspace/diagnostics/refreshSupport")
        == Some(&Value::Bool(true));
    let mut capabilities = json!({
        "positionEncoding": "utf-16",
        "textDocumentSync": { "openClose": true, "save": true, "change": TextDocumentSyncKind::INCREMENTAL },
        "definitionProvider": true,
        "implementationProvider": true,
        "completionProvider": { "triggerCharacters": [".", "@", "(", ","] },
        "hoverProvider": true,
        "referencesProvider": true,
        "documentHighlightProvider": true,
        "documentFormattingProvider": true,
        "renameProvider": if prepare { json!({"prepareProvider": true}) } else { json!(true) },
        "semanticTokensProvider": {
            "legend": { "tokenTypes": LEGEND, "tokenModifiers": analysis::MODIFIERS },
            "full": true
        }
    });
    if pull {
        capabilities["diagnosticProvider"] = json!({
            "interFileDependencies": true, "workspaceDiagnostics": false
        });
    }
    conn.initialize_finish(
        id,
        json!({
            "capabilities": capabilities,
            "serverInfo": {"name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION")}
        }),
    )?;
    let format = hover_format(&init);
    let mut docs = Workspace::new(&init);
    let mut refresh_id = 0;
    enum Event {
        Compiler(compiler::Report),
        Client(Message),
    }
    let (submit, results, worker) = compiler::worker();
    let mut pending = Vec::<Request>::new();
    let mut progress = progress::Progress::new(&init);
    // Each warning is shown once, so a broken setup does not repeat on every save.
    let mut warned = std::collections::HashSet::new();
    let mut warn = |conn: &Connection, message: String| -> Result<(), Box<dyn std::error::Error>> {
        if warned.insert(message.clone()) {
            conn.sender.send(Message::Notification(Notification::new(
                "window/showMessage".into(),
                json!({"type": 2, "message": message}),
            )))?;
        }
        Ok(())
    };
    loop {
        if let Some(m) = progress.show(docs.progress()) {
            conn.sender.send(m)?;
        }
        let event = crossbeam_channel::select! {
            recv(results) -> report => Event::Compiler(report?),
            recv(conn.receiver) -> msg => match msg {
                Ok(message) => Event::Client(message),
                Err(_) => break,
            }
        };
        let (files, needs_refresh) = match event {
            Event::Compiler(mut report) => {
                let error = report.error.take();
                let Some(uri) = docs.finish(report) else {
                    continue;
                };
                if let Some(e) = error {
                    let name = workspace::name(&uri);
                    warn(&conn, format!("Vyper could not check {name}: {e}"))?;
                }
                (std::collections::BTreeSet::from([uri]), true)
            }
            Event::Client(Message::Request(r)) => {
                if conn.handle_shutdown(&r)? {
                    break;
                }
                // Without refresh support the client's first pull after
                // save may be its only one. Defer just that response.
                if pull
                    && !refresh
                    && r.method == "textDocument/diagnostic"
                    && r.params["textDocument"]["uri"]
                        .as_str()
                        .is_some_and(|uri| docs.checking(uri))
                {
                    pending.push(r);
                } else {
                    conn.sender.send(reply(&mut docs, r, &format))?;
                }
                continue;
            }
            Event::Client(Message::Notification(n)) if n.method == "textDocument/didSave" => {
                let Some(uri) = n.params["textDocument"]["uri"].as_str() else {
                    continue;
                };
                match docs.save(uri) {
                    Check::Run(job) => {
                        submit.send(job)?;
                        continue;
                    }
                    Check::Missing(message) => warn(&conn, message)?,
                    Check::Skip => {}
                }
                // The executable may have disappeared since the last save.
                if !docs.clear_check(uri) {
                    continue;
                }
                (std::collections::BTreeSet::from([uri.to_owned()]), true)
            }
            Event::Client(Message::Notification(n)) => {
                if n.method == "exit" {
                    break;
                }
                let (uri, exports_changed) = match notify(&mut docs, &n.method, n.params) {
                    Ok(Some(update)) => update,
                    Ok(None) => continue,
                    Err(e) => {
                        eprintln!("{}: {e}", n.method);
                        continue;
                    }
                };
                let mut files = docs.invalidate(&uri);
                if exports_changed {
                    files.extend(docs.importers(&uri));
                }
                let needs_refresh = !files.is_empty();
                files.insert(uri);
                (files, needs_refresh)
            }
            Event::Client(Message::Response(r)) => {
                progress.response(&r);
                continue;
            }
        };
        if pull {
            if refresh && needs_refresh {
                refresh_id += 1;
                conn.sender.send(Message::Request(Request::new(
                    refresh_id.into(),
                    "workspace/diagnostic/refresh".into(),
                    Value::Null,
                )))?;
            }
            for r in std::mem::take(&mut pending) {
                if r.params["textDocument"]["uri"]
                    .as_str()
                    .is_some_and(|uri| docs.checking(uri))
                {
                    pending.push(r);
                } else {
                    conn.sender.send(reply(&mut docs, r, &format))?;
                }
            }
        } else {
            for file in files {
                let report = match docs.diagnostics(&file) {
                    Some((version, items)) => {
                        json!({"uri":file,"version":version,"diagnostics":items})
                    }
                    None => json!({"uri":file,"diagnostics":[]}),
                };
                conn.sender.send(Message::Notification(Notification::new(
                    "textDocument/publishDiagnostics".into(),
                    report,
                )))?;
            }
        }
    }
    drop(docs);
    drop(submit);
    let _ = worker.join();
    drop(conn);
    io.join()?;
    Ok(())
}

#[cfg(test)]
mod tests;
