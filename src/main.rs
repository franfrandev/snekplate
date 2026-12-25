mod analysis;
mod builtins;
mod formatting;
mod hover;
mod libraries;
mod syntax;
mod workspace;
use analysis::{Access, Document, LEGEND};
use lsp_server::{Connection, ErrorCode, Message, Response};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentHighlightKind, MarkupKind, Position, TextDocumentSyncKind,
};

use serde_json::{Value, json};
use workspace::Workspace;

fn notify(docs: &mut Workspace, method: &str, params: Value) -> serde_json::Result<()> {
    match method {
        "textDocument/didOpen" => {
            let d = serde_json::from_value::<DidOpenTextDocumentParams>(params)?.text_document;
            docs.open(d.uri.to_string(), Document::open(&d.text, d.version));
        }
        "textDocument/didChange" => {
            let p: DidChangeTextDocumentParams = serde_json::from_value(params)?;
            if let Some(d) = docs.buffer(p.text_document.uri.as_str())
                && d.change(p.content_changes, p.text_document.version)
                    .is_none()
            {
                eprintln!(
                    "Ignored invalid or outdated changes for {}",
                    p.text_document.uri.as_str()
                );
            }
        }
        "textDocument/didClose" => {
            let d = serde_json::from_value::<DidCloseTextDocumentParams>(params)?.text_document;
            docs.close(d.uri.as_str());
        }
        _ => {}
    }
    Ok(())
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
    if method == "textDocument/semanticTokens/full" {
        return Ok(json!({"data":doc.tokens()}));
    }
    let pos: Position = serde_json::from_value(p["position"].clone()).map_err(|_| invalid())?;
    let failed = |message| (ErrorCode::RequestFailed, message);
    Ok(match method {
        "textDocument/completion" => json!(docs.complete(uri, pos)),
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
    let capabilities = json!({
        "positionEncoding": "utf-16",
        "textDocumentSync": { "openClose": true, "change": TextDocumentSyncKind::INCREMENTAL },
        "definitionProvider": true,
        "implementationProvider": true,
        "completionProvider": { "triggerCharacters": [".", "@"] },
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
    conn.initialize_finish(id, json!({ "capabilities": capabilities }))?;
    let format = hover_format(&init);
    let mut docs = Workspace::new(&init);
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
                if let Err(e) = notify(&mut docs, &n.method, n.params) {
                    eprintln!("{}: {e}", n.method);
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
