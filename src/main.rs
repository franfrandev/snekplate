mod analysis;
mod builtins;
mod hover;
mod syntax;
use analysis::{Access, Document, LEGEND};
use lsp_server::{Connection, ErrorCode, Message, Response};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentHighlightKind, MarkupKind, Position, TextDocumentSyncKind,
};

use serde_json::{Value, json};
use std::collections::HashMap;

type Docs = HashMap<String, Document>;

fn notify(docs: &mut Docs, method: &str, params: Value) -> serde_json::Result<()> {
    match method {
        "textDocument/didOpen" => {
            let d = serde_json::from_value::<DidOpenTextDocumentParams>(params)?.text_document;
            docs.insert(d.uri.to_string(), Document::open(&d.text, d.version));
        }
        "textDocument/didChange" => {
            let p: DidChangeTextDocumentParams = serde_json::from_value(params)?;
            if let Some(d) = docs.get_mut(p.text_document.uri.as_str())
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
            docs.remove(d.uri.as_str());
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

fn query(docs: &Docs, method: &str, p: &Value, format: &MarkupKind) -> Result<Value, ErrorCode> {
    if !matches!(
        method,
        "textDocument/definition"
            | "textDocument/hover"
            | "textDocument/references"
            | "textDocument/documentHighlight"
            | "textDocument/semanticTokens/full"
    ) {
        return Err(ErrorCode::MethodNotFound);
    }
    let uri = p["textDocument"]["uri"]
        .as_str()
        .ok_or(ErrorCode::InvalidParams)?;
    let Some(doc) = docs.get(uri) else {
        return Ok(Value::Null);
    };
    if method == "textDocument/semanticTokens/full" {
        return Ok(json!({"data":doc.tokens()}));
    }
    let pos: Position =
        serde_json::from_value(p["position"].clone()).map_err(|_| ErrorCode::InvalidParams)?;
    if method == "textDocument/hover" {
        return Ok(json!(doc.hover(pos, format)));
    }
    let sites = doc.occurrences(pos);
    let mut other_sites = sites
        .iter()
        .filter(|s| pos < s.range.start || pos >= s.range.end);
    let location = |s: &analysis::Site| json!({"uri":uri,"range":s.range});
    Ok(match method {
        "textDocument/definition" => other_sites
            .find(|s| s.access == Access::Declare)
            .map(location)
            .unwrap_or(Value::Null),
        "textDocument/references" => {
            let decl = p["context"]["includeDeclaration"]
                .as_bool()
                .unwrap_or(false);
            Value::Array(
                other_sites
                    .filter(|s| decl || s.access != Access::Declare)
                    .map(location)
                    .collect(),
            )
        }
        _ => Value::Array(
            sites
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
    let init = conn.initialize(json!({
        "positionEncoding": "utf-16",
        "textDocumentSync": { "openClose": true, "change": TextDocumentSyncKind::INCREMENTAL },
        "definitionProvider": true,
        "hoverProvider": true,
        "referencesProvider": true,
        "documentHighlightProvider": true,
        "semanticTokensProvider": {
            "legend": { "tokenTypes": LEGEND, "tokenModifiers": analysis::MODIFIERS },
            "full": true
        }
    }))?;
    let format = hover_format(&init);
    let mut docs = Docs::new();
    for msg in &conn.receiver {
        match msg {
            Message::Request(r) => {
                if conn.handle_shutdown(&r)? {
                    break;
                }
                let response = match query(&docs, &r.method, &r.params, &format) {
                    Ok(result) => Response::new_ok(r.id, result),
                    Err(code) => {
                        Response::new_err(r.id, code as i32, format!("{code:?}: {}", r.method))
                    }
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
