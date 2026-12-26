//! Exercise the actual binary, including JSON-RPC framing and shutdown.

use lsp_server::{Message, Notification, Request, Response};
use serde_json::{Value, json};
use std::io::BufReader;
use std::process::{Command, Stdio};

#[test]
fn stdio_navigation() {
    check_navigation(json!({}), "plaintext");
}

#[test]
fn stdio_markdown_hover_and_prepare_rename() {
    check_navigation(
        json!({"textDocument":{
            "hover":{"contentFormat":["markdown","plaintext"]},
            "rename":{"prepareSupport":true}
        }}),
        "markdown",
    );
}

fn module_uri(name: &str) -> String {
    url::Url::from_file_path(std::env::temp_dir().join("snekplate modules").join(name))
        .unwrap()
        .to_string()
}

fn check_navigation(capabilities: Value, format: &str) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_snekplate"))
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut send = |id: i32, method: &str, params: Value| -> Value {
        let msg = if id == 0 {
            Message::Notification(Notification::new(method.into(), params))
        } else {
            Message::Request(Request::new(id.into(), method.into(), params))
        };
        msg.write(&mut input).unwrap();
        if id == 0 {
            return Value::Null;
        }
        let response = loop {
            match Message::read(&mut out).unwrap() {
                Some(Message::Response(response)) => break response,
                Some(Message::Notification(n)) if n.method == "textDocument/publishDiagnostics" => {
                    continue;
                }
                other => panic!("expected a response, got {other:?}"),
            }
        };
        assert_eq!(response.id, id.into());
        assert!(response.error.is_none(), "{:?}", response.error);
        response.result.unwrap_or(Value::Null)
    };
    let init = send(1, "initialize", json!({"capabilities":capabilities}));
    assert_eq!(
        init["serverInfo"],
        json!({
            "name":"snekplate", "version":env!("CARGO_PKG_VERSION")
        })
    );
    assert_eq!(init["capabilities"]["hoverProvider"], true);
    assert_eq!(init["capabilities"]["implementationProvider"], true);
    assert_eq!(
        init["capabilities"]["completionProvider"]["triggerCharacters"],
        json!([".", "@", "(", ","])
    );
    assert_eq!(init["capabilities"]["textDocumentSync"]["change"], 2);
    let prepare = capabilities.pointer("/textDocument/rename/prepareSupport") == Some(&json!(true));
    assert_eq!(
        init["capabilities"]["renameProvider"],
        if prepare {
            json!({"prepareProvider": true})
        } else {
            json!(true)
        }
    );
    assert_eq!(
        init["capabilities"]["semanticTokensProvider"]["legend"]["tokenModifiers"],
        json!(["declaration", "defaultLibrary", "readonly", "static"])
    );
    send(0, "initialized", json!({}));
    let uri = "file:///counter.vy";
    send(
        0,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"languageId":"vyper","version":1,"text":include_str!("../examples/counter.vy")}}),
    );
    let p = json!({"textDocument":{"uri":uri},"position":{"line":7,"character":12},"context":{"includeDeclaration":false}});
    assert_eq!(
        send(2, "textDocument/definition", p.clone()),
        json!({"uri":uri,"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":7}}})
    );
    let references = send(3, "textDocument/references", p.clone());
    let lines = |results: &Value| {
        results
            .as_array()
            .unwrap()
            .iter()
            .map(|site| site["range"]["start"]["line"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(lines(&references), [6, 11, 12]);

    let mut declaration = p.clone();
    declaration["position"] = json!({"line":2,"character":0});
    declaration["context"]["includeDeclaration"] = json!(true);
    assert!(send(10, "textDocument/definition", declaration.clone()).is_null());
    assert_eq!(
        lines(&send(11, "textDocument/references", declaration)),
        [6, 7, 11, 12]
    );
    if prepare {
        // IntelliJ may request hover before opening the rename dialog.
        // Only the identifier belongs in the editable name field.
        let mut local = json!({"textDocument":{"uri":uri},"position":{"line":6,"character":7}});
        let hover = send(20, "textDocument/hover", local.clone());
        assert_eq!(hover["contents"]["kind"], format);
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("previous: uint256 = self.balance")
        );
        let prepared = send(21, "textDocument/prepareRename", local.clone());
        assert_eq!(
            prepared,
            json!({
                "placeholder": "previous",
                "range": {"start":{"line":6,"character":4},"end":{"line":6,"character":12}}
            })
        );
        local["newName"] = json!("earlier");
        let edits = send(22, "textDocument/rename", local);
        assert_eq!(
            edits["changes"][uri],
            json!([
                {"range":prepared["range"],"newText":"earlier"},
                {"range":{"start":{"line":7,"character":19},"end":{"line":7,"character":27}},"newText":"earlier"}
            ])
        );
    }
    let mut rename = p.clone();
    rename["newName"] = json!("total");
    let edits = send(19, "textDocument/rename", rename);
    assert_eq!(lines(&edits["changes"][uri]), [2, 6, 7, 11, 12]);
    let h = send(4, "textDocument/documentHighlight", p.clone());
    assert_eq!(
        h.as_array()
            .unwrap()
            .iter()
            .map(|x| x["kind"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [3, 2, 3, 2, 3]
    );
    let tokens = send(5, "textDocument/semanticTokens/full", p.clone());
    let data = tokens["data"].as_array().unwrap();
    assert!(!data.is_empty() && data.len() % 5 == 0);
    send(
        0,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":2},"contentChanges":[{"range":{"start":{"line":6,"character":29},"end":{"line":6,"character":36}},"text":"other"}]}),
    );
    let mut q = p.clone();
    q["context"]["includeDeclaration"] = json!(true);
    assert_eq!(lines(&send(6, "textDocument/references", q)), [2, 11, 12]);
    assert_eq!(
        lines(&send(7, "textDocument/references", p.clone())),
        [11, 12]
    );
    send(
        0,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri}}),
    );
    assert!(send(8, "textDocument/definition", p).is_null());
    send(
        0,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"languageId":"vyper","version":1,"text":include_str!("../examples/natspec.vy")}}),
    );
    let hover = send(
        12,
        "textDocument/hover",
        json!({"textDocument":{"uri":uri},"position":{"line":20,"character":18}}),
    );
    assert_eq!(
        hover["range"],
        json!({"start":{"line":20,"character":16},"end":{"line":20,"character":22}})
    );
    assert_eq!(hover["contents"]["kind"], format);
    let value = hover["contents"]["value"].as_str().unwrap();
    if format == "markdown" {
        assert!(value.starts_with("```vyper\ndef _quote(amount: uint256) -> uint256:\n```\n\nCalculate the total with fees."));
        assert!(value.contains(
            "\n\n**Parameter** `amount` — Amount before fees.\n\n**Returns** — Total amount due."
        ));
    } else {
        assert!(value.contains("@notice Calculate the total with fees."));
    }
    send(
        0,
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri,"version":2},
            "contentChanges":[{"text":"def f():\n    return convert(msg.sender, uint256)"}]
        }),
    );
    let builtin = json!({"textDocument":{"uri":uri},"position":{"line":1,"character":12}});
    let info = send(13, "textDocument/hover", builtin.clone());
    assert_eq!(
        info["range"],
        json!({"start":{"line":1,"character":11},"end":{"line":1,"character":18}})
    );
    assert_eq!(info["contents"]["kind"], format);
    let value = info["contents"]["value"].as_str().unwrap();
    if format == "markdown" {
        assert_eq!(
            value,
            "```vyper\nconvert(value, target_type: T) -> T\n```\n\n**Vyper builtin function**\n\nConverts a value to the specified type. Numeric conversions check that the result fits."
        );
    } else {
        assert!(value.starts_with("Vyper builtin function\nconvert("));
    }
    assert!(send(14, "textDocument/definition", builtin).is_null());
    let lib = module_uri("lib.vy");
    let caller = module_uri("caller.vy");
    for (file, text) in [
        (&lib, "@external\ndef ping():\n    pass"),
        (&caller, "from . import lib as api\nexports: api.ping"),
    ] {
        send(
            0,
            "textDocument/didOpen",
            json!({
                "textDocument":{"uri":file,"languageId":"vyper","version":1,"text":text}
            }),
        );
    }
    let export = json!({"textDocument":{"uri":caller},"position":{"line":1,"character":13}});
    let definition = send(15, "textDocument/definition", export.clone());
    assert_eq!(definition["uri"], lib);
    assert_eq!(
        definition["range"]["start"],
        json!({"line":1,"character":4})
    );
    assert_eq!(
        send(16, "textDocument/references", export.clone()),
        json!([])
    );
    let hover = send(17, "textDocument/hover", export);
    assert_eq!(hover["contents"]["kind"], format);
    assert_eq!(hover["range"]["start"], json!({"line":1,"character":13}));
    let refs = send(
        18,
        "textDocument/references",
        json!({
            "textDocument":{"uri":lib},"position":{"line":1,"character":4}
        }),
    );
    assert_eq!(refs, json!([{"uri":caller,"range":hover["range"]}]));
    // Type a partial member in the open caller and complete it over stdio.
    send(
        0,
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":caller,"version":2},
            "contentChanges":[{"range":{"start":{"line":1,"character":15},"end":{"line":1,"character":17}},"text":""}]
        }),
    );
    let completion = send(
        19,
        "textDocument/completion",
        json!({
            "textDocument":{"uri":caller},"position":{"line":1,"character":15},
            "context":{"triggerKind":1}
        }),
    );
    assert_eq!(completion.as_array().unwrap().len(), 1);
    assert_eq!(completion[0]["label"], "ping");
    assert_eq!(
        completion[0]["kind"],
        json!(lsp_types::CompletionItemKind::FUNCTION)
    );
    assert_eq!(
        completion[0]["textEdit"],
        json!({
            "newText":"ping","range":{"start":{"line":1,"character":13},"end":{"line":1,"character":15}}
        })
    );
    let interface = module_uri("IPing.vyi");
    let contract = module_uri("server.vy");
    for (file, text) in [
        (&interface, "def ping(): nonpayable"),
        (
            &contract,
            "import IPing\nimplements: IPing\n@external\ndef ping():\n    pass\ndef relay(p: IPing):\n    extcall p.ping()",
        ),
    ] {
        send(
            0,
            "textDocument/didOpen",
            json!({
                "textDocument":{"uri":file,"languageId":"vyper","version":1,"text":text}
            }),
        );
    }
    let call = json!({"textDocument":{"uri":contract},"position":{"line":6,"character":15}});
    let bodies = send(23, "textDocument/implementation", call.clone());
    assert_eq!(
        bodies,
        json!([{"uri":contract,"range":{
            "start":{"line":3,"character":4},"end":{"line":3,"character":8}
        }}])
    );
    assert_eq!(send(24, "textDocument/definition", call)["uri"], interface);
    let usages = send(
        25,
        "textDocument/references",
        json!({
            "textDocument":{"uri":contract},"position":{"line":3,"character":4},
            "context":{"includeDeclaration":false}
        }),
    );
    assert_eq!(
        usages,
        json!([{"uri":contract,"range":{
            "start":{"line":6,"character":14},"end":{"line":6,"character":18}
        }}])
    );
    assert_eq!(init["capabilities"]["documentFormattingProvider"], true);
    let params = json!({
        "textDocument":{"uri":uri},
        "options":{"tabSize":2,"insertSpaces":true}
    });
    let text = "def f():\n    s:String[4]=\"🐍\"";
    send(
        0,
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri,"version":3},
            "contentChanges":[{"text": text}]
        }),
    );
    let edits = send(26, "textDocument/formatting", params.clone());
    let formatted = "  s: String[4] = \"🐍\"";
    assert_eq!(
        edits,
        json!([{
            "range":{"start":{"line":1,"character":0},
                     "end":{"line":1,"character":text.lines().last().unwrap().encode_utf16().count()}},
            "newText":formatted
        }])
    );
    // Requests do not change the document until the editor applies the edits.
    assert_eq!(send(27, "textDocument/formatting", params.clone()), edits);
    send(
        0,
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri,"version":4},
            "contentChanges":[{"range":edits[0]["range"],"text":formatted}]
        }),
    );
    assert_eq!(send(28, "textDocument/formatting", params), json!([]));
    send(9, "shutdown", Value::Null);
    send(0, "exit", Value::Null);
    assert!(child.wait().unwrap().success());
}

fn run_session(
    pull: bool,
    exercise: impl FnOnce(&mut dyn FnMut(i32, &str, Value)),
) -> Vec<Message> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_snekplate"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut send = |id: i32, method: &str, params: Value| {
        let message = if id == 0 {
            Message::Notification(Notification::new(method.into(), params))
        } else {
            Message::Request(Request::new(id.into(), method.into(), params))
        };
        message.write(&mut input).unwrap();
    };
    let capabilities = if pull {
        json!({"textDocument":{"diagnostic":{}},"workspace":{"diagnostics":{"refreshSupport":true}}})
    } else {
        json!({})
    };
    send(1, "initialize", json!({"capabilities":capabilities}));
    send(0, "initialized", json!({}));
    exercise(&mut send);
    send(4, "shutdown", Value::Null);
    send(0, "exit", Value::Null);
    drop(input);
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut messages = vec![];
    while let Some(m) = Message::read(&mut output).unwrap() {
        messages.push(m);
    }
    assert!(child.wait().unwrap().success());
    messages
}

#[test]
fn formatting_reports_bad_config_and_still_formats_other_buffers() {
    let dir = std::env::temp_dir().join(format!("snekplate formatting {}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(dir.join("invalid")).unwrap();
    std::fs::write(
        dir.join("invalid/snekplate.toml"),
        "[format]\nindent_width = 0",
    )
    .unwrap();
    std::fs::write(
        dir.join("snekplate.toml"),
        r#"
[format.profiles.curve]
align_declarations = true

[[format.overrides]]
files = ["**/*.vyi", "Vault.vy"]
profile = "curve"
"#,
    )
    .unwrap();
    let messages = run_session(true, |send| {
        for (id, name) in [
            (2, "invalid/Vault.vy"),
            (3, "Vault.vy"),
            (5, "Other.vy"),
            (6, "Token.vyi"),
        ] {
            let uri = url::Url::from_file_path(dir.join(name))
                .unwrap()
                .to_string();
            send(
                0,
                "textDocument/didOpen",
                json!({"textDocument":{
                    "uri":uri,"languageId":"vyper","version":1,
                    "text":"a:uint256\nowner: address\n# fmt: skip-next-line\nlong_name:   bool"
                }}),
            );
            send(
                id,
                "textDocument/formatting",
                json!({
                    "textDocument":{"uri":uri}, "options":{"tabSize":4, "insertSpaces":true}
                }),
            );
        }
    });
    std::fs::remove_dir_all(dir).unwrap();
    let response = |id: i32| {
        messages
            .iter()
            .find_map(|m| match m {
                Message::Response(r) if r.id == id.into() => Some(r),
                _ => None,
            })
            .unwrap()
    };
    let error = response(2).error.as_ref().unwrap();
    assert_eq!(error.code, lsp_server::ErrorCode::RequestFailed as i32);
    assert!(error.message.contains("snekplate.toml"));
    assert!(error.message.contains("indent_width"));
    for (id, text) in [
        (3, "a:     uint256"),
        (5, "a: uint256"),
        (6, "a:     uint256"),
    ] {
        assert_eq!(
            response(id).result.as_ref().unwrap(),
            &json!([{
                "range":{"start":{"line":0,"character":0},"end":{"line":0,"character":9}},
                "newText":text
            }])
        );
    }
}

#[test]
fn keyword_completion_triggers_during_incremental_typing() {
    let messages = run_session(true, |send| {
        let uri = "untitled:log";
        let line = "    log Transfer(";
        let text = format!(
            "event Transfer:\n    sender: indexed(address)\n    value: uint256\ndef f():\n{line}"
        );
        send(
            0,
            "textDocument/didOpen",
            json!({"textDocument":{
                "uri":uri,"languageId":"vyper","version":1,"text":text
            }}),
        );
        let position = json!({"line":4,"character":line.len()});
        let complete = |p: Value, trigger: &str| {
            json!({
                "textDocument":{"uri":uri}, "position":p,
                "context":{"triggerKind":2,"triggerCharacter":trigger}
            })
        };
        send(
            2,
            "textDocument/completion",
            complete(position.clone(), "("),
        );
        let added = "sender=msg.sender,";
        send(
            0,
            "textDocument/didChange",
            json!({
                "textDocument":{"uri":uri,"version":2},
                "contentChanges":[{"range":{"start":position,"end":position},"text":added}]
            }),
        );
        send(
            3,
            "textDocument/completion",
            complete(json!({"line":4,"character":line.len()+added.len()}), ","),
        );
        send(
            5,
            "textDocument/completion",
            complete(json!({"line":3,"character":6}), "("),
        );
    });
    let results: Vec<_> = messages
        .iter()
        .map(|message| {
            let Message::Response(r) = message else {
                panic!("unexpected {message:?}")
            };
            assert!(r.error.is_none());
            r.result.as_ref()
        })
        .collect();
    let first = results[1].unwrap().as_array().unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0]["textEdit"]["newText"], "sender=");
    let remaining = results[2].unwrap().as_array().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["textEdit"]["newText"], "value=");
    assert_eq!(results[3].unwrap(), &json!([]));
}

// Send the same sequence to clients with and without pull diagnostics. No
// response is expected for a stale change or an invalid incremental edit.
fn diagnostics_session(pull: bool) -> Vec<Message> {
    run_session(pull, |send| {
        let uri = "file:///diagnostics.vy";
        send(
            0,
            "textDocument/didOpen",
            json!({"textDocument":{
                "uri":uri,"languageId":"vyper","version":4,"text":"def f():\n    return self.missing"
            }}),
        );
        if pull {
            send(
                2,
                "textDocument/diagnostic",
                json!({"textDocument":{"uri":uri}}),
            );
        }
        for (version, line) in [(3, 1), (5, 99), (6, 1)] {
            send(
                0,
                "textDocument/didChange",
                json!({
                    "textDocument":{"uri":uri,"version":version},
                    "contentChanges":[{"range":{"start":{"line":line,"character":16},"end":{"line":line,"character":23}},"text":"balance"}]
                }),
            );
        }
        if pull {
            send(
                3,
                "textDocument/diagnostic",
                json!({"textDocument":{"uri":uri}}),
            );
        }
        send(
            0,
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri}}),
        );
    })
}

#[test]
fn push_diagnostics_follow_accepted_versions_and_clear_on_close() {
    let messages = diagnostics_session(false);
    let [
        Message::Response(init),
        Message::Notification(open),
        Message::Notification(edit),
        Message::Notification(close),
        Message::Response(_),
    ] = messages.as_slice()
    else {
        panic!("unexpected protocol messages: {messages:?}")
    };
    assert!(init.result.as_ref().unwrap()["capabilities"]["diagnosticProvider"].is_null());
    for report in [open, edit, close] {
        assert_eq!(report.method, "textDocument/publishDiagnostics");
        assert_eq!(report.params["uri"], "file:///diagnostics.vy");
    }
    assert_eq!(open.params["version"], 4);
    let issue = &open.params["diagnostics"][0];
    assert_eq!(issue["source"], "snekplate");
    assert_eq!(issue["severity"], 1);
    assert_eq!(issue["code"], "unknown-member");
    assert_eq!(
        issue["range"],
        json!({"start":{"line":1,"character":16},"end":{"line":1,"character":23}})
    );
    assert_eq!(edit.params["version"], 6);
    assert_eq!(edit.params["diagnostics"], json!([]));
    assert_eq!(close.params["diagnostics"], json!([]));
}

#[test]
fn pull_diagnostics_are_full_reports_without_duplicate_push_notifications() {
    let results: Vec<_> = diagnostics_session(true)
        .into_iter()
        .map(|message| {
            let Message::Response(r) = message else {
                panic!("unexpected {message:?}")
            };
            assert!(r.error.is_none());
            r.result.unwrap_or_default()
        })
        .collect();
    assert_eq!(results.len(), 4);
    assert_eq!(
        results[0]["capabilities"]["diagnosticProvider"]["interFileDependencies"],
        true
    );
    assert_eq!(results[1]["kind"], "full");
    assert_eq!(results[1]["items"][0]["code"], "unknown-member");
    assert_eq!(results[2], json!({"kind":"full","items":[]}));
}

#[test]
fn diagnostics_update_importers_when_a_module_changes() {
    let contract = module_uri("main.vy");
    let module = module_uri("lib.vy");
    for pull in [false, true] {
        let messages = run_session(pull, |send| {
            for (uri, text) in [
                (&module, "amount: uint256"),
                (&contract, "import lib\ndef f():\n    return lib.value"),
            ] {
                send(
                    0,
                    "textDocument/didOpen",
                    json!({"textDocument":{
                        "uri":uri,"languageId":"vyper","text":text,"version":1
                    }}),
                );
            }
            send(
                0,
                "textDocument/didChange",
                json!({
                    "textDocument":{"uri":module,"version":2},
                    "contentChanges":[{"text":"value: uint256"}]
                }),
            );
        });
        if pull {
            let [
                Message::Response(_),
                Message::Request(refresh),
                Message::Response(_),
            ] = messages.as_slice()
            else {
                panic!("unexpected messages: {messages:?}")
            };
            assert_eq!(refresh.method, "workspace/diagnostic/refresh");
        } else {
            let reports: Vec<_> = messages
                .iter()
                .filter_map(|m| match m {
                    Message::Notification(n) if n.params["uri"] == contract => {
                        Some(&n.params["diagnostics"])
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(reports.len(), 2);
            assert_eq!(reports[0][0]["code"], "unknown-member");
            assert_eq!(reports[1], &json!([]));
        }
    }
}

// A small stand-in lets CI exercise the real stdio worker without a Python
// installation. The compiler deliberately returns success with JSON errors.
#[cfg(unix)]
#[test]
fn compiler_diagnostics_on_save() {
    use std::{fs, os::unix::fs::PermissionsExt, sync::mpsc, time::Duration};
    let temp = std::env::temp_dir().join(format!("snekplate compiler {}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let compiler = temp.join("vyper");
    fs::write(&compiler, r#"#!/bin/sh
test "$1" = "--standard-json" || exit 1
case "$(cat)" in
  *slow*) exec sleep 15 ;;
  *broken*) printf '%s\n' '{"errors":[{"severity":"error","type":"VyperException","message":"Compilation failed with the following errors:\n\nTypeMismatch: Expected address\n\n  contract \"main.vy:2\", line 2:0\n\nUndeclaredDefinition: Unknown name\n\n  contract \"main.vy:1\", line 1:0"}]}' ;;
  *) echo '{"contracts":{}}' ;;
esac
"#).unwrap();
    fs::set_permissions(&compiler, fs::Permissions::from_mode(0o700)).unwrap();

    for (pull, refresh) in [(false, false), (true, false), (true, true)] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_snekplate"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            while let Some(message) = Message::read(&mut output).unwrap() {
                tx.send(message).unwrap();
            }
        });
        let receive = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut send = |id: i32, method: &str, params: Value| {
            let msg = if id == 0 {
                Message::Notification(Notification::new(method.into(), params))
            } else {
                Message::Request(Request::new(id.into(), method.into(), params))
            };
            msg.write(&mut input).unwrap();
        };
        let caps = if pull {
            json!({"textDocument":{"diagnostic":{}},"workspace":{"diagnostics":{"refreshSupport":refresh}}})
        } else {
            json!({})
        };
        send(
            1,
            "initialize",
            json!({"capabilities":caps,"initializationOptions":{"compilerPath":compiler}}),
        );
        let Message::Response(init) = receive() else {
            panic!()
        };
        assert_eq!(
            init.result.unwrap()["capabilities"]["textDocumentSync"]["save"],
            true
        );
        send(0, "initialized", json!({}));
        let uri = module_uri("main.vy");
        let text_doc = json!({"textDocument":{"uri":uri}});
        send(
            0,
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri,"languageId":"vyper","text":"broken: uint7\nother: uint256","version":1}}),
        );

        for (i, (version, text, count)) in [
            (1, None, 1),
            (1, None, 3),
            (2, Some("fixed: uint256"), 0),
            (2, None, 0),
            (3, Some("slow: uint256"), 0),
            (4, Some("latest: uint7"), 1),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(text) = text {
                if version == 4 {
                    send(0, "textDocument/didSave", text_doc.clone());
                    // A blocked compiler must not block unrelated requests.
                    send(40, "textDocument/semanticTokens/full", text_doc.clone());
                    let Message::Response(r) = receive() else {
                        panic!()
                    };
                    assert_eq!(r.id, 40.into());
                }
                send(
                    0,
                    "textDocument/didChange",
                    json!({"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}),
                );
            } else if i > 0 {
                send(0, "textDocument/didSave", text_doc.clone());
                if refresh {
                    let Message::Request(r) = receive() else {
                        panic!()
                    };
                    assert_eq!(r.method, "workspace/diagnostic/refresh");
                }
            }
            let issues = if pull {
                send(i as i32 + 2, "textDocument/diagnostic", text_doc.clone());
                let Message::Response(r) = receive() else {
                    panic!()
                };
                r.result.unwrap()["items"].clone()
            } else {
                let Message::Notification(n) = receive() else {
                    panic!()
                };
                assert_eq!(n.method, "textDocument/publishDiagnostics");
                assert_eq!(n.params["version"], version);
                n.params["diagnostics"].clone()
            };
            assert_eq!(issues.as_array().unwrap().len(), count, "{issues}");
            if count == 3 {
                assert_eq!(issues[0]["source"], "vyper");
                assert_eq!(issues[0]["code"], "UndeclaredDefinition");
                assert_eq!(issues[0]["range"]["start"]["line"], 0);
                assert_eq!(issues[1]["source"], "snekplate");
                assert_eq!(issues[2]["code"], "TypeMismatch");
                assert_eq!(issues[2]["message"], "Expected address");
                assert_eq!(issues[2]["range"]["start"]["line"], 1);
            } else if count == 1 {
                assert_eq!(issues[0]["source"], "snekplate");
            }
        }
        send(20, "shutdown", Value::Null);
        let Message::Response(r) = receive() else {
            panic!()
        };
        assert_eq!(r.id, 20.into());
        send(0, "exit", Value::Null);
        assert!(child.wait().unwrap().success());
        reader.join().unwrap();
    }
    fs::remove_dir_all(temp).unwrap();
}

// The progress token is requested, begun while the compiler runs and ended
// once diagnostics arrive. A missing or failing compiler warns the user.
#[cfg(unix)]
#[test]
fn compiler_progress_and_warnings() {
    use std::{fs, os::unix::fs::PermissionsExt, sync::mpsc, time::Duration};
    let temp = std::env::temp_dir().join(format!("snekplate progress {}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let compiler = temp.join("vyper");
    fs::write(
        &compiler,
        r#"#!/bin/sh
case "$(cat)" in
  *fails*) exit 3 ;;
  *) sleep 1; echo '{"contracts":{}}' ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&compiler, fs::Permissions::from_mode(0o700)).unwrap();

    let session = |compiler_path: &std::path::Path,
                   texts: &[&str],
                   until: &dyn Fn(&[Message]) -> bool| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_snekplate"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(Some(message)) = Message::read(&mut output) {
                if tx.send(message).is_err() {
                    break;
                }
            }
        });
        let mut send = |m: Message| m.write(&mut input).unwrap();
        send(Message::Request(Request::new(
            1.into(),
            "initialize".into(),
            json!({
                "capabilities": {"window": {"workDoneProgress": true}},
                "initializationOptions": {"compilerPath": compiler_path}
            }),
        )));
        send(Message::Notification(Notification::new(
            "initialized".into(),
            json!({}),
        )));
        let uri = module_uri("main.vy");
        let mut messages = vec![];
        for (version, text) in texts.iter().enumerate() {
            let doc = json!({"uri":uri,"languageId":"vyper","text":text,"version":version});
            if version == 0 {
                send(Message::Notification(Notification::new(
                    "textDocument/didOpen".into(),
                    json!({"textDocument":doc}),
                )));
            } else {
                send(Message::Notification(Notification::new(
                    "textDocument/didChange".into(),
                    json!({
                        "textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]
                    }),
                )));
            }
            send(Message::Notification(Notification::new(
                "textDocument/didSave".into(),
                json!({"textDocument":{"uri":uri}}),
            )));
            let start = messages.len();
            while !until(&messages[start..]) {
                let m = rx.recv_timeout(Duration::from_secs(5)).expect("no message");
                if let Message::Request(r) = &m {
                    assert_eq!(r.method, "window/workDoneProgress/create");
                    send(Message::Response(Response::new_ok(
                        r.id.clone(),
                        Value::Null,
                    )));
                }
                messages.push(m);
            }
        }
        send(Message::Request(Request::new(
            2.into(),
            "shutdown".into(),
            Value::Null,
        )));
        send(Message::Notification(Notification::new(
            "exit".into(),
            Value::Null,
        )));
        assert!(child.wait().unwrap().success());
        messages
    };
    let method = |m: &Message| match m {
        Message::Notification(n) => n.method.clone(),
        Message::Request(r) => r.method.clone(),
        Message::Response(_) => String::new(),
    };
    let progress = |m: &Message, kind: &str| match m {
        Message::Notification(n) if n.method == "$/progress" => n.params["value"]["kind"] == kind,
        _ => false,
    };
    let warning = |messages: &[Message]| {
        messages.iter().find_map(|m| match m {
            Message::Notification(n) if n.method == "window/showMessage" => {
                Some(n.params["message"].as_str().unwrap().to_owned())
            }
            _ => None,
        })
    };

    // The slow compile is still running when the token is accepted.
    let messages = session(&compiler, &["x: uint256"], &|m| {
        m.iter().any(|m| progress(m, "end"))
    });
    let order: Vec<_> = messages
        .iter()
        .map(method)
        .filter(|m| !m.is_empty() && m != "textDocument/publishDiagnostics")
        .collect();
    assert_eq!(
        order,
        ["window/workDoneProgress/create", "$/progress", "$/progress"]
    );
    let begin = messages.iter().find(|m| progress(m, "begin")).unwrap();
    let Message::Notification(begin) = begin else {
        panic!()
    };
    assert_eq!(begin.params["value"]["message"], "Checking main.vy");
    assert!(warning(&messages).is_none());

    let messages = session(&compiler, &["fails: uint256"], &|m| warning(m).is_some());
    let message = warning(&messages).unwrap();
    assert!(
        message
            .starts_with("Vyper could not check main.vy: the compiler stopped with exit status: 3"),
        "{message}"
    );

    let messages = session(&temp.join("absent"), &["x: uint256"], &|m| {
        warning(m).is_some()
    });
    assert!(warning(&messages).unwrap().contains("absent was not found"));
    fs::remove_dir_all(&temp).unwrap();
}
