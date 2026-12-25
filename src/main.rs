mod analysis;
mod builtins;
mod formatting;
mod hover;
mod libraries;
mod syntax;
mod workspace;
use analysis::{Access, Document, LEGEND};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentHighlightKind, MarkupKind, Position, TextDocumentSyncKind,
};

use serde_json::{Value, json};
use workspace::Workspace;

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
    if method == "textDocument/formatting" {
        let options = serde_json::from_value(p["options"].clone()).map_err(|_| invalid())?;
        return Ok(json!(docs.format(uri, &options)));
    }
    let Some(doc) = docs.prepare(uri) else {
        return Ok(Value::Null);
    };
    if method == "textDocument/diagnostic" {
        return Ok(json!({"kind":"full", "items":doc.diagnostics()}));
    }
    if method == "textDocument/semanticTokens/full" {
        return Ok(json!({"data":doc.tokens()}));
    }
    let pos: Position = serde_json::from_value(p["position"].clone()).map_err(|_| invalid())?;
    let failed = |message| (ErrorCode::RequestFailed, message);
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
        "textDocumentSync": { "openClose": true, "change": TextDocumentSyncKind::INCREMENTAL },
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
    conn.initialize_finish(id, json!({ "capabilities": capabilities }))?;
    let format = hover_format(&init);
    let mut docs = Workspace::new(&init);
    let mut refresh_id = 0;
    for msg in &conn.receiver {
        match msg {
            Message::Request(r) => {
                if conn.handle_shutdown(&r)? {
                    break;
                }
                let response = match query(&mut docs, &r.method, &r.params, &format) {
                    Ok(result) => Response::new_ok(r.id, result),
                    Err((code, message)) => Response::new_err(r.id, code as i32, message),
                };
                conn.sender.send(Message::Response(response))?;
            }
            Message::Notification(n) => {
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
                let dependents = if exports_changed {
                    docs.importers(&uri)
                } else {
                    Vec::new()
                };
                if pull {
                    if refresh && !dependents.is_empty() {
                        refresh_id += 1;
                        conn.sender.send(Message::Request(Request::new(
                            refresh_id.into(),
                            "workspace/diagnostic/refresh".into(),
                            Value::Null,
                        )))?;
                    }
                    continue;
                }
                for file in std::iter::once(uri).chain(dependents) {
                    let report = match docs.prepare(&file) {
                        Some(doc) => {
                            json!({"uri":file,"version":doc.version,"diagnostics":doc.diagnostics()})
                        }
                        None => json!({"uri":file,"diagnostics":[]}),
                    };
                    conn.sender.send(Message::Notification(Notification::new(
                        "textDocument/publishDiagnostics".into(),
                        report,
                    )))?;
                }
            }
            _ => {}
        }
    }
    drop(conn);
    io.join()?;
    Ok(())
}

#[cfg(test)]
mod tests;
