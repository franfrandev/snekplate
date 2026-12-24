use super::*;
use analysis::Access::*;
use lsp_types::{Range, TextDocumentContentChangeEvent as Change};

fn pos(l: u32, c: u32) -> Position {
    Position::new(l, c)
}

fn edit(l: u32, start: u32, end: u32, new: &str) -> Change {
    Change {
        range: Some(Range::new(pos(l, start), pos(l, end))),
        text: new.into(),
        range_length: None,
    }
}

fn group(d: &Document, sites: &[(u32, u32, Access)]) {
    for &(l, c, _) in sites {
        let actual: Vec<_> = d
            .occurrences(pos(l, c))
            .iter()
            .map(|s| (s.range.start.line, s.range.start.character, s.access))
            .collect();
        assert_eq!(actual, sites, "at {l}:{c}");
    }
}

#[test]
fn same_symbol_from_any_occurrence() {
    let d = Document::open(include_str!("../examples/counter.vy"), 1);
    group(
        &d,
        &[
            (2, 0, Declare),
            (6, 29, Read),
            (7, 9, Write),
            (11, 16, Read),
            (12, 9, Write),
        ],
    );
    group(&d, &[(5, 12, Declare), (7, 30, Read)]);
    group(&d, &[(10, 13, Declare), (11, 27, Read), (12, 20, Read)]);
    group(&d, &[(6, 4, Declare), (7, 19, Read)]);
}

#[test]
fn unrelated_fields_and_kwargs() {
    let d = Document::open(
        "struct A:\n    x: uint256\nstruct B:\n    x: uint256\ndef f(b: B):\n    a: A = A(x=1)\n    a.x = b.x",
        1,
    );
    group(&d, &[(1, 4, Declare), (5, 13, Write), (6, 6, Write)]);
    group(&d, &[(3, 4, Declare), (6, 12, Read)]);
}

#[test]
fn lexical_lifetime() {
    let d = Document::open(
        "def f():\n    for i: uint256 in range(4):\n        y: uint256 = i\n        z: uint256 = y\n    i\n    y",
        1,
    );
    group(&d, &[(1, 8, Declare), (2, 21, Read)]);
    group(&d, &[(2, 8, Declare), (3, 21, Read)]);
    assert!(d.occurrences(pos(4, 4)).is_empty());
    assert!(d.occurrences(pos(5, 4)).is_empty());
}

#[test]
fn multiline_params_strings_and_comments() {
    let d = Document::open(
        "def f(\n    a: uint256,\n):\n    \"\"\"\na\n    \"\"\"\n    log Something(a) # a\n    self.f(a)",
        1,
    );
    group(&d, &[(1, 4, Declare), (6, 18, Read), (7, 11, Read)]);
    group(&d, &[(0, 4, Declare), (7, 9, Read)]);
}

#[test]
fn incremental_rebind_and_shift() {
    let mut d = Document::open(
        "X: constant(uint256) = 1\ndef a():\n    return X\ndef b():\n    return X",
        1,
    );
    d.change(vec![edit(2, 4, 4, "# hello\n    ")], 2).unwrap();
    assert_eq!(d.rebound, 1);
    group(&d, &[(0, 0, Declare), (3, 11, Read), (5, 11, Read)]);
    d.change(vec![edit(0, 0, 1, "Y")], 3).unwrap();
    assert_eq!(d.rebound, 3);
    assert!(d.occurrences(pos(3, 11)).is_empty());
}

#[test]
fn utf16_batch_is_atomic() {
    let mut d = Document::open("def f(x: uint256):\r\n    foo(\"🦀\", x)\r\n", 1);
    group(&d, &[(0, 6, Declare), (1, 14, Read)]);
    assert!(
        d.change(vec![edit(0, 6, 7, "y"), edit(1, 10, 11, "")], 2)
            .is_none()
    );
    assert_eq!(d.version, 1);
    group(&d, &[(0, 6, Declare), (1, 14, Read)]);
    d.change(
        vec![
            edit(1, 9, 11, "a"),
            edit(1, 13, 14, "y"),
            edit(0, 6, 7, "y"),
        ],
        3,
    )
    .unwrap();
    group(&d, &[(0, 6, Declare), (1, 13, Read)]);
    assert!(d.change(vec![edit(1, 0, 0, "#")], 2).is_none());
}

#[test]
fn incomplete_expression_does_not_consume_next_function() {
    let d = Document::open(
        "def broken():\n    self.f(\ndef f(y: uint256):\n    return y",
        1,
    );
    group(&d, &[(1, 9, Read), (2, 4, Declare)]);
    group(&d, &[(2, 6, Declare), (3, 11, Read)]);
}

#[test]
fn comment_change_in_triple_string_relexes_suffix() {
    let mut d = Document::open("def f(a: uint256):\n    #\n    return a", 1);
    d.change(vec![edit(1, 4, 5, "\"\"\"")], 2).unwrap();
    group(&d, &[(0, 6, Declare)]);
    d.change(vec![edit(1, 4, 7, "#")], 3).unwrap();
    group(&d, &[(0, 6, Declare), (2, 11, Read)]);
}

#[test]
fn duplicate_names_are_ambiguous() {
    let d = Document::open("x: uint256\nx: uint256\ndef f():\n    self.x = 2", 1);
    assert!(d.occurrences(pos(3, 9)).is_empty());
}

#[test]
fn mapping_writes_and_key_reads() {
    let d = Document::open(
        "balances: HashMap[address, uint256]\ndef f(who: address):\n    self.balances[who] += 1",
        1,
    );
    group(&d, &[(0, 0, Declare), (2, 9, Write)]);
    group(&d, &[(1, 6, Declare), (2, 18, Read)]);
}

#[test]
fn event_flag_interface() {
    let d = Document::open(
        "event Sent:\n    amt: uint256\nflag State:\n    OK\ninterface Coin:\n    def symbol() -> String[20]: view\ndef f(c: Coin):\n    log Sent(amt=1)\n    s: State = State.OK\n    staticcall c.symbol()",
        1,
    );
    group(&d, &[(1, 4, Declare), (7, 13, Write)]);
    group(&d, &[(3, 4, Declare), (8, 21, Read)]);
    group(&d, &[(5, 8, Declare), (9, 17, Read)]);
}

#[test]
fn incremental_matches_reopening_every_snapshot() {
    let text = include_str!("../examples/counter.vy");
    let mut doc = Document::open("", 0);
    let mut version = 0;
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            let prev = text.split('\n').nth(n - 1).unwrap().len() as u32;
            version += 1;
            doc.change(vec![edit(n as u32 - 1, prev, prev, "\n")], version)
                .unwrap();
        }
        for (col, c) in line.char_indices() {
            version += 1;
            doc.change(
                vec![edit(n as u32, col as u32, col as u32, &c.to_string())],
                version,
            )
            .unwrap();
            let snapshot = text.split('\n').take(n).map(|s| s.len() + 1).sum::<usize>() + col + 1;
            let fresh = Document::open(&text[..snapshot], version);
            assert_eq!(doc.tokens(), fresh.tokens());
            for (r, source) in text[..snapshot].lines().enumerate() {
                for c in 0..source.len() {
                    let p = pos(r as u32, c as u32);
                    let sites = |d: &Document| {
                        d.occurrences(p)
                            .iter()
                            .map(|s| (s.range, s.access))
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(sites(&doc), sites(&fresh));
                }
            }
        }
    }
}

fn semantic_tokens<'a>(
    doc: &Document,
    source: &'a str,
) -> Vec<(usize, &'a str, &'static str, u32)> {
    let mut line = 0;
    let mut col = 0;
    let mut tokens = Vec::new();
    let data = doc.tokens();
    let (chunks, remainder) = data.as_chunks::<5>();
    assert!(remainder.is_empty());
    for &[delta, offset, length, kind, flags] in chunks {
        line += delta as usize;
        col = if delta == 0 { col } else { 0 } + offset as usize;
        let text = &source.lines().nth(line).unwrap()[col..col + length as usize];
        tokens.push((line, text, LEGEND[kind as usize], flags));
    }
    tokens
}

#[test]
fn constant_semantic_tokens() {
    let source = "LIMIT: public(constant(uint256)) = 5
RATE: constant(uint256) = 2
OWNER: immutable(address)
def f():
    return LIMIT + RATE
def g(LIMIT: uint256):
    return LIMIT";
    let doc = Document::open(source, 1);
    let names: Vec<_> = semantic_tokens(&doc, source)
        .into_iter()
        .filter(|(_, text, _, _)| matches!(*text, "LIMIT" | "RATE" | "OWNER"))
        .collect();
    assert_eq!(
        names,
        [
            (0, "LIMIT", "property", 13),
            (1, "RATE", "property", 13),
            (2, "OWNER", "property", 5),
            (4, "LIMIT", "property", 12),
            (4, "RATE", "property", 12),
            (5, "LIMIT", "parameter", 1),
            (6, "LIMIT", "parameter", 0),
        ]
    );
    group(&doc, &[(0, 0, Declare), (4, 11, Read)]);
}

#[test]
fn immutable_semantic_tokens() {
    let source = "OWNER: public(immutable(address))
@deploy
def __init__():
    OWNER = msg.sender
def owner() -> address:
    return OWNER
def local(OWNER: address) -> address:
    return OWNER";
    let mut doc = Document::open(source, 1);
    let owners = |doc: &Document, source: &str| {
        semantic_tokens(doc, source)
            .into_iter()
            .filter(|(_, text, _, _)| *text == "OWNER")
            .map(|(line, _, kind, flags)| (line, kind, flags))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        owners(&doc, source),
        [
            (0, "property", 5),
            (3, "property", 4),
            (5, "property", 4),
            (6, "parameter", 1),
            (7, "parameter", 0),
        ]
    );
    group(&doc, &[(0, 0, Declare), (3, 4, Write), (5, 11, Read)]);
    doc.change(vec![edit(0, 14, 23, "constant")], 2).unwrap();
    let updated = source.replace("immutable", "constant");
    assert_eq!(owners(&doc, &updated)[2], (5, "property", 12));
}

#[test]
fn builtin_semantic_tokens() {
    let source = "def f():
    assert msg.sender == tx.origin
    return convert(len(msg.data), uint256) + block.timestamp + MAX_UINT256
def g(msg: Foo, len: uint256):
    return msg.sender + len + other.max() + chain.id + self.balance";
    let doc = Document::open(source, 1);
    let tokens: Vec<_> = semantic_tokens(&doc, source)
        .into_iter()
        .filter(|(line, text, _, _)| {
            matches!(line, 1 | 2 | 4) && !matches!(*text, "return" | "+" | "assert" | "==")
        })
        .map(|(_, text, kind, flags)| (text, kind, flags))
        .collect();
    assert_eq!(
        tokens,
        [
            ("msg", "keyword", 2),
            ("sender", "property", 14),
            ("tx", "keyword", 2),
            ("origin", "property", 14),
            ("convert", "function", 2),
            ("len", "function", 2),
            ("msg", "keyword", 2),
            ("data", "property", 14),
            ("uint256", "type", 2),
            ("block", "keyword", 2),
            ("timestamp", "property", 14),
            ("MAX_UINT256", "property", 14),
            ("msg", "parameter", 0),
            ("len", "parameter", 0),
            ("chain", "keyword", 2),
            ("id", "property", 14),
            ("self", "keyword", 0),
            ("balance", "property", 6),
        ]
    );
    assert!(doc.occurrences(pos(1, 11)).is_empty());
    assert!(doc.occurrences(pos(2, 11)).is_empty());
}

fn hover_text(d: &Document, line: u32, col: u32) -> String {
    let hover = d.hover(pos(line, col), &MarkupKind::PlainText).unwrap();
    let lsp_types::HoverContents::Markup(content) = hover.contents else {
        panic!("expected hover markup")
    };
    content.value
}

#[test]
fn hover_resolves_docs_and_tracks_edits() {
    let mut doc = Document::open(include_str!("../examples/natspec.vy"), 1);
    let call = hover_text(&doc, 20, 18);
    assert_eq!(call, hover_text(&doc, 7, 4));
    assert_eq!(
        call,
        "def _quote(amount: uint256) -> uint256:\n\n@notice Calculate the total with fees.\n@dev The fee is added once per quote.\n@param amount Amount before fees.\n@return Total amount due."
    );
    assert_eq!(
        hover_text(&doc, 15, 25),
        "fee: public(uint256)\n\n@notice Amount added to every quote."
    );
    assert_eq!(
        hover_text(&doc, 15, 11),
        "def _quote(amount: uint256) -> uint256:\n\n@param amount Amount before fees."
    );
    assert_eq!(
        hover_text(&doc, 20, 23),
        "def quote(amount: uint256) -> uint256:"
    );
    assert!(doc.hover(pos(9, 14), &MarkupKind::PlainText).is_none());
    assert!(doc.hover(pos(20, 22), &MarkupKind::PlainText).is_none());
    doc.change(vec![edit(9, 12, 21, "Compute")], 2).unwrap();
    assert!(hover_text(&doc, 20, 18).contains("@notice Compute the total"));
}

#[test]
fn hover_multiline_params_and_decorated_comments() {
    let doc = Document::open(
        "# @notice Find a value.\n# @param ab Other value.\n# @param a First\n#   value.\n@external\n@view\ndef find(\n    a: uint256,\n    ab: uint256\n) -> uint256:\n    return a",
        1,
    );
    let text = hover_text(&doc, 10, 11);
    assert_eq!(text, hover_text(&doc, 7, 4));
    assert!(text.ends_with("\n\n@param a First value."));
    assert!(hover_text(&doc, 6, 4).contains("@notice Find a value."));
}

#[test]
fn hover_ignores_unrelated_strings_and_ambiguous_names() {
    let doc = Document::open(
        "x: uint256\nx: uint256\ndef f():\n    self.x = 2\n    log Something(\"@notice unrelated\")\ndef g():\n    '''Plain documentation.'''\n    pass",
        1,
    );
    assert!(doc.hover(pos(3, 9), &MarkupKind::PlainText).is_none());
    assert_eq!(hover_text(&doc, 2, 4), "def f():");
    assert_eq!(hover_text(&doc, 5, 4), "def g():\n\nPlain documentation.");
}

#[test]
fn hover_preserves_comment_boundaries() {
    let doc = Document::open(
        "# @version ^0.4.1\n# @notice Stored value.\nx: uint256 # ordinary comment\ny: uint256 # @notice Another value.\ndef f():\n    # implementation note\n    return self.y",
        1,
    );
    assert_eq!(
        hover_text(&doc, 2, 0),
        "x: uint256\n\n@notice Stored value."
    );
    assert_eq!(
        hover_text(&doc, 6, 16),
        "y: uint256\n\n@notice Another value."
    );
    assert_eq!(hover_text(&doc, 4, 4), "def f():");
}

#[test]
fn builtin_hover_explains_types_and_capabilities() {
    let source = "@payable
def f(n: uint256):
    raw_call(msg.sender, msg.data)
    assert msg.value >= n
    assert block.timestamp > 0
    assert chain.id == 1
    assert tx.origin != self";
    let doc = Document::open(source, 1);
    assert!(hover_text(&doc, 0, 1).contains("msg.value"));
    assert!(hover_text(&doc, 1, 10).contains("256-bit unsigned"));
    let call = hover_text(&doc, 2, 4);
    assert!(call.contains("raw_call(to: address, data: Bytes"));
    assert!(call.contains("revert_on_failure=False"));
    assert!(call.contains("(bool, Bytes[N])"));
    assert!(hover_text(&doc, 2, 13).contains("msg.value: uint256"));
    assert!(hover_text(&doc, 2, 17).contains("msg.sender: address"));
    assert!(hover_text(&doc, 2, 29).contains("compile-time constant"));
    assert!(hover_text(&doc, 3, 15).contains("payable"));
    assert!(hover_text(&doc, 4, 17).contains("block.timestamp: uint256"));
    assert!(hover_text(&doc, 5, 17).contains("chain.id: uint256"));
    assert!(hover_text(&doc, 6, 14).contains("tx.origin: address"));
    assert!(hover_text(&doc, 6, 24).contains("self.balance: uint256"));
    assert!(doc.hover(pos(2, 16), &MarkupKind::PlainText).is_none());
    assert!(doc.hover(pos(2, 12), &MarkupKind::PlainText).is_none());
}

#[test]
fn builtin_hover_respects_bindings_and_token_boundaries() {
    let doc = Document::open(
        "def f(msg: Foo, len: uint256):
    return msg.sender + len + other.max()
def g():
    return \"len(msg.data)\" # block.timestamp
def h():
    return self.balance
balance: uint256
def k():
    return shift(1, 2)",
        1,
    );
    assert!(hover_text(&doc, 1, 11).starts_with("def f("));
    assert!(hover_text(&doc, 1, 24).starts_with("def f("));
    assert!(doc.hover(pos(1, 15), &MarkupKind::PlainText).is_none());
    assert!(doc.hover(pos(1, 36), &MarkupKind::PlainText).is_none());
    assert!(doc.hover(pos(3, 12), &MarkupKind::PlainText).is_none());
    assert!(doc.hover(pos(3, 31), &MarkupKind::PlainText).is_none());
    assert_eq!(hover_text(&doc, 5, 16), "balance: uint256");
    assert!(hover_text(&doc, 8, 11).contains("Deprecated"));
    assert!(doc.hover(pos(100, 0), &MarkupKind::PlainText).is_none());
}

#[test]
fn markdown_hover_blocks() {
    let doc = Document::open(
        "def f():\n    \"\"\"@notice Check [link](demo) <value>.\"\"\"\n    raw_call(msg.sender, msg.data)",
        1,
    );
    let markdown = |line, col| {
        let hover = doc.hover(pos(line, col), &MarkupKind::Markdown).unwrap();
        let lsp_types::HoverContents::Markup(content) = hover.contents else {
            panic!("expected hover markup")
        };
        content.value
    };
    assert!(markdown(0, 4).contains(r"Check \[link\](demo) \<value\>."));
    assert!(markdown(2, 4).starts_with("```vyper\nraw_call(\n    to: address,\n    data: Bytes,"));
    assert!(markdown(2, 13).contains("```vyper\nmsg.sender: address\nmsg.value: uint256"));
    assert_eq!(
        hover_format(
            &json!({"capabilities":{"textDocument":{"hover":{"contentFormat":["plaintext","markdown"]}}}})
        ),
        MarkupKind::PlainText
    );
}
