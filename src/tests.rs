use super::*;
use analysis::Access::*;
use lsp_types::{Range, TextDocumentContentChangeEvent as Change};

// ---------------------------------------------------------------------------
// Positions
// ---------------------------------------------------------------------------

/// The LSP position (UTF-16 column) of a byte offset in `text`.
fn position(text: &str, offset: usize) -> Position {
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    Position::new(
        before.matches('\n').count() as u32,
        before[line_start..].encode_utf16().count() as u32,
    )
}

/// The position marked by `$` in `pattern`, which must occur exactly once in `text`.
///
/// `at(src, "self.$fee")` is the position of `fee` in the only `self.fee` of `src`.
fn at(text: &str, pattern: &str) -> Position {
    let (before, after) = pattern
        .split_once('$')
        .expect("the pattern marks the cursor with $");
    let needle = format!("{before}{after}");
    let mut found = text.match_indices(&needle).map(|(i, _)| i);
    let offset = found
        .next()
        .unwrap_or_else(|| panic!("{needle:?} is not in the text"));
    assert!(found.next().is_none(), "{needle:?} occurs more than once");
    position(text, offset + before.len())
}

/// Where the symbol at `p` occurs, as (start, access) pairs in document order.
fn occurrences(doc: &Document, p: Position) -> Vec<(Position, Access)> {
    doc.occurrences(p)
        .iter()
        .map(|s| (s.range.start, s.access))
        .collect()
}

// ---------------------------------------------------------------------------
// Annotated sources
// ---------------------------------------------------------------------------

/// Source text with marks taken from annotation lines.
///
/// An annotation line starts with `^` (after any indentation). The caret points at a name on
/// the closest code line above it, followed by a group label and an access:
///
/// ```text
/// balance: public(uint256)
/// ^ balance decl
///     self.balance = 1
///          ^ balance write
/// ```
///
/// `^ none` marks a position that must resolve to nothing.
struct Annotated {
    text: String,
    marks: Vec<Mark>,
}

struct Mark {
    at: Position,
    label: String,
    access: Option<Access>,
}

fn annotated(source: &str) -> Annotated {
    let mut code: Vec<&str> = vec![];
    let mut marks = vec![];
    for line in source.strip_prefix('\n').unwrap_or(source).lines() {
        let Some(column) = line
            .trim_start()
            .starts_with('^')
            .then(|| line.find('^').unwrap())
        else {
            code.push(line);
            continue;
        };
        let target = code.last().expect("an annotation follows a code line");
        let utf16 = target[..target
            .char_indices()
            .nth(line[..column].chars().count())
            .unwrap()
            .0]
            .encode_utf16()
            .count();
        let mut words = line[column + 1..].split_whitespace();
        let label = words
            .next()
            .expect("the caret is followed by a label")
            .to_owned();
        let access = match words.next() {
            Some("decl") => Some(Declare),
            Some("read") => Some(Read),
            Some("write") => Some(Write),
            None if label == "none" => None,
            other => panic!("unknown access {other:?} in {line:?}"),
        };
        marks.push(Mark {
            at: Position::new(code.len() as u32 - 1, utf16 as u32),
            label,
            access,
        });
    }
    Annotated {
        text: code.join("\n"),
        marks,
    }
}

impl Annotated {
    fn open(&self) -> Document {
        Document::open(&self.text, 1)
    }

    /// From every mark, the occurrences are exactly the marks with the same label.
    fn check(&self, doc: &Document) {
        for mark in &self.marks {
            let mut expected: Vec<_> = self
                .marks
                .iter()
                .filter(|m| m.label == mark.label)
                .filter_map(|m| Some((m.at, m.access?)))
                .collect();
            expected.sort_by_key(|(p, _)| (p.line, p.character));
            assert_eq!(
                occurrences(doc, mark.at),
                expected,
                "occurrences of `{}` from line {}, column {}",
                mark.label,
                mark.at.line + 1,
                mark.at.character + 1,
            );
        }
    }
}

fn check(source: &str) {
    let source = annotated(source);
    source.check(&source.open());
}

// ---------------------------------------------------------------------------
// Editing
// ---------------------------------------------------------------------------

fn change(start: Position, end: Position, text: &str) -> Change {
    Change {
        range: Some(Range::new(start, end)),
        text: text.into(),
        range_length: None,
    }
}

/// A document edited through `textDocument/didChange`, with a copy of its expected text.
struct Buffer {
    doc: Document,
    text: String,
    version: i32,
}

impl Buffer {
    fn open(text: &str) -> Self {
        Self {
            doc: Document::open(text, 0),
            text: text.into(),
            version: 0,
        }
    }

    fn splice(&mut self, start: usize, end: usize, with: &str) {
        let edit = change(position(&self.text, start), position(&self.text, end), with);
        self.version += 1;
        self.doc.change(vec![edit], self.version).unwrap();
        self.text.replace_range(start..end, with);
    }

    /// Replaces the only occurrence of `find`.
    fn replace(&mut self, find: &str, with: &str) {
        let mut found = self.text.match_indices(find).map(|(i, _)| i);
        let start = found
            .next()
            .unwrap_or_else(|| panic!("{find:?} is not in the text"));
        assert!(found.next().is_none(), "{find:?} occurs more than once");
        self.splice(start, start + find.len(), with);
    }

    fn append(&mut self, text: &str) {
        let end = self.text.len();
        self.splice(end, end, text);
    }

    /// The text must match `expected` once annotations are removed, then the marks are checked.
    fn check(&self, expected: &str) {
        let expected = annotated(expected);
        assert_eq!(self.text, expected.text);
        assert_eq!(self.doc.tokens(), expected.open().tokens());
        expected.check(&self.doc);
    }
}

// ---------------------------------------------------------------------------
// Binding
// ---------------------------------------------------------------------------

#[test]
fn same_symbol_from_any_occurrence() {
    check(
        r#"
#pragma version ^0.4.1

balance: public(uint256)
^ balance decl

@external
def deposit(amount: uint256):
            ^ deposit.amount decl
    previous: uint256 = self.balance
    ^ previous decl
                             ^ balance read
    self.balance = previous + amount
         ^ balance write
                   ^ previous read
                              ^ deposit.amount read

@external
def withdraw(amount: uint256):
             ^ withdraw.amount decl
    assert self.balance >= amount
                ^ balance read
                           ^ withdraw.amount read
    self.balance -= amount
         ^ balance write
                    ^ withdraw.amount read
"#,
    );
}

#[test]
fn fields_with_the_same_name_stay_apart() {
    check(
        r#"
struct A:
    x: uint256
    ^ A.x decl
struct B:
    x: uint256
    ^ B.x decl
def f(b: B):
    a: A = A(x=1)
             ^ A.x write
    a.x = b.x
      ^ A.x write
            ^ B.x read
"#,
    );
}

#[test]
fn locals_live_until_their_block_ends() {
    check(
        r#"
def f():
    for i: uint256 in range(4):
        ^ i decl
        y: uint256 = i
        ^ y decl
                     ^ i read
        z: uint256 = y
                     ^ y read
    i
    ^ none
    y
    ^ none
"#,
    );
}

#[test]
fn strings_and_comments_are_not_references() {
    check(
        r#"
def f(
    ^ f decl
    a: uint256,
    ^ a decl
):
    """
a
^ none
    """
    log Something(a) # a
                  ^ a read
                       ^ none
    self.f(a)
         ^ f read
           ^ a read
"#,
    );
}

#[test]
fn an_unclosed_call_does_not_swallow_the_next_function() {
    check(
        r#"
def broken():
    self.f(
         ^ f read
def f(y: uint256):
    ^ f decl
      ^ y decl
    return y
           ^ y read
"#,
    );
}

#[test]
fn duplicate_declarations_resolve_to_nothing() {
    check(
        r#"
x: uint256
^ none
x: uint256
^ none
def f():
    self.x = 2
         ^ none
"#,
    );
}

#[test]
fn writing_through_a_mapping_writes_the_mapping() {
    check(
        r#"
balances: HashMap[address, uint256]
^ balances decl
def f(who: address):
      ^ who decl
    self.balances[who] += 1
         ^ balances write
                  ^ who read
"#,
    );
}

#[test]
fn event_flag_and_interface_members() {
    check(
        r#"
event Sent:
    amt: uint256
    ^ Sent.amt decl
flag State:
    OK
    ^ State.OK decl
interface Coin:
    def symbol() -> String[20]: view
        ^ Coin.symbol decl
def f(c: Coin):
    log Sent(amt=1)
             ^ Sent.amt write
    s: State = State.OK
                     ^ State.OK read
    staticcall c.symbol()
                 ^ Coin.symbol read
"#,
    );
}

#[test]
fn custom_errors_and_their_fields() {
    check(
        r#"
error Denied:
      ^ Denied decl
    caller: address
    ^ caller decl
    error: uint256
    ^ code decl
error Paused: pass
      ^ Paused decl
def f(error: uint256):
      ^ param decl
    assert error > 1, Denied(caller=self, error=error)
           ^ param read
                      ^ Denied read
                             ^ caller write
                                          ^ code write
                                                ^ param read
    raise Paused()
          ^ Paused read
"#,
    );
    // On Vyper 0.4, `error` can name a top-level variable.
    check(
        r#"
error: public(uint256)
^ error decl
def f():
    self.error = 1
         ^ error write
"#,
    );
}

// ---------------------------------------------------------------------------
// Incremental edits
// ---------------------------------------------------------------------------

#[test]
fn contextual_keywords_are_names_outside_top_level_declarations() {
    let source = r#"
struct Proof:
    flag: bool
    ^ field decl
flag Side:
^ none
    flag
    ^ member decl
def flag(flag: bool) -> bool:
    ^ function decl
         ^ param decl
    p: Proof = Proof(flag=flag)
                     ^ field write
                          ^ param read
    return self.flag(p.flag)
                ^ function read
                       ^ field read
def g(sides: Side[2]):
    for flag: Side in sides:
        ^ loop decl
        assert flag == Side.flag
               ^ loop read
                            ^ member read
"#;
    check(source);
    let source = annotated(source).text;
    assert_eq!(issues(&source), []);

    for word in ["exports", "implements", "initializes", "uses"] {
        let source = source
            .replace("flag Side", "enum Side")
            .replace("flag", word);
        let doc = Document::open(&source, 1);
        for (usage, count) in [("(${}=", 3), ("return self.${}(", 2), ("Side.${}", 2)] {
            let p = at(&source, &usage.replace("{}", word));
            assert_eq!(doc.occurrences(p).len(), count, "{usage} for {word}");
        }
        assert_eq!(issues(&source), [], "{word}");
    }
}

#[test]
fn edits_rebind_only_what_they_affect() {
    let mut buffer =
        Buffer::open("X: constant(uint256) = 1\ndef a():\n    return X\ndef b():\n    return X");

    buffer.replace("def a():\n", "def a():\n    # hello\n");
    assert_eq!(buffer.doc.rebound, 1, "only `a` changed");
    buffer.check(
        r#"
X: constant(uint256) = 1
^ X decl
def a():
    # hello
    return X
           ^ X read
def b():
    return X
           ^ X read
"#,
    );

    buffer.replace("X: constant", "Y: constant");
    assert_eq!(
        buffer.doc.rebound, 3,
        "renaming a global rebinds every item"
    );
    buffer.check(
        r#"
Y: constant(uint256) = 1
def a():
    # hello
    return X
           ^ none
def b():
    return X
           ^ none
"#,
    );
}

#[test]
fn opening_a_string_relexes_the_rest_of_the_file() {
    let mut buffer = Buffer::open("def f(a: uint256):\n    #\n    return a");

    buffer.replace("#", r#"""""#);
    buffer.check(
        r#"
def f(a: uint256):
      ^ a decl
    """
    return a
           ^ none
"#,
    );

    buffer.replace(r#"""""#, "#");
    buffer.check(
        r#"
def f(a: uint256):
      ^ a decl
    #
    return a
           ^ a read
"#,
    );
}

#[test]
fn a_batch_with_an_invalid_edit_is_rejected_whole() {
    // CRLF line endings, and a crab that takes two UTF-16 units: `x` on line 1 is at column 14.
    let mut doc = Document::open("def f(x: uint256):\r\n    foo(\"🦀\", x)\r\n", 1);
    let param = [(pos(0, 6), Declare), (pos(1, 14), Read)];
    assert_eq!(occurrences(&doc, pos(0, 6)), param);

    // Column 10 is between the crab's two UTF-16 units, so even the valid rename is dropped.
    let split_crab = change(pos(1, 10), pos(1, 11), "");
    let rename = change(pos(0, 6), pos(0, 7), "y");
    assert!(doc.change(vec![rename, split_crab], 2).is_none());
    assert_eq!(doc.version, 1);
    assert_eq!(occurrences(&doc, pos(0, 6)), param);

    // Edits in a batch apply in order: `"🦀"` becomes `"a"`, then `x` becomes `y` on both lines.
    let batch = vec![
        change(pos(1, 9), pos(1, 11), "a"),
        change(pos(1, 13), pos(1, 14), "y"),
        change(pos(0, 6), pos(0, 7), "y"),
    ];
    doc.change(batch, 3).unwrap();
    assert_eq!(
        occurrences(&doc, pos(0, 6)),
        [(pos(0, 6), Declare), (pos(1, 13), Read)]
    );

    // A version older than the current one is ignored.
    assert!(
        doc.change(vec![change(pos(1, 0), pos(1, 0), "#")], 2)
            .is_none()
    );
}

fn pos(line: u32, column: u32) -> Position {
    Position::new(line, column)
}

#[test]
fn typing_a_file_matches_reopening_it_after_every_keystroke() {
    let text = include_str!("../examples/counter.vy");
    let mut buffer = Buffer::open("");
    for character in text.chars() {
        buffer.append(&character.to_string());
        let fresh = Document::open(&buffer.text, buffer.version);
        assert_eq!(buffer.doc.diagnostics(), fresh.diagnostics());
        assert_eq!(
            buffer.doc.tokens(),
            fresh.tokens(),
            "tokens of {:?}",
            buffer.text
        );
        for (offset, _) in buffer.text.char_indices() {
            let p = position(&buffer.text, offset);
            assert_eq!(
                occurrences(&buffer.doc, p),
                occurrences(&fresh, p),
                "occurrences at {p:?} in {:?}",
                buffer.text
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Semantic tokens
// ---------------------------------------------------------------------------

/// Decoded semantic tokens: (line, text, token type, modifiers separated by spaces).
fn semantic_tokens<'a>(
    doc: &Document,
    source: &'a str,
) -> Vec<(usize, &'a str, &'static str, String)> {
    let mut line = 0;
    let mut column = 0;
    let data = doc.tokens();
    let (chunks, remainder) = data.as_chunks::<5>();
    assert!(remainder.is_empty());
    chunks
        .iter()
        .map(|&[delta_line, delta_column, length, kind, flags]| {
            line += delta_line as usize;
            column = if delta_line == 0 { column } else { 0 } + delta_column as usize;
            let text = &source.lines().nth(line).unwrap()[column..column + length as usize];
            let modifiers = analysis::MODIFIERS
                .iter()
                .enumerate()
                .filter(|(bit, _)| flags & (1 << bit) != 0)
                .map(|(_, name)| *name)
                .collect::<Vec<_>>()
                .join(" ");
            (line, text, LEGEND[kind as usize], modifiers)
        })
        .collect()
}

#[test]
fn constants_are_readonly_static_properties() {
    let source = "\
LIMIT: public(constant(uint256)) = 5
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
    let row = |line, text, kind, modifiers: &str| (line, text, kind, modifiers.to_owned());
    assert_eq!(
        names,
        [
            row(0, "LIMIT", "property", "declaration readonly static"),
            row(1, "RATE", "property", "declaration readonly static"),
            row(2, "OWNER", "property", "declaration readonly"),
            row(4, "LIMIT", "property", "readonly static"),
            row(4, "RATE", "property", "readonly static"),
            row(5, "LIMIT", "parameter", "declaration"),
            row(6, "LIMIT", "parameter", ""),
        ]
    );
    let declaration = at(source, "$LIMIT: public");
    let read = at(source, "return $LIMIT + RATE");
    assert_eq!(
        occurrences(&doc, read),
        [(declaration, Declare), (read, Read)]
    );
}

#[test]
fn immutables_are_readonly_until_they_become_constants() {
    let source = "\
OWNER: public(immutable(address))
@deploy
def __init__():
    OWNER = msg.sender
def owner() -> address:
    return OWNER
def local(OWNER: address) -> address:
    return OWNER";
    let owners = |doc: &Document, source: &str| {
        semantic_tokens(doc, source)
            .into_iter()
            .filter(|(_, text, _, _)| *text == "OWNER")
            .map(|(line, _, kind, modifiers)| (line, kind, modifiers))
            .collect::<Vec<_>>()
    };
    let row = |line, kind, modifiers: &str| (line, kind, modifiers.to_owned());

    let mut buffer = Buffer::open(source);
    assert_eq!(
        owners(&buffer.doc, source),
        [
            row(0, "property", "declaration readonly"),
            row(3, "property", "readonly"),
            row(5, "property", "readonly"),
            row(6, "parameter", "declaration"),
            row(7, "parameter", ""),
        ]
    );
    let declaration = at(source, "$OWNER: public");
    let write = at(source, "    $OWNER = msg");
    let read = at(source, "return $OWNER\ndef local");
    assert_eq!(
        occurrences(&buffer.doc, read),
        [(declaration, Declare), (write, Write), (read, Read)]
    );

    buffer.replace("immutable", "constant");
    assert_eq!(
        owners(&buffer.doc, &buffer.text)[2],
        row(5, "property", "readonly static")
    );
}

#[test]
fn builtins_are_default_library_tokens() {
    let source = "\
def f():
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
        .map(|(_, text, kind, modifiers)| (text, kind, modifiers))
        .collect();
    let row = |text, kind, modifiers: &str| (text, kind, modifiers.to_owned());
    assert_eq!(
        tokens,
        [
            // def f(): environment variables and builtin functions
            row("msg", "keyword", "defaultLibrary"),
            row("sender", "property", "defaultLibrary readonly static"),
            row("tx", "keyword", "defaultLibrary"),
            row("origin", "property", "defaultLibrary readonly static"),
            row("convert", "function", "defaultLibrary"),
            row("len", "function", "defaultLibrary"),
            row("msg", "keyword", "defaultLibrary"),
            row("data", "property", "defaultLibrary readonly static"),
            row("uint256", "type", "defaultLibrary"),
            row("block", "keyword", "defaultLibrary"),
            row("timestamp", "property", "defaultLibrary readonly static"),
            row("MAX_UINT256", "property", "defaultLibrary readonly static"),
            // def g(msg, len): parameters shadow the builtins
            row("msg", "parameter", ""),
            row("len", "parameter", ""),
            row("chain", "keyword", "defaultLibrary"),
            row("id", "property", "defaultLibrary readonly static"),
            row("self", "keyword", ""),
            row("balance", "property", "defaultLibrary readonly"),
        ]
    );
    assert_eq!(occurrences(&doc, at(source, "assert $msg")), []);
    assert_eq!(occurrences(&doc, at(source, "return $convert")), []);
}

// ---------------------------------------------------------------------------
// Hover
// ---------------------------------------------------------------------------

/// The plain-text hover at `p`, if any.
fn hover(doc: &Document, p: Position) -> Option<String> {
    let hover = doc.hover(p, &MarkupKind::PlainText)?;
    let lsp_types::HoverContents::Markup(content) = hover.contents else {
        panic!("expected hover markup")
    };
    Some(content.value)
}

#[test]
fn hover_shows_natspec_and_follows_edits() {
    let mut buffer = Buffer::open(include_str!("../examples/natspec.vy"));
    let hover_on = |buffer: &Buffer, pattern| hover(&buffer.doc, at(&buffer.text, pattern));

    let quote = hover_on(&buffer, "self.$_quote");
    assert_eq!(quote, hover_on(&buffer, "def $_quote"));
    assert_eq!(
        quote.unwrap(),
        "\
def _quote(amount: uint256) -> uint256:

@notice Calculate the total with fees.
@dev The fee is added once per quote.
@param amount Amount before fees.
@return Total amount due."
    );
    assert_eq!(
        hover_on(&buffer, "self.$fee").unwrap(),
        "fee: public(uint256)\n\n@notice Amount added to every quote."
    );
    assert_eq!(
        hover_on(&buffer, "return $amount + self.fee").unwrap(),
        "def _quote(amount: uint256) -> uint256:\n\n@param amount Amount before fees."
    );
    assert_eq!(
        hover_on(&buffer, "_quote($amount)").unwrap(),
        "def quote(amount: uint256) -> uint256:"
    );
    assert_eq!(
        hover_on(&buffer, "@notice $Calculate"),
        None,
        "inside a docstring"
    );
    assert_eq!(hover_on(&buffer, "_quote$(amount)"), None, "on punctuation");

    buffer.replace("Calculate", "Compute");
    assert!(
        hover_on(&buffer, "self.$_quote")
            .unwrap()
            .contains("@notice Compute the total")
    );
}

#[test]
fn hover_joins_multiline_params_and_reads_comments_above_decorators() {
    let source = "\
# @notice Find a value.
# @param ab Other value.
# @param a First
#   value.
@external
@view
def find(
    a: uint256,
    ab: uint256
) -> uint256:
    return a";
    let doc = Document::open(source, 1);
    let param = hover(&doc, at(source, "return $a")).unwrap();
    assert_eq!(
        Some(&param),
        hover(&doc, at(source, "    $a: uint256")).as_ref()
    );
    assert!(param.ends_with("\n\n@param a First value."), "{param}");
    assert!(
        hover(&doc, at(source, "def $find"))
            .unwrap()
            .contains("@notice Find a value.")
    );
}

#[test]
fn hover_ignores_unrelated_strings_and_ambiguous_names() {
    let source = "\
x: uint256
x: uint256
def f():
    self.x = 2
    log Something(\"@notice unrelated\")
def g():
    '''Plain documentation.'''
    pass";
    let doc = Document::open(source, 1);
    assert_eq!(hover(&doc, at(source, "self.$x")), None);
    assert_eq!(hover(&doc, at(source, "def $f")).unwrap(), "def f():");
    assert_eq!(
        hover(&doc, at(source, "def $g")).unwrap(),
        "def g():\n\nPlain documentation."
    );
}

#[test]
fn hover_only_uses_natspec_comments() {
    let source = "\
# @version ^0.4.1
# @notice Stored value.
x: uint256 # ordinary comment
y: uint256 # @notice Another value.
def f():
    # implementation note
    return self.y";
    let doc = Document::open(source, 1);
    assert_eq!(
        hover(&doc, at(source, "$x: uint256")).unwrap(),
        "x: uint256\n\n@notice Stored value."
    );
    assert_eq!(
        hover(&doc, at(source, "self.$y")).unwrap(),
        "y: uint256\n\n@notice Another value."
    );
    assert_eq!(hover(&doc, at(source, "def $f")).unwrap(), "def f():");
}

#[test]
fn builtin_hover_explains_types_and_capabilities() {
    let source = "\
@payable
def f(n: uint256):
    raw_call(msg.sender, msg.data)
    assert msg.value >= n
    assert block.timestamp > 0
    assert chain.id == 1
    assert tx.origin != self";
    let doc = Document::open(source, 1);
    let hover_on = |pattern| hover(&doc, at(source, pattern)).unwrap_or_default();

    assert!(hover_on("@$payable").contains("msg.value"));
    assert!(hover_on("n: $uint256").contains("256-bit unsigned"));
    let raw_call = hover_on("$raw_call");
    assert!(raw_call.contains("raw_call(to: address, data: Bytes"));
    assert!(raw_call.contains("revert_on_failure=False"));
    assert!(raw_call.contains("(bool, Bytes[N])"));
    assert!(hover_on("($msg.sender").contains("msg.value: uint256"));
    assert!(hover_on("msg.$sender").contains("msg.sender: address"));
    assert!(hover_on("msg.$data").contains("compile-time constant"));
    assert!(hover_on("msg.$value").contains("payable"));
    assert!(hover_on("block.$timestamp").contains("block.timestamp: uint256"));
    assert!(hover_on("chain.$id").contains("chain.id: uint256"));
    assert!(hover_on("tx.$origin").contains("tx.origin: address"));
    assert!(hover_on("!= $self").contains("self.balance: uint256"));
    assert_eq!(hover(&doc, at(source, "msg$.sender")), None, "on the dot");
    assert_eq!(
        hover(&doc, at(source, "raw_call$(")),
        None,
        "on the parenthesis"
    );
}

#[test]
fn inf_is_a_builtin_unless_the_contract_declares_it() {
    let source = "def f(xs: DynArray[uint256, INF]): ...";
    let doc = Document::open(source, 1);
    let inf = at(source, "$INF");
    assert!(hover(&doc, inf).unwrap().contains("Requires Vyper 0.5"));
    let token = semantic_tokens(&doc, source)
        .into_iter()
        .find(|(_, text, _, _)| *text == "INF")
        .unwrap();
    assert_eq!(token.2, "property");
    assert_eq!(token.3, "defaultLibrary readonly static");
    assert_eq!(labels("def f(xs: DynArray[uint256, IN$"), ["INF"]);

    // Vyper 0.4 doesn't reserve the name.
    let source = "INF: constant(uint256) = 10\ndef f(xs: DynArray[uint256, INF]): ...";
    let uri = project_uri("inf.vy");
    let mut ws = Workspace::default();
    ws.open(uri.clone(), Document::open(source, 1));
    let p = at(source, ", $INF");
    let text = hover(ws.buffer(&uri).unwrap(), p).unwrap();
    assert_eq!(text, "INF: constant(uint256) = 10");
    let result = rename(&mut ws, &uri, p, "LIMIT").unwrap();
    assert_eq!(edits(&result, &uri, "LIMIT"), [pos(0, 0), p]);
    assert_eq!(
        rename(&mut ws, &uri, at(source, "$f("), "INF").unwrap_err(),
        "`INF` is a reserved name"
    );
}

#[test]
fn hover_explains_abstract_methods_and_overrides() {
    let source = "import base\n@abstract\n@override(base)\ndef hook(): ...";
    let doc = Document::open(source, 1);
    for pattern in ["@$abstract", "@$override"] {
        let text = hover(&doc, at(source, pattern)).unwrap();
        assert!(text.contains("Requires Vyper 0.5"), "{text}");
    }
}

#[test]
fn builtin_hover_yields_to_bindings_strings_and_comments() {
    let source = "\
def f(msg: Foo, len: uint256):
    return msg.sender + len + other.max()
def g():
    return \"len(msg.data)\" # block.timestamp
def h():
    return self.balance
balance: uint256
def k():
    return shift(1, 2)";
    let doc = Document::open(source, 1);
    let hover_on = |pattern| hover(&doc, at(source, pattern));

    // Parameters named like builtins shadow them.
    assert!(
        hover_on("return $msg.sender")
            .unwrap()
            .starts_with("def f(")
    );
    assert!(hover_on("+ $len +").unwrap().starts_with("def f("));
    assert_eq!(hover_on("msg.$sender + len"), None);
    assert_eq!(hover_on("other.$max"), None);
    // Builtin names inside strings and comments are text.
    assert_eq!(hover_on("\"$len(msg.data)"), None);
    assert_eq!(hover_on("# $block"), None);
    // A declared state variable wins over the builtin `self.balance`.
    assert_eq!(hover_on("self.$balance").unwrap(), "balance: uint256");
    assert!(hover_on("$shift").unwrap().contains("Deprecated"));
    assert_eq!(hover(&doc, pos(100, 0)), None, "past the end of the file");
}

#[test]
fn hover_explains_pragmas() {
    let source = "# 🐍\n#  pragma  optimize codesize\n# @version 0.4.3\n#pragma venom-experimental\n# optimize later\n#pragma unknown";
    let doc = Document::open(source, 1);
    let hover_on = |pattern| hover(&doc, at(source, pattern));
    let text = hover_on("pragma  opti$mize").unwrap();
    assert!(
        text.starts_with("Vyper builtin pragma\n#pragma optimize\n\n"),
        "{text}"
    );
    assert!(hover_on("$@version").unwrap().contains("exactly"));
    assert!(hover_on("$venom-exp").unwrap().contains("Venom"));
    for pattern in ["$pragma  opti", "$codesize", "$optimize later", "$unknown"] {
        assert_eq!(hover_on(pattern), None, "{pattern}");
    }
    let range = doc
        .hover(at(source, "  $optimize"), &MarkupKind::PlainText)
        .and_then(|h| h.range)
        .unwrap();
    assert_eq!(range, Range::new(pos(1, 11), pos(1, 19)));
}

#[test]
fn markdown_hover_escapes_docs_and_fences_code() {
    let source = "\
def f():
    \"\"\"@notice Check [link](demo) <value>.\"\"\"
    raw_call(msg.sender, msg.data)";
    let doc = Document::open(source, 1);
    let markdown = |pattern| {
        let hover = doc
            .hover(at(source, pattern), &MarkupKind::Markdown)
            .unwrap();
        let lsp_types::HoverContents::Markup(content) = hover.contents else {
            panic!("expected hover markup")
        };
        content.value
    };
    assert!(markdown("def $f").contains(r"Check \[link\](demo) \<value\>."));
    assert!(
        markdown("$raw_call")
            .starts_with("```vyper\nraw_call(\n    to: address,\n    data: Bytes,")
    );
    assert!(markdown("($msg.sender").contains("```vyper\nmsg.sender: address\nmsg.value: uint256"));
}

#[test]
fn hover_prefers_plain_text_when_the_client_lists_it_first() {
    let init = json!({
        "capabilities": {"textDocument": {"hover": {"contentFormat": ["plaintext", "markdown"]}}}
    });
    assert_eq!(hover_format(&init), MarkupKind::PlainText);
}

// ---------------------------------------------------------------------------
// Workspace navigation
// ---------------------------------------------------------------------------

fn request(ws: &mut Workspace, uri: &str, position: Position, method: &str) -> Value {
    query(
        ws,
        &format!("textDocument/{method}"),
        &json!({"textDocument":{"uri":uri}, "position":position, "context":{"includeDeclaration":true}}),
        &MarkupKind::PlainText,
    ).unwrap()
}

/// A workspace that ignores the PATH and VIRTUAL_ENV this test process inherited.
fn workspace(init: &Value) -> Workspace {
    Workspace::configure(init, libraries::Environment::default())
}

fn project_uri(file: &str) -> String {
    let dir = std::env::temp_dir().join(format!("snekplate buffers {}", std::process::id()));
    url::Url::from_file_path(dir.join(file))
        .unwrap()
        .to_string()
}

#[test]
fn modules_link_types_directives_calls_and_events() {
    let main = project_uri("contracts/main.vy");
    let lib = project_uri("lib/ledger.vy");
    let api = project_uri("lib/Token.vyi");
    let module = r#"from ..contracts import main
struct Entry:
    amount: uint256
event Paid:
    value: uint256
balance: public(uint256)
LIMIT: constant(uint256) = 10
@deploy
def __init__():
    pass
@external
def credit():
    """@notice Adds funds."""
    self.balance += 1
"#;
    let contract = r#"from ..lib import ledger as bank
from ..lib import Token
initializes: bank
exports: (
    bank.credit,
    bank.__interface__,
)
@deploy
def __init__():
    bank.__init__()

def run(e: bank.Entry, t: Token):
    bank.balance += bank.LIMIT
    log bank.Paid(value=e.amount)
    x: bank.Entry = bank.Entry(amount=1)
    staticcall t.supply()
    staticcall Token(msg.sender).supply()
    bank.credit()
"#;
    let mut ws = Workspace::default();
    ws.open(main.clone(), Document::open(contract, 1));
    ws.open(lib.clone(), Document::open(module, 1));
    ws.open(
        api.clone(),
        Document::open("def supply() -> uint256: view", 1),
    );
    for (usage, decl) in [
        ("bank.$__init__", "def $__init__"),
        ("bank.$credit,", "def $credit"),
        ("bank.$balance", "$balance:"),
        ("bank.$LIMIT", "$LIMIT:"),
        ("bank.$Paid", "event $Paid"),
        ("Paid($value", "$value:"),
        ("e: bank.$Entry", "struct $Entry"),
        ("Entry($amount", "$amount:"),
        ("e.$amount", "$amount:"),
    ] {
        let d = request(&mut ws, &main, at(contract, usage), "definition");
        assert_eq!(d["uri"], lib, "{usage}");
        assert_eq!(d["range"]["start"], json!(at(module, decl)), "{usage}");
    }
    for usage in [
        "import $ledger",
        "as $bank",
        "initializes: $bank",
        "bank.$__interface__",
    ] {
        let d = request(&mut ws, &main, at(contract, usage), "definition");
        assert_eq!(d, json!({"uri":lib,"range":Range::default()}), "{usage}");
    }
    for usage in ["t.$supply", ").$supply"] {
        let d = request(&mut ws, &main, at(contract, usage), "definition");
        assert_eq!(d["uri"], api);
        assert_eq!(d["range"]["start"], json!(pos(0, 4)));
    }
    let p = at(contract, "bank.$credit()");
    let hover = request(&mut ws, &main, p, "hover");
    assert_eq!(hover["range"]["start"], json!(p));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Adds funds.")
    );
    let highlights = request(&mut ws, &main, p, "documentHighlight");
    assert_eq!(highlights.as_array().unwrap().len(), 2);
    let refs = request(&mut ws, &lib, at(module, "def $credit"), "references");
    assert_eq!(refs.as_array().unwrap().len(), 2);
    assert!(refs.as_array().unwrap().iter().all(|r| r["uri"] == main));
    let tokens = semantic_tokens(ws.prepare(&main).unwrap(), contract);
    assert!(tokens.contains(&(p.line as usize, "credit", "function", String::new())));
    assert!(tokens.contains(&(p.line as usize, "bank", "namespace", String::new())));
}

#[test]
fn module_names_do_not_leak_between_files_or_shadow_locals() {
    let main = project_uri("main.vy");
    let lib = project_uri("one.vy");
    let other = project_uri("two.vy");
    let mut ws = Workspace::default();
    for file in [&lib, &other] {
        ws.open(file.clone(), Document::open("def work():\n    pass", 1));
    }
    let source = "import one as m\nimport two\nuses: m\ndef f(m: address):\n    m.work()\n    two.work()\n    work()";
    ws.open(main.clone(), Document::open(source, 1));
    for usage in ["m.$work", "    $work"] {
        assert!(request(&mut ws, &main, at(source, usage), "definition").is_null());
    }
    assert_eq!(
        request(&mut ws, &main, at(source, "uses: $m"), "definition")["uri"],
        lib
    );
    assert_eq!(
        request(&mut ws, &main, at(source, "two.$work"), "definition")["uri"],
        other
    );
    assert_eq!(request(&mut ws, &lib, pos(0, 4), "references"), json!([]));
    let broken = "import one as m\nimport two as m\nexports: m.work";
    ws.open(main.clone(), Document::open(broken, 2));
    assert!(request(&mut ws, &main, at(broken, "m.$work"), "definition").is_null());
}

#[test]
fn workspace_search_and_open_buffer_precedence() {
    use std::fs;
    let root = std::env::temp_dir().join(format!(
        "snekplate #{} {}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("modules")).unwrap();
    let uri = |name: &str| {
        url::Url::from_file_path(root.join(name))
            .unwrap()
            .to_string()
    };
    let main = uri("src/main.vy");
    let lib = uri("modules/math.vy");
    let caller = uri("caller.vy");
    let file = root.join("modules/math.vy");
    fs::write(&file, "def add():\n    pass").unwrap();
    fs::write(root.join("modules/math.vyi"), "def add(): view").unwrap();
    fs::write(
        root.join("caller.vy"),
        "from modules import math\nexports: math.add",
    )
    .unwrap();
    let mut ws = workspace(&json!({"workspaceFolders":[{"uri":uri("")}]}));
    let source = "import modules.math as m\ndef f():\n    m.add()";
    let p = at(source, "m.$add");
    ws.open(main.clone(), Document::open(source, 1));
    let refs = request(&mut ws, &main, p, "references");
    assert_eq!(refs.as_array().unwrap().len(), 2);
    assert_eq!(refs[0]["uri"], caller);
    assert_eq!(refs[1]["uri"], lib);
    ws.open(lib.clone(), Document::open("\n\ndef add():\n    pass", 1));
    assert_eq!(
        request(&mut ws, &main, p, "definition")["range"]["start"],
        json!(pos(2, 4))
    );
    ws.buffer(&lib)
        .unwrap()
        .change(vec![change(pos(2, 4), pos(2, 7), "sub")], 2)
        .unwrap();
    assert!(request(&mut ws, &main, p, "definition").is_null());
    ws.close(&lib);
    assert_eq!(
        request(&mut ws, &main, p, "definition")["range"]["start"],
        json!(pos(0, 4))
    );
    fs::write(&file, "\ndef add():\n    pass").unwrap();
    assert_eq!(
        request(&mut ws, &main, p, "definition")["range"]["start"],
        json!(pos(1, 4))
    );
    fs::remove_file(file).unwrap();
    assert_eq!(
        request(&mut ws, &main, p, "definition")["uri"],
        uri("modules/math.vyi")
    );
    fs::remove_dir_all(root).unwrap();
    assert!(request(&mut ws, &main, p, "definition").is_null());
}

#[test]
fn module_interface_and_dependency_aliases() {
    let main = project_uri("main.vy");
    let lib = project_uri("lib.vy");
    let mut ws = Workspace::default();
    ws.open(
        lib.clone(),
        Document::open("@external\ndef ping():\n    pass", 1),
    );
    ws.open(
        project_uri("child.vy"),
        Document::open("import lib as dep\nuses: dep", 1),
    );
    let source = r#"import lib as api
import child
initializes: child[dep := api]
remote: api.__interface__
def run(addr: address):
    self.remote = api.__at__(addr)
    extcall self.remote.ping()
    extcall api.__at__(addr).ping()
"#;
    ws.open(main.clone(), Document::open(source, 1));
    for usage in ["child[$dep", ":= $api", "remote: api.$__interface__"] {
        let d = request(&mut ws, &main, at(source, usage), "definition");
        assert_eq!(d["uri"], lib, "{usage}");
    }
    for usage in ["remote.$ping", "(addr).$ping"] {
        let d = request(&mut ws, &main, at(source, usage), "definition");
        assert_eq!(d["uri"], lib, "{usage}");
        assert_eq!(d["range"]["start"], json!(pos(1, 4)));
    }
    let h = request(&mut ws, &main, at(source, ":= $api"), "hover");
    assert_eq!(h["contents"]["value"], "import lib as api");
}

#[test]
fn non_file_uris_keep_local_navigation_without_mapping_to_disk() {
    let mut ws = Workspace::default();
    let virtual_uri = project_uri("scratch.vy").replacen("file:", "untitled:", 1);
    let source = "import lib\nX: constant(uint256) = 1\ndef f():\n    lib.work(X)";
    ws.open(
        project_uri("lib.vy"),
        Document::open("def work():\n    pass", 1),
    );
    ws.open(virtual_uri.clone(), Document::open(source, 1));
    assert!(request(&mut ws, &virtual_uri, at(source, "lib.$work"), "definition").is_null());
    let d = request(&mut ws, &virtual_uri, at(source, "work($X"), "definition");
    assert_eq!(d["uri"], virtual_uri);
    assert_eq!(d["range"]["start"], json!(pos(1, 0)));
}

#[test]
fn scoreboard_example_navigates_unopened_modules_and_interface() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/multi_file");
    let uri = |file: &str| {
        url::Url::from_file_path(root.join(file))
            .unwrap()
            .to_string()
    };
    let mut ws = workspace(&json!({"rootUri":uri("")}));
    let main = uri("scoreboard.vy");
    let ledger = uri("lib/ledger.vy");
    let source = include_str!("../examples/multi_file/scoreboard.vy");
    ws.open(main.clone(), Document::open(source, 1));

    for (usage, target, declaration) in [
        ("bank.$credit", "lib/ledger.vy", "def $credit"),
        ("bonus.$claim", "lib/bonus.vy", "def $claim"),
        ("other.$score", "interfaces/IScoreboard.vyi", "def $score"),
    ] {
        let d = request(&mut ws, &main, at(source, usage), "definition");
        let text = std::fs::read_to_string(root.join(target)).unwrap();
        assert_eq!(d["uri"], uri(target));
        assert_eq!(d["range"]["start"], json!(at(&text, declaration)));
    }

    let text = include_str!("../examples/multi_file/lib/ledger.vy");
    ws.open(ledger.clone(), Document::open(text, 1));
    let refs = request(&mut ws, &ledger, at(text, "$points: HashMap"), "references");
    let files: Vec<_> = refs
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(
        files,
        [
            uri("lib/bonus.vy"),
            ledger.clone(),
            main.clone(),
            main.clone()
        ]
    );
    let p = at(text, "$points: HashMap");
    let result = rename(&mut ws, &ledger, p, "scores").unwrap();
    let changed = result["changes"].as_object().unwrap();
    assert_eq!(changed.len(), 3);
    assert_eq!(edits(&result, &ledger, "scores")[0], p);
    assert_eq!(edits(&result, &main, "scores").len(), 2);
}

// ---------------------------------------------------------------------------
// Rename
// ---------------------------------------------------------------------------

fn rename(ws: &mut Workspace, uri: &str, p: Position, name: &str) -> Result<Value, String> {
    query(
        ws,
        "textDocument/rename",
        &json!({"textDocument":{"uri":uri}, "position":p, "newName":name}),
        &MarkupKind::PlainText,
    )
    .map_err(|(_, message)| message)
}

/// The starts of the edits for `uri`, all of which must insert `name`.
fn edits(result: &Value, uri: &str, name: &str) -> Vec<Position> {
    result["changes"][uri]
        .as_array()
        .unwrap_or_else(|| panic!("no edits for {uri} in {result}"))
        .iter()
        .map(|edit| {
            assert_eq!(edit["newText"], name);
            serde_json::from_value(edit["range"]["start"].clone()).unwrap()
        })
        .collect()
}

#[test]
fn rename_a_local_stays_in_its_function() {
    let uri = project_uri("locals.vy");
    let source = "def f(amount: uint256) -> uint256:\n    total: uint256 = amount\n    return total + amount\ndef g():\n    total: uint256 = 0\n    other: uint256 = total";
    let mut ws = Workspace::default();
    ws.open(uri.clone(), Document::open(source, 1));
    let p = at(source, "return $total");
    let prepared = request(&mut ws, &uri, p, "prepareRename");
    assert_eq!(prepared["placeholder"], "total");
    assert_eq!(prepared["range"]["start"], json!(p));
    let result = rename(&mut ws, &uri, p, "sum").unwrap();
    assert_eq!(
        edits(&result, &uri, "sum"),
        [at(source, "$total: uint256 = amount"), p]
    );
    let result = rename(&mut ws, &uri, at(source, "f($amount"), "value").unwrap();
    assert_eq!(edits(&result, &uri, "value").len(), 3);
    // `other` lives in g. A name used only in another function does not conflict.
    assert!(rename(&mut ws, &uri, p, "other").is_ok());
    assert_eq!(
        rename(&mut ws, &uri, p, "amount").unwrap_err(),
        "`amount` is already used in this scope"
    );
}

#[test]
fn rename_follows_members_and_modules_across_files() {
    let main = project_uri("rename/main.vy");
    let lib = project_uri("rename/ledger.vy");
    let module = "struct Entry:\n    amount: uint256\n    owner: address\nLIMIT: constant(uint256) = 10\n@external\ndef credit(e: Entry) -> uint256:\n    return e.amount + LIMIT";
    let contract = "import ledger as bank\nexports: bank.credit\ndef run():\n    x: bank.Entry = bank.Entry(amount=bank.LIMIT, owner=self)\n    y: uint256 = x.amount";
    let mut ws = Workspace::default();
    ws.open(lib.clone(), Document::open(module, 1));
    ws.open(main.clone(), Document::open(contract, 1));

    let result = rename(&mut ws, &main, at(contract, "bank.$credit"), "deposit").unwrap();
    assert_eq!(edits(&result, &lib, "deposit"), [at(module, "def $credit")]);
    assert_eq!(
        edits(&result, &main, "deposit"),
        [at(contract, "bank.$credit")]
    );

    let result = rename(&mut ws, &lib, at(module, "$amount: uint256"), "value").unwrap();
    assert_eq!(
        edits(&result, &lib, "value"),
        [at(module, "$amount: uint256"), at(module, "e.$amount")]
    );
    assert_eq!(
        edits(&result, &main, "value"),
        [at(contract, "($amount="), at(contract, "x.$amount")]
    );
    // Members only compete with members of the same owner.
    assert!(rename(&mut ws, &lib, at(module, "$amount: uint256"), "LIMIT").is_ok());
    assert_eq!(
        rename(&mut ws, &lib, at(module, "$amount: uint256"), "owner").unwrap_err(),
        "`owner` is already used in this scope"
    );
    // A qualified use in another file cannot be captured by that file's names.
    assert!(rename(&mut ws, &lib, at(module, "$LIMIT:"), "run").is_ok());
    assert_eq!(
        rename(&mut ws, &main, at(contract, "bank.$LIMIT"), "Entry").unwrap_err(),
        "`Entry` is already used in this scope"
    );
}

#[test]
fn rename_allows_contextual_keywords_where_vyper_does() {
    let uri = project_uri("contextual.vy");
    let source = "ok: bool\ndef f(uses: bool):\n    self.ok = uses";
    let mut ws = Workspace::default();
    ws.open(uri.clone(), Document::open(source, 1));
    let p = at(source, "f($uses");
    assert_eq!(
        request(&mut ws, &uri, p, "prepareRename")["placeholder"],
        "uses"
    );
    let result = rename(&mut ws, &uri, p, "flag").unwrap();
    assert_eq!(edits(&result, &uri, "flag"), [p, at(source, "= $uses")]);
    // `flag: bool` would start a flag declaration.
    assert_eq!(
        rename(&mut ws, &uri, at(source, "self.$ok"), "flag").unwrap_err(),
        "`flag` is not a valid Vyper name"
    );
}

#[test]
fn rename_refuses_modules_builtins_and_invalid_names() {
    let main = project_uri("refuse/main.vy");
    let source = "import lib\nfee: uint256\n@deploy\ndef __init__():\n    self.fee = len(b\"\")\n    lib.work()";
    let mut ws = Workspace::default();
    ws.open(
        project_uri("refuse/lib.vy"),
        Document::open("def work():\n    pass", 1),
    );
    ws.open(main.clone(), Document::open(source, 1));
    for usage in ["import $lib", "$lib.work"] {
        let p = at(source, usage);
        assert_eq!(
            rename(&mut ws, &main, p, "other").unwrap_err(),
            "Renaming a module means renaming its file"
        );
    }
    for usage in ["$len(", "    $self", "$uint256"] {
        assert!(request(&mut ws, &main, at(source, usage), "prepareRename").is_null());
    }
    assert_eq!(
        rename(&mut ws, &main, at(source, "def $__init__"), "setup").unwrap_err(),
        "`__init__` is a reserved name"
    );
    let fee = at(source, "self.$fee");
    for (name, error) in [
        ("1fee", "`1fee` is not a valid Vyper name"),
        ("fee rate", "`fee rate` is not a valid Vyper name"),
        ("def", "`def` is not a valid Vyper name"),
        ("uint8", "`uint8` is not a valid Vyper name"),
        ("len", "`len` is a reserved name"),
        ("__default__", "`__default__` is a reserved name"),
        ("lib", "`lib` is already used in this scope"),
    ] {
        assert_eq!(rename(&mut ws, &main, fee, name).unwrap_err(), error);
    }
    let result = rename(&mut ws, &main, fee, "rate").unwrap();
    assert_eq!(
        edits(&result, &main, "rate"),
        [at(source, "$fee: uint256"), fee]
    );
}

// ---------------------------------------------------------------------------
// Completion
// ---------------------------------------------------------------------------

fn complete_in(ws: &mut Workspace, uri: &str, marked: &str) -> Vec<Value> {
    let (left, right) = marked.split_once('$').unwrap();
    let source = format!("{left}{right}");
    ws.open(uri.into(), Document::open(&source, 1));
    let p = position(&source, left.len());
    let result = request(ws, uri, p, "completion");
    result.as_array().unwrap().clone()
}

fn labels(marked: &str) -> Vec<String> {
    complete_in(&mut Workspace::default(), "untitled:contract", marked)
        .into_iter()
        .map(|item| item["label"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn completion_respects_scopes_shadowing_and_initializer_order() {
    let src = r#"def previous():
    val_previous: uint256 = 1

def f(val_param: uint256):
    val_outer: uint256 = 2
    if True:
        val_inner: uint256 = 3
    for val_i: uint256 in range(10):
        val_now: uint256 = val$
    val_later: uint256 = 4"#;
    assert_eq!(labels(src), ["val_i", "val_outer", "val_param"]);
    assert_eq!(
        labels(&src.replace("        val_now:", "    val_now:")),
        ["val_outer", "val_param"]
    );
    let shadow = "def f(convert: uint256):\n    return conv$";
    let items = complete_in(&mut Workspace::default(), "untitled:contract", shadow);
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0]["kind"],
        json!(lsp_types::CompletionItemKind::VARIABLE)
    );
    assert_eq!(items[0]["detail"], "uint256");
}

#[test]
fn completion_treats_contextual_keywords_as_names() {
    let found = labels("def f(flagged: bool, uses: bool):\n    uses = fl$");
    assert!(found.contains(&"flagged".to_owned()), "{found:?}");
    let source = "def f(uses: bool):\n    x: bool = us$";
    let mut ws = Workspace::default();
    let items = complete_in(&mut ws, &project_uri("contextual.vy"), source);
    let item = items.iter().find(|item| item["label"] == "uses").unwrap();
    assert_eq!(item["detail"], "bool");
}

#[test]
fn completion_selects_members_from_the_bound_receiver() {
    let src = r#"total: uint256
LIMIT: constant(uint256) = 4
struct Pair:
    left: uint256
    right: address
pair: Pair
flag Mode:
    ON
    OFF
interface Coin:
    def supply() -> uint256: view
def work(p: Pair, msg: Pair):
    return "#;
    let members = |suffix: &str| labels(&format!("{src}{suffix}"));
    assert_eq!(members("self.t$"), ["total"]);
    assert!(members("self.L$").is_empty());
    assert_eq!(members("self.w$"), ["work"]);
    assert_eq!(members("p.$"), ["left", "right"]);
    assert_eq!(members("msg.$"), ["left", "right"]);
    assert_eq!(members("self.pair.r$"), ["right"]);
    assert_eq!(members("p.right.b$"), ["balance"]);
    assert_eq!(members("Mode.$"), ["OFF", "ON"]);
    assert_eq!(members("Coin(self).$"), ["supply"]);
    assert!(members("unknown.$").is_empty());
    assert!(members("unknown.msg.$").is_empty());
    assert_eq!(
        labels("def f(values: DynArray[uint256, 4]):\n    values.$"),
        ["append", "extend", "pop"]
    );
}

#[test]
fn completion_handles_decorators_types_keywords_and_builtins() {
    assert_eq!(labels("@ext$"), ["external"]);
    assert_eq!(labels("@abs$"), ["abstract"]);
    assert_eq!(labels("@over$"), ["override"]);
    assert_eq!(labels("from . im$"), ["import"]);
    assert_eq!(
        labels("event Paid:\n    value: uint256\ndef f():\n    log $"),
        ["Paid"]
    );
    assert_eq!(labels("initia$"), ["initializes"]);
    assert_eq!(labels("def f(x: uint25$"), ["uint256"]);
    assert_eq!(labels("def f() -> bytes32$"), ["bytes32"]);
    assert_eq!(
        labels("struct Info:\n    x: bool\ndef f() -> In$"),
        ["Info"]
    );
    assert_eq!(labels("def f():\n    return msg.s$"), ["sender"]);
    assert_eq!(labels("def f():\n    return block.time$"), ["timestamp"]);
    assert_eq!(labels("def f():\n    return kecc$"), ["keccak256"]);
    assert_eq!(labels("def f():\n    return MAX_U$"), ["MAX_UINT256"]);
    assert!(labels("def f():\n    # msg.$").is_empty());
    assert!(labels("def f():\n    x = \"msg.$\"").is_empty());
    assert!(labels("def f():\n    \"\"\"docs\n$\n    \"\"\"").is_empty());
}

/// The labels offered at `$`, and the first line after accepting the first one.
fn accept(uri: &str, marked: &str) -> (Vec<String>, String) {
    let items = complete_in(&mut Workspace::default(), uri, marked);
    let labels = items
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_owned())
        .collect();
    let mut lines = syntax::parse(&marked.replacen('$', "", 1));
    if let Some(item) = items.first() {
        let edit: lsp_types::TextEdit = serde_json::from_value(item["textEdit"].clone()).unwrap();
        syntax::edit(&mut lines, edit.range, &edit.new_text).unwrap();
    }
    (labels, lines[0].raw.clone())
}

#[test]
fn completion_offers_pragmas_and_keeps_the_comment_style() {
    let names = [
        "version",
        "optimize",
        "evm-version",
        "nonreentrancy",
        "enable-decimals",
        "experimental-codegen",
    ];
    let full = names.map(|name| format!("pragma {name}"));
    let uri = "untitled:contract";
    for marked in ["#$", "# $", "#prag$", "# pragma$", "    # pr$\nx: uint256"] {
        assert_eq!(accept(uri, marked).0, full, "{marked}");
    }
    assert_eq!(accept(uri, "#pragma $").0, names);
    for (marked, line) in [
        ("#$", "#pragma version "),
        ("# pr$", "# pragma version "),
        ("#pragma op$", "#pragma optimize "),
        ("#  pragma  evm-v$", "#  pragma  evm-version "),
        ("# pragma enable$", "# pragma enable-decimals"),
        // Replace the word under the cursor and keep the value after it.
        ("#pragma o$pt codesize", "#pragma optimize codesize"),
        ("#pragma optimize co$", "#pragma optimize codesize"),
        ("#pragma optimize g$as", "#pragma optimize gas"),
        ("#pragma nonreentrancy $", "#pragma nonreentrancy on"),
        ("# pragma evm-version pr$", "# pragma evm-version prague"),
    ] {
        assert_eq!(accept(uri, marked).1, line, "{marked}");
    }
}

#[test]
fn completion_skips_pragmas_the_compiler_would_reject() {
    let uri = "untitled:contract";
    let (names, _) = accept(
        uri,
        "#pragma $\n# @version 0.4.3\nx: uint256  # pragma venom-experimental\n\"\"\"\n#pragma optimize gas\n\"\"\"",
    );
    assert_eq!(
        names,
        [
            "optimize",
            "evm-version",
            "nonreentrancy",
            "enable-decimals"
        ]
    );
    // The pragma being edited is not a duplicate of itself.
    assert_eq!(accept(uri, "#pragma opt$ gas").0, ["optimize"]);
    let (names, _) = accept("untitled:interface.vyi", "#pragma no$");
    assert!(names.is_empty(), "{names:?}");
}

#[test]
fn completion_leaves_ordinary_comments_alone() {
    for marked in [
        "# $reset",
        "# reset $",
        "# the pragma $",
        "## $",
        "#pragmas $",
        "#pragma unknown $",
        "#pragma optimize gas $",
        "#pragma enable-decimals $",
        "x: uint256  # $",
        "$# pragma",
        "\"#pragma $\"",
    ] {
        let (names, _) = accept("untitled:contract", marked);
        assert!(names.is_empty(), "{marked}: {names:?}");
    }
}

#[test]
fn completion_offers_unused_event_fields_in_declaration_order() {
    let source = "event Transfer:\n    sender: indexed(address)\n    receiver: indexed(address)\n    value: uint256\ndef f(receiver: address):\n    log Transfer(";
    let args = |suffix: &str| labels(&format!("{source}{suffix}"));
    assert_eq!(args("$"), ["sender", "receiver", "value"]);
    assert_eq!(args("sender=msg.sender, $)"), ["receiver", "value"]);
    assert_eq!(args("sender=msg.sender, $, value=0)"), ["receiver"]);
    assert!(args("sender=msg.sender, receiver=receiver, value=1, $").is_empty());
    assert_eq!(args("sender=msg.s$)"), ["sender"]);
    assert_eq!(args("receiver=rece$)"), ["receiver"]);
    assert_eq!(
        args("\n        sender=empty(address),  # value=1\n        $\n    )"),
        ["receiver", "value"]
    );
    assert_eq!(args("sender=msg.sender,\n        re$"), ["receiver"]);
    assert!(args("sender=msg.sender, # $").is_empty());
    assert!(args("sender=\"$\")").is_empty());
}

#[test]
fn keyword_completion_edits_only_the_name_and_inserts_one_equals() {
    let src =
        "event E:\n    note: String[32]\n    amount: uint256\ndef f():\n    log E(note=\"🐍, )\", ";
    let col = src.lines().last().unwrap().encode_utf16().count() as u32;
    for (suffix, insert) in [("am$unt)", "amount="), ("am$unt = 5)", "amount")] {
        let items = complete_in(
            &mut Workspace::default(),
            "untitled:test",
            &format!("{src}{suffix}"),
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["label"], "amount");
        assert_eq!(items[0]["detail"], "uint256");
        assert_eq!(
            items[0]["textEdit"],
            json!({"range":Range::new(pos(4,col),pos(4,col+5)),"newText":insert})
        );
    }
}

#[test]
fn keyword_completion_distinguishes_nested_calls_and_containers() {
    let src = "struct Pair:\n    value: uint256\n    other: uint256\nevent E:\n    pair: Pair\n    value: uint256\ndef f():\n    log E(";
    let args = |suffix: &str| labels(&format!("{src}{suffix}"));
    assert_eq!(args("pair=Pair(value=max(1, 2), $), value=3)"), ["other"]);
    assert_eq!(args("pair=Pair(value=[1, 2][0], other=3), $)"), ["value"]);
    assert_eq!(args("pair=Pair(value=1, other=2), va$)"), ["value"]);
    assert_eq!(
        args("pair=Pair(value=max(1, msg.s$), other=0), value=1)"),
        ["sender"]
    );
    assert_eq!(args("pair=Pair(value=max(1, block.time$"), ["timestamp"]);
}

#[test]
fn event_keywords_follow_the_imported_declaration_and_unsaved_edits() {
    let mut ws = Workspace::default();
    let main = project_uri("kwargs/main.vy");
    let lib = project_uri("kwargs/IERC20.vyi");
    let source = "from . import IERC20 as token\nevent Transfer:\n    local: bool\ndef f():\n    log token.Transfer(sender=msg.sender, $";
    ws.open(
        lib.clone(),
        Document::open(
            "event Transfer:\n    sender: indexed(address)\n    value: uint256",
            1,
        ),
    );
    let items = complete_in(&mut ws, &main, source);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["textEdit"]["newText"], "value=");
    ws.buffer(&lib)
        .unwrap()
        .change(vec![change(pos(2, 4), pos(2, 9), "amount")], 2)
        .unwrap();
    let updated = request(&mut ws, &main, at(source, ", $"), "completion");
    assert_eq!(updated[0]["textEdit"]["newText"], "amount=");
}

#[test]
fn completion_offers_custom_errors_and_their_fields() {
    let mut ws = Workspace::default();
    let main = project_uri("errors/main.vy");
    ws.open(
        project_uri("errors/lib.vy"),
        Document::open("error Denied:\n    caller: address\n    code: uint256", 1),
    );
    let head = "import lib\nerror Zero:\n    a: uint256\n    b: uint256\nevent Sent: pass\n";
    let mut offered = |marked: &str| {
        let mut items = complete_in(&mut ws, &main, &format!("{head}{marked}"));
        items.sort_by_key(|item| item["sortText"].as_str().unwrap().to_owned());
        items
            .iter()
            .map(|item| item["label"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let raised = offered("def f():\n    raise $");
    assert_eq!(raised[0], "Zero");
    assert!(raised.contains(&"UNREACHABLE".to_owned()));
    assert_eq!(offered("def f():\n    raise lib.D$"), ["Denied"]);
    assert_eq!(offered("def f():\n    raise Zero($"), ["a", "b"]);
    assert_eq!(
        offered("def f():\n    raise lib.Denied(caller=self, $"),
        ["code"]
    );
    assert_eq!(offered("def f():\n    assert x, Ze$"), ["Zero"]);
    // An error is neither a type nor an event.
    assert!(offered("def f(x: Ze$").is_empty());
    assert!(offered("def f():\n    log Ze$").is_empty());
    assert_eq!(offered("err$"), ["error"]);
}

#[test]
fn keyword_completion_only_suggests_named_call_options() {
    assert_eq!(
        labels("def f(payload: uint256):\n    abi_encode(payl$)"),
        ["payload"]
    );
    assert_eq!(
        labels("def f(limit: uint256):\n    for i: uint256 in range(lim$"),
        ["limit"]
    );
    assert_eq!(
        labels("def f():\n    raw_call(msg.sender, b\"\", gas=0, is_$)"),
        ["is_delegate_call", "is_static_call"]
    );
    assert_eq!(
        labels("def f():\n    for i: uint256 in range(n, bo$"),
        ["bound"]
    );
    let src = "interface I:\n    def send(to: address) -> bool: payable\n    def read(): view\ndef f(t: I):\n    ";
    assert_eq!(
        labels(&format!("{src}extcall t.send(msg.sender, gas=5, $)")),
        ["value", "skip_contract_check", "default_return_value"]
    );
    assert_eq!(
        labels(&format!("{src}staticcall t.read($)")),
        ["gas", "skip_contract_check"]
    );
    assert_eq!(labels(&format!("{src}extcall t.send(msg.s$)")), ["sender"]);
}

#[test]
fn completion_replaces_only_the_identifier_in_utf16() {
    for marked in ["    f(\"🐍\", msg.se$nder)", "    f(\"🐍\", msg.$sender)"] {
        let items = complete_in(&mut Workspace::default(), "untitled:contract", marked);
        let sender = items.iter().find(|item| item["label"] == "sender").unwrap();
        let col = "    f(\"🐍\", msg.".encode_utf16().count() as u32;
        assert_eq!(
            sender["textEdit"],
            json!({"newText":"sender","range": Range::new(pos(0,col),pos(0,col+6))})
        );
    }
}

#[test]
fn completion_follows_imports_and_unsaved_module_edits() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/multi_file");
    let uri = |file: &str| {
        url::Url::from_file_path(root.join(file))
            .unwrap()
            .to_string()
    };
    let mut ws = workspace(&json!({"rootUri":uri("")}));
    let main = uri("scoreboard.vy");
    let ledger = uri("lib/ledger.vy");
    let names = |ws: &mut Workspace, marked: &str| {
        complete_in(ws, &main, marked)
            .into_iter()
            .map(|i| i["label"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&mut ws, "from .lib import le$"), ["ledger"]);
    assert_eq!(names(&mut ws, "import interfaces.I$"), ["IScoreboard"]);
    assert_eq!(
        names(
            &mut ws,
            "from .interfaces import IScoreboard\ndef f(other: IScoreboard):\n    return staticcall other.$"
        ),
        ["score"]
    );
    let export = "from .lib import ledger as bank\nexports: bank.c$";
    assert_eq!(names(&mut ws, export), ["credit"]);
    ws.open(ledger.clone(), Document::open("def charge():\n    pass", 1));
    assert_eq!(names(&mut ws, export), ["charge"]);
    ws.buffer(&ledger)
        .unwrap()
        .change(vec![change(pos(0, 4), pos(0, 10), "claim")], 2)
        .unwrap();
    assert_eq!(names(&mut ws, export), ["claim"]);
    ws.close(&ledger);
    assert_eq!(names(&mut ws, export), ["credit"]);
    ws.open(
        uri("lib/new_module.vy"),
        Document::open("struct Entry:\n    amount: uint256", 1),
    );
    assert_eq!(names(&mut ws, "from .lib import new$"), ["new_module"]);
    assert_eq!(
        names(
            &mut ws,
            "import lib.new_module as m\ndef f(e: m.Entry):\n    return e.$"
        ),
        ["amount"]
    );
}

#[test]
fn completion_offers_modules_to_override() {
    let mut ws = Workspace::default();
    for file in ["token.vy", "fees.vy", "IToken.vyi"] {
        ws.open(project_uri(file), Document::open("def hook(): ...", 1));
    }
    let main = project_uri("main.vy");
    let imports = "import token\nimport fees as f\nimport IToken\nimport missing\nfee: uint256\n";
    // Typing `(` or `,` triggers completion for arguments only.
    let mut offered = |marked: &str| {
        let results = ["", "("].map(|trigger| {
            let (left, right) = marked.split_once('$').unwrap();
            let source = format!("{imports}{left}{right}");
            ws.open(main.clone(), Document::open(&source, 1));
            let p = position(&source, imports.len() + left.len());
            let params = json!({"textDocument":{"uri":main}, "position":p, "context":{"triggerCharacter":trigger}});
            let items = query(&mut ws, "textDocument/completion", &params, &MarkupKind::PlainText);
            let items = items.unwrap();
            let labels = items.as_array().unwrap().iter();
            labels
                .map(|item| item["label"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        });
        assert_eq!(results[0], results[1], "{marked}");
        results[0].clone()
    };
    assert_eq!(offered("@override($"), ["f", "token"]);
    assert_eq!(offered("@override(to$k)\ndef hook(): ..."), ["token"]);
    // Each decorator of a method names another module.
    for marked in [
        "@override(token)\n@internal\n@override($)\ndef hook(): ...",
        "@override($)\n# both\n@override(token)\ndef hook(): ...",
        "@override(f)\ndef other(): ...\n@override(token)\n@override($",
    ] {
        assert_eq!(offered(marked), ["f"], "{marked}");
    }
    assert!(offered("@override(token$, ").contains(&"token".to_owned()));
    assert!(offered("@override(token, $").is_empty());
    assert!(offered("@override(token)$").is_empty());
}

// ---------------------------------------------------------------------------
// Interface usages
// ---------------------------------------------------------------------------

fn locations(results: Value) -> Vec<(String, Position)> {
    results
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["uri"].as_str().unwrap().into(),
                serde_json::from_value(r["range"]["start"].clone()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn scoreboard_implementation_is_found_from_an_unopened_contract() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/multi_file");
    let uri = |file: &str| {
        url::Url::from_file_path(root.join(file))
            .unwrap()
            .to_string()
    };
    let mut ws = workspace(&json!({"rootUri":uri("")}));
    let api = uri("interfaces/IScoreboard.vyi");
    let main = uri("scoreboard.vy");
    let interface = include_str!("../examples/multi_file/interfaces/IScoreboard.vyi");
    let contract = include_str!("../examples/multi_file/scoreboard.vy");
    let method = at(interface, "def $score");
    let body = at(contract, "def $score");
    let call = at(contract, "other.$score");
    ws.open(api.clone(), Document::open(interface, 1));
    assert_eq!(
        locations(request(&mut ws, &api, method, "implementation")),
        [(main.clone(), body)]
    );
    assert_eq!(
        locations(request(&mut ws, &api, method, "references")),
        [(main.clone(), body), (main.clone(), call)]
    );
    ws.open(main.clone(), Document::open(contract, 1));
    assert_eq!(
        locations(request(&mut ws, &main, body, "references")),
        [(api.clone(), method), (main.clone(), call)]
    );
    assert_eq!(
        locations(ws.references(&main, body, false)),
        [(main.clone(), call)]
    );
    assert_eq!(
        locations(request(&mut ws, &main, call, "implementation")),
        [(main.clone(), body)]
    );
    assert_eq!(request(&mut ws, &main, call, "definition")["uri"], api);
    let edits = rename(&mut ws, &main, body, "read_score").unwrap();
    assert_eq!(edits["changes"].as_object().unwrap().len(), 1);
    assert_eq!(edits["changes"][&main].as_array().unwrap().len(), 1);
}

#[test]
fn implemented_interfaces_follow_aliases_and_edits_without_matching_by_name_alone() {
    let mut ws = Workspace::default();
    let api = project_uri("views/Token.vyi");
    let caller = project_uri("views/Caller.vy");
    let a = project_uri("views/A.vy");
    let b = project_uri("views/B.vy");
    let signature = "def supply() -> uint256: view";
    let first = "import Token as T\nimplements: T\n@external\n@view\ndef supply() -> uint256:\n    return 1";
    let second = "from . import Token\nimplements: Token\nsupply: public(uint256)";
    let call =
        "import Token as Asset\ndef f(addr: address):\n    return staticcall Asset(addr).supply()";
    for (file, text) in [
        ("Token.vyi", signature),
        ("Other.vyi", signature),
        ("A.vy", first),
        ("B.vy", second),
        ("Caller.vy", call),
        (
            "OtherImpl.vy",
            "import Other\nimplements: Other\nsupply: public(uint256)",
        ),
        (
            "Private.vy",
            "import Token\nimplements: Token\n@internal\ndef supply():\n    pass",
        ),
        (
            "Missing.vy",
            "import MissingAPI\nimplements: MissingAPI\nsupply: public(uint256)",
        ),
        (
            "Unrelated.vy",
            "import Token\n# implements: Token\nsupply: public(uint256)",
        ),
    ] {
        ws.open(
            project_uri(&format!("views/{file}")),
            Document::open(text, 1),
        );
    }
    let method = at(signature, "def $supply");
    let getter = at(second, "$supply:");
    let body = at(first, "def $supply");
    assert_eq!(
        locations(request(&mut ws, &api, method, "implementation")),
        [(a.clone(), body), (b.clone(), getter)]
    );
    assert_eq!(
        locations(request(
            &mut ws,
            &caller,
            at(call, "import $Token"),
            "implementation"
        )),
        [
            (a.clone(), at(first, "implements: $T")),
            (b.clone(), at(second, "implements: $Token")),
            // The clause is present even though the method is still private.
            (project_uri("views/Private.vy"), pos(1, 12))
        ]
    );
    assert_eq!(
        locations(request(&mut ws, &b, getter, "references")),
        [
            (caller.clone(), at(call, ").$supply")),
            (api.clone(), method)
        ]
    );
    ws.buffer(&a)
        .unwrap()
        .change(vec![change(pos(1, 0), pos(2, 0), "")], 2)
        .unwrap();
    assert_eq!(
        locations(request(&mut ws, &api, method, "implementation")),
        [(b.clone(), getter)]
    );
    ws.buffer(&api)
        .unwrap()
        .change(vec![change(pos(0, 4), pos(0, 10), "amount")], 2)
        .unwrap();
    assert_eq!(request(&mut ws, &b, getter, "references"), json!([]));
}

#[test]
fn inline_and_qualified_interfaces_link_explicit_exports() {
    let mut ws = Workspace::default();
    let local = project_uri("inline.vy");
    let text = "interface Reader:\n    def read() -> uint256: view\nimplements: Reader\n@external\n@view\ndef read() -> uint256:\n    return 0\ndef check(r: Reader):\n    return staticcall r.read()";
    ws.open(local.clone(), Document::open(text, 1));
    let p = at(text, "    def $read");
    let body = at(text, "@view\ndef $read");
    assert_eq!(
        locations(request(&mut ws, &local, p, "references")),
        [(local.clone(), body), (local.clone(), at(text, "r.$read"))]
    );
    let lib = project_uri("reader.vy");
    ws.open(
        lib.clone(),
        Document::open("@external\n@view\ndef read() -> uint256:\n    return 2", 1),
    );
    let wrapper =
        "import inline as api\nimport reader\nimplements: api.Reader\nexports: reader.read";
    ws.open(project_uri("wrapper.vy"), Document::open(wrapper, 1));
    assert_eq!(
        locations(request(&mut ws, &local, p, "implementation")),
        [(local.clone(), body), (lib.clone(), pos(2, 4))]
    );
    assert_eq!(
        locations(request(&mut ws, &local, body, "implementation")),
        []
    );
}

#[test]
fn module_interface_usages_are_deduplicated_and_skip_private_members() {
    let mut ws = Workspace::default();
    let api = project_uri("original.vy");
    let other = project_uri("replacement.vy");
    let source = "@external\ndef ping():\n    pass\n@internal\ndef helper():\n    pass";
    let implementation = "import original as base\nimplements: base.__interface__\n@external\ndef ping():\n    pass\n@external\ndef helper():\n    pass";
    ws.open(api.clone(), Document::open(source, 1));
    ws.open(other.clone(), Document::open(implementation, 1));
    let method = at(source, "def $ping");
    assert_eq!(
        locations(request(&mut ws, &api, method, "implementation")),
        [(other.clone(), at(implementation, "def $ping"))]
    );
    assert_eq!(
        request(&mut ws, &api, at(source, "def $helper"), "implementation"),
        json!([])
    );
    ws.open(project_uri("wrapper_a.vy"), Document::open("import original\nimport replacement\nimplements: original.__interface__\nexports: replacement.__interface__", 1));
    assert_eq!(
        locations(request(&mut ws, &api, method, "references")),
        [(other, at(implementation, "def $ping"))]
    );
}

// ---------------------------------------------------------------------------
// Abstract methods
// ---------------------------------------------------------------------------

#[test]
fn abstract_methods_link_to_their_overrides() {
    let mut ws = Workspace::default();
    let uri = |file: &str| project_uri(&format!("abstract/{file}.vy"));
    let base =
        "def move():\n    self.hook()\n@abstract\ndef hook(): ...\n@abstract\ndef other(): ...";
    // `mid` passes the method on, and `top` finally implements it.
    let mid = "import base as b\ninitializes: b\n@abstract\n@override(b)\ndef hook(): ...\ndef run():\n    b.hook()";
    let top = "import mid\ninitializes: mid\n# Both comments and other\n@override(\n    mid\n)\n# decorators can sit in between.\n@view\ndef hook():\n    pass\ndef go():\n    self.hook()";
    let side = "import base\ninitializes: base\n@override(base)\ndef hook():\n    pass\ndef go():\n    self.hook()";
    for (file, text) in [
        ("base", base),
        ("mid", mid),
        ("top", top),
        ("side", side),
        // None of these override the method.
        ("name", "import base\ndef hook():\n    pass"),
        ("bare", "import base\n@override\ndef hook():\n    pass"),
        (
            "none",
            "import missing\n@override(missing)\ndef hook():\n    pass",
        ),
        (
            "gap",
            "import base\n@override(base)\nx: uint256\ndef hook():\n    pass",
        ),
        (
            "loop",
            "import loop\n@override(loop)\ndef hook():\n    pass",
        ),
    ] {
        ws.open(uri(file), Document::open(text, 1));
    }
    let find = |ws: &mut Workspace, file: &str, p: Position, method: &str| {
        locations(request(ws, &uri(file), p, method))
    };
    let implementations = [
        (uri("mid"), at(mid, "def $hook")),
        (uri("side"), at(side, "def $hook")),
        (uri("top"), at(top, "def $hook")),
    ];
    for (file, p) in [
        ("base", at(base, "def $hook")),
        ("base", at(base, "self.$hook")),
        ("mid", at(mid, "b.$hook")),
    ] {
        assert_eq!(find(&mut ws, file, p, "implementation"), implementations);
    }
    assert_eq!(
        find(&mut ws, "mid", at(mid, "def $hook"), "implementation"),
        [(uri("top"), at(top, "def $hook"))]
    );
    assert_eq!(
        find(&mut ws, "top", at(top, "def $hook"), "implementation"),
        []
    );
    assert_eq!(
        find(&mut ws, "base", at(base, "def $other"), "implementation"),
        []
    );

    // Usages follow the chain both ways but not to the other override in `side`.
    assert_eq!(
        find(&mut ws, "top", at(top, "def $hook"), "references"),
        [
            (uri("base"), at(base, "self.$hook")),
            (uri("base"), at(base, "def $hook")),
            (uri("mid"), at(mid, "def $hook")),
            (uri("mid"), at(mid, "b.$hook")),
            (uri("top"), at(top, "self.$hook")),
        ]
    );
    let all = find(&mut ws, "base", at(base, "def $hook"), "references");
    assert_eq!(all.len(), 7, "{all:?}");

    // Rename keeps to the declaration and its direct references.
    let result = rename(&mut ws, &uri("top"), at(top, "def $hook"), "check").unwrap();
    assert_eq!(result["changes"].as_object().unwrap().len(), 1);

    ws.buffer(&uri("side"))
        .unwrap()
        .change(vec![change(pos(2, 0), pos(3, 0), "")], 2)
        .unwrap();
    let left = find(&mut ws, "base", at(base, "def $hook"), "implementation");
    assert_eq!(
        left,
        [implementations[0].clone(), implementations[2].clone()]
    );
}

#[test]
fn overrides_follow_abstract_modules_in_installed_packages() {
    let dir = Scratch::new("abstract");
    let base = "def move():\n    self.hook()\n@abstract\ndef hook(): ...";
    let lib = dir.write(&format!("{SITE}/pkg/base.vy"), base);
    let mid = dir.write(
        &format!("{SITE}/pkg/mid.vy"),
        "from . import base\n@abstract\n@override(base)\ndef hook(): ...",
    );
    let source = "from pkg import mid\nfrom pkg import base\n@override(mid)\ndef hook():\n    pass\ndef go():\n    base.hook()";
    let main = dir.write("main.vy", source);
    let mut ws = workspace(&json!({"rootUri":dir.uri("")}));
    ws.open(main.clone(), Document::open(source, 1));
    let hook = at(source, "def $hook");
    assert_eq!(
        locations(request(
            &mut ws,
            &main,
            at(source, "base.$hook"),
            "implementation"
        )),
        [(mid.clone(), pos(3, 4)), (main.clone(), hook)]
    );
    assert_eq!(
        locations(request(&mut ws, &main, hook, "references")),
        [
            (lib.clone(), at(base, "self.$hook")),
            (lib, at(base, "def $hook")),
            (mid, pos(3, 4)),
            (main, at(source, "base.$hook")),
        ]
    );
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

fn check_format(source: &str, expected: &str, options: Value) {
    check_format_style(source, expected, options, json!({}));
}

fn check_format_default(source: &str, expected: &str) {
    check_format(source, expected, json!({"tabSize":4, "insertSpaces":true}));
}

fn check_format_aligned(source: &str, expected: &str) {
    check_format_rules(source, expected, json!({"align_declarations":true}));
}

fn check_format_rules(source: &str, expected: &str, rules: Value) {
    check_format_style(
        source,
        expected,
        json!({"tabSize":4, "insertSpaces":true}),
        rules,
    );
}

fn check_format_style(source: &str, expected: &str, options: Value, rules: Value) {
    let rules = formatting::config::for_test(rules);
    let opts = serde_json::from_value(options).unwrap();
    let mut lines = syntax::parse(source);
    let edits = formatting::format(&lines, &opts, rules);
    for edit in edits.iter().rev() {
        syntax::edit(&mut lines, edit.range, &edit.new_text).unwrap();
    }
    let text = lines
        .iter()
        .map(|l| l.raw.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text, expected);
    assert!(
        formatting::format(&syntax::parse(&text), &opts, rules).is_empty(),
        "formatting twice should be a no-op"
    );
}

#[test]
fn formatting_follows_blocks_and_continuations() {
    check_format(
        r#"#pragma version ^0.4.1
from  ..lib  import   ledger as bank
from . import bonus
initializes:bonus[ledger:=bank]
points :public( HashMap [address,uint256] )
@ external
def f( x:uint256=1,y : uint256=2 )->uint256:
  if(x>0 and y!= 0):
     self . points [ msg.sender ]+=x
     log Credited( player =msg.sender,amount =x )
  else:
    # reset
    self.points[msg.sender]=0
  return max(
   x,y,
   )"#,
        r#"#pragma version ^0.4.1
from ..lib import ledger as bank
from . import bonus
initializes: bonus[ledger := bank]
points: public(HashMap[address, uint256])
@external
def f(x: uint256 = 1, y: uint256 = 2) -> uint256:
    if (x > 0 and y != 0):
        self.points[msg.sender] += x
        log Credited(player=msg.sender, amount=x)
    else:
        # reset
        self.points[msg.sender] = 0
    return max(
        x, y,
    )"#,
        json!({"tabSize":4, "insertSpaces":true}),
    );
}

#[test]
fn formatting_preserves_literals_operators_and_docstrings() {
    check_format(
        r##"def f():
    """  Keep   spaces
(
    )   #  literal
    """
    s:String [ 32 ]="🐍 a  # b + c"#hello
    b1:Bytes[2]=b"# "
    b2:Bytes[2]=x"0f01"
    n:decimal=-1.25e-8+2E+3
    d:decimal=-.5+1.e-5
    x:uint256=0xDE+1_000
    x=(x<<3)>>1
    x<<=y//2
    x**=2
    return -x*~y"##,
        r##"def f():
  """  Keep   spaces
(
    )   #  literal
    """
  s: String[32] = "🐍 a  # b + c"  #hello
  b1: Bytes[2] = b"# "
  b2: Bytes[2] = x"0f01"
  n: decimal = -1.25e-8 + 2E+3
  d: decimal = -.5 + 1.e-5
  x: uint256 = 0xDE + 1_000
  x = (x << 3) >> 1
  x <<= y // 2
  x **= 2
  return -x * ~y"##,
        json!({"tabSize":2,"insertSpaces":true}),
    );
}

#[test]
fn formatting_attaches_calls_and_indexes_to_contextual_keywords() {
    check_format_default(
        "def flag ( uses:bool[2] ) -> bool:\n    return self.flag (uses [0], - uses[1])",
        "def flag(uses: bool[2]) -> bool:\n    return self.flag(uses[0], -uses[1])",
    );
}

#[test]
fn formatting_obeys_newline_and_whitespace_preferences() {
    check_format(
        "def f( ):\r\n  pass   \r\n \r\n",
        "def f():\r\n\tpass\r\n",
        json!({"tabSize":4,"insertSpaces":false,"trimFinalNewlines":true}),
    );
    check_format(
        "def f( ):\r\n\tpass   ",
        "def f():\r\n  pass   \r\n",
        json!({"tabSize":2,"insertSpaces":true,"trimTrailingWhitespace":false,"insertFinalNewline":true}),
    );
}

#[test]
fn formatting_does_not_guess_at_incomplete_or_ambiguous_code() {
    for source in [
        "def f(\n",
        "x=(1]",
        "x=\"unfinished  ",
        "x=\"\"\"unfinished\n  \n",
        "def f():\n    a=1\n  b=2",
        "x=1 + \\",
    ] {
        check_format(
            source,
            source,
            json!({"tabSize":4,"insertSpaces":true,"insertFinalNewline":true,"trimFinalNewlines":true}),
        );
    }
}

#[test]
fn formatting_aligns_top_level_types_within_each_declaration_group() {
    check_format_aligned(
        r#"ACTION_DEPOSIT :constant(uint256)=0
ACTION_MINT:constant(uint256)=1
ACTION_WITHDRAW:  constant(uint256) = 2
ACTION_REDEEM:constant(uint256)=3
ACTION_RECORD:constant(uint256)=4# no reentry

x: public(uint256)
owner:immutable(address)
lock:transient(bool)
# balances
y:address
bytes:uint256
pair:(uint256,uint256)
ledger: HashMap[address,uint256]
implements: Token
a:Token
b:Token"#,
        r#"ACTION_DEPOSIT:  constant(uint256) = 0
ACTION_MINT:     constant(uint256) = 1
ACTION_WITHDRAW: constant(uint256) = 2
ACTION_REDEEM:   constant(uint256) = 3
ACTION_RECORD:   constant(uint256) = 4  # no reentry

x:     public(uint256)
owner: immutable(address)
lock:  transient(bool)
# balances
y:      address
bytes:  uint256
pair:   (uint256, uint256)
ledger: HashMap[address, uint256]
implements: Token
a: Token
b: Token"#,
    );
}

#[test]
fn formatting_alignment_excludes_continuations_literals_and_nested_bindings() {
    check_format_aligned(
        r#""""
a:   uint256
long_name: uint256
"""
x:uint256
long_mapping:HashMap[
address,uint256
]
event Payment:
    to:address
    amount:uint256
def pay(
to:address,
amount:uint256,
):
    a:uint256=0
    balance:uint256=1"#,
        r#""""
a:   uint256
long_name: uint256
"""
x: uint256
long_mapping: HashMap[
    address, uint256
]
event Payment:
    to: address
    amount: uint256
def pay(
    to: address,
    amount: uint256,
):
    a: uint256 = 0
    balance: uint256 = 1"#,
    );
}

#[test]
fn formatting_skip_targets_one_statement_and_keeps_block_indentation_consistent() {
    check_format_default(
        "def f( ):\r\n  # fmt: skip-next-line\r\n\r\n  # rationale\r\n  x  =1  \r\n  y= 2\r\n",
        "def f():\r\n    # fmt: skip-next-line\r\n\r\n    # rationale\r\n    x  =1  \r\n    y = 2\r\n",
    );
    check_format_default(
        "a=1# fmt: skip  \nb=2\n# fmt: skip\nc=  3\nd=4\n# fmt: skip-next-line",
        "a=1# fmt: skip  \nb = 2\n# fmt: skip\nc=  3\nd = 4\n# fmt: skip-next-line",
    );
}

#[test]
fn formatting_skip_protects_continuations_from_either_end() {
    check_format_default(
        r"def f():
  # fmt: skip-next-line
  x=  max(
a,   b
  )
  y= [
    a,b
  ] # fmt: skip
  # fmt: skip
  z= a + \
     b
  return x+y+z",
        r"def f():
    # fmt: skip-next-line
    x=  max(
a,   b
  )
    y= [
    a,b
  ] # fmt: skip
    # fmt: skip
    z= a + \
     b
    return x + y + z",
    );
}

#[test]
fn formatting_skip_requires_a_matching_comment_token() {
    check_format_default(
        r##""""
# fmt: skip
(
"""
s="# fmt: skip"
a=1 # fmt: skipper
# fmt: skip-next-line please
b=2 # fmt: skip-next-line
c=3"##,
        r##""""
# fmt: skip
(
"""
s = "# fmt: skip"
a = 1  # fmt: skipper
# fmt: skip-next-line please
b = 2  # fmt: skip-next-line
c = 3"##,
    );
}

#[test]
fn formatting_skip_breaks_alignment_groups_and_preserves_final_spacing() {
    check_format_style(
        "a:uint256\r\nmid:uint256\r\n# fmt: skip-next-line\r\nvery_long:   bool\r\nx:bool\r\nyy:bool\r\nend:bool # fmt: skip   \r\n\r\n",
        "a:   uint256\r\nmid: uint256\r\n# fmt: skip-next-line\r\nvery_long:   bool\r\nx:  bool\r\nyy: bool\r\nend:bool # fmt: skip   \r\n",
        json!({"tabSize":4, "insertSpaces": true, "trimFinalNewlines":true}),
        json!({"align_declarations":true}),
    );
    check_format_default("a=1\n# fmt: skip\nb=(2]", "a=1\n# fmt: skip\nb=(2]");
}

#[test]
fn formatting_aligns_assignment_columns_within_each_kind() {
    check_format_rules(
        r#"def record():
  v:IVault=self.vault
  self.pps=staticcall v.pricePerShare()
  self.assets=staticcall v.convertToAssets(1)
  a:bool=True
  debt:uint256=0
  b=1
  longer=2# fmt: skip
  c=3
  self.pay(user=a,amount=debt)
  self.pay(
   x=1,
   balance=2,
  )"#,
        r#"def record():
    v: IVault = self.vault
    self.pps    = staticcall v.pricePerShare()
    self.assets = staticcall v.convertToAssets(1)
    a: bool       = True
    debt: uint256 = 0
    b = 1
    longer=2# fmt: skip
    c = 3
    self.pay(user=a, amount=debt)
    self.pay(
        x=1,
        balance=2,
    )"#,
        json!({"align_assignments":true}),
    );
}

#[test]
fn formatting_aligns_inline_comments_in_calls_and_ignores_literal_markers() {
    check_format_rules(
        r##"def f():
  call(
    AMM_ID,# AMM
    CONTROLLER_ID,# controller
    # separator
    x,# first
    y,# second
  )
  self.m["=#"]=1# x # y
  self.balances[user]=2# z
  assert p==1# check"##,
        r##"def f():
    call(
        AMM_ID,         # AMM
        CONTROLLER_ID,  # controller
        # separator
        x,  # first
        y,  # second
    )
    self.m["=#"]        = 1  # x # y
    self.balances[user] = 2  # z
    assert p == 1            # check"##,
        json!({"align_assignments":true,"align_inline_comments":true}),
    );
}

#[test]
fn formatting_alignments_compose_in_source_order() {
    check_format_rules(
        "A:constant(bool)=True# flag  \nLONG:constant(uint256)=1# count",
        "A:    constant(bool)    = True  # flag\nLONG: constant(uint256) = 1     # count",
        json!({"align_declarations":true,"align_assignments":true,"align_inline_comments":true}),
    );
}

#[test]
fn formatting_spaces_top_level_definitions_and_keeps_attached_comments() {
    check_format_rules(
        r#"from api import Token
event Sent:
  to:address



struct Position:
  x:uint256
# Account balance
@ external
@view
def balance(
    owner: address
) -> uint256:
    ...
interface TokenInfo:
    def get() -> uint256: view
    def name() -> String[10]: view"#,
        r#"from api import Token


event Sent:
    to: address


struct Position:
    x: uint256


# Account balance
@external
@view
def balance(
    owner: address
) -> uint256:
    ...


interface TokenInfo:
    def get() -> uint256: view
    def name() -> String[10]: view"#,
        json!({"top_level_blank_lines": 2}),
    );
}

#[test]
fn formatting_spacing_respects_skips_literals_and_incomplete_headers() {
    let source = r#"# pragma version 0.4.3
@external
def f():
    """
def example():
    pass
    """
    pass
# fmt: skip-next-line
@external
def g():
    pass

# Section

struct Item:
    value: uint256
def partial(x: uint256)"#;
    check_format_rules(source, source, json!({"top_level_blank_lines": 2}));
}

#[test]
fn formatting_spacing_uses_crlf_and_can_remove_all_blank_lines() {
    check_format_rules(
        "x:uint256\r\n@ external\r\ndef ping( ): ...\r\n",
        "x: uint256\r\n\r\n\r\n@external\r\ndef ping(): ...\r\n",
        json!({"top_level_blank_lines": 2}),
    );
    check_format_rules(
        "x:uint256\r\n   \r\n\r\ndef ping( ): ...",
        "x: uint256\r\ndef ping(): ...",
        json!({"top_level_blank_lines": 0}),
    );
}

#[test]
fn formatting_compact_power_only_changes_exponentiation() {
    check_format_rules(
        "x = 10 ** 18 * p[0] ** (n - 1)\ny = -a ** -2\nz **= 2\ns = \"10 ** 18\"  # 10 ** 18\na ** 2  # fmt: skip",
        "x = 10**18 * p[0]**(n - 1)\ny = -a**-2\nz **= 2\ns = \"10 ** 18\"  # 10 ** 18\na ** 2  # fmt: skip",
        json!({"compact_power": true}),
    );
    check_format_default("v=10**18", "v = 10 ** 18");
}

#[test]
fn formatting_indents_multiline_signatures_separately_from_calls() {
    check_format_rules(
        "def f(\n x:uint256=1,\n y:uint256=2,\n):\n  self.g(\n x,y\n )",
        "def f(\n        x: uint256 = 1,\n        y: uint256 = 2,\n    ):\n    self.g(\n        x, y\n    )",
        json!({"indent_multiline_signatures":true}),
    );
}

#[test]
fn formatting_pragma_spacing_leaves_other_comments_and_strings_alone() {
    check_format_rules(
        "#pragma version 0.4.3\n#pragmaX\n# @version 0.3.10\nx = 1  #pragma version\n\"\"\"\n#pragma version 0.4.3\n\"\"\"",
        "# pragma version 0.4.3\n#pragmaX\n# @version 0.3.10\nx = 1  #pragma version\n\"\"\"\n#pragma version 0.4.3\n\"\"\"",
        json!({"space_after_pragma_hash":true}),
    );
    check_format_rules(
        "# pragma nonreentrancy on\n#  pragma optimize codesize",
        "#pragma nonreentrancy on\n#pragma optimize codesize",
        json!({"space_after_pragma_hash":false}),
    );
}

#[test]
fn formatting_reloads_the_nearest_config_within_the_workspace_folder() {
    let dir = Scratch::new("formatter config");
    let file = dir.uri("contracts/nested/Token.vy");
    let outer = json!({"uri":dir.uri("")});
    let inner = json!({"uri":dir.uri("contracts")});
    let mut ws = workspace(&json!({"workspaceFolders":[outer,inner]}));
    ws.open(file.clone(), Document::open("def f():\n    a=1", 1));
    let options = lsp_types::FormattingOptions {
        tab_size: 2,
        insert_spaces: true,
        ..Default::default()
    };
    let format = || {
        let edits = ws.format(&file, options.clone()).unwrap().unwrap();
        assert_eq!(edits.len(), 1);
        edits[0].new_text.clone()
    };
    dir.write("snekplate.toml", "[format]\nindent_width = 8");
    assert_eq!(format(), "  a = 1");
    dir.write("contracts/snekplate.toml", "[format]\nindent_width = 4");
    assert_eq!(format(), "    a = 1");
    let nearest = "contracts/nested/snekplate.toml";
    dir.write(nearest, "[format]\nuse_tabs = true");
    assert_eq!(format(), "\ta = 1");
    dir.write(nearest, "[format]\nindent_width = 3");
    assert_eq!(format(), "   a = 1");
}

#[test]
fn formatting_leaves_installed_files_untouched() {
    let dir = Scratch::new("formatting");
    dir.write("snekplate.toml", "invalid config");
    let source = "val:uint256=1";
    let lib = dir.write(&format!("{SITE}/lib.vy"), source);
    let mut ws = workspace(&json!({"rootUri":dir.uri("")}));
    ws.open(lib.clone(), Document::open(source, 1));
    let p = json!({"textDocument":{"uri":lib},"options":{"tabSize":4,"insertSpaces":true}});
    assert_eq!(
        query(
            &mut ws,
            "textDocument/formatting",
            &p,
            &MarkupKind::PlainText
        )
        .unwrap(),
        json!([])
    );
}

// ---------------------------------------------------------------------------
// Libraries
// ---------------------------------------------------------------------------

/// A fresh directory under the system temp dir, removed when dropped.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("snekplate {name} {} {nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, file: &str, text: &str) -> String {
        let path = self.0.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        self.uri(file)
    }

    fn uri(&self, file: &str) -> String {
        url::Url::from_file_path(self.0.join(file))
            .unwrap()
            .to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SITE: &str = ".venv/lib/python3.12/site-packages";
const IERC20: &str = "def transfer(receiver: address, amount: uint256) -> bool:\n    ...";

#[test]
fn imports_reach_installed_packages_and_the_standard_library() {
    let dir = Scratch::new("site-packages");
    let math = dir.write(
        &format!("{SITE}/snekmate/utils/math.vy"),
        "@internal\n@pure\ndef _mul_div(x: uint256, y: uint256) -> uint256:\n    return x * y",
    );
    let erc20 = dir.write(
        &format!("{SITE}/vyper/builtins/interfaces/IERC20.vyi"),
        IERC20,
    );
    // The project's own copy wins over an installed one with the same path.
    dir.write(
        &format!("{SITE}/project/constants.vy"),
        "WAD: constant(uint256) = 2",
    );
    let constants = dir.write("project/constants.vy", "WAD: constant(uint256) = 1");
    let source = "from snekmate.utils import math\nfrom ethereum.ercs import IERC20\nfrom project import constants as c\n@external\ndef f(t: IERC20) -> uint256:\n    extcall t.transfer(msg.sender, c.WAD)\n    return math._mul_div(1, c.WAD)";
    let main = dir.write("project/main.vy", source);
    let mut ws = workspace(&json!({"rootUri":dir.uri("")}));
    ws.open(main.clone(), Document::open(source, 1));
    for (usage, uri, start) in [
        ("import $math", &math, Position::default()),
        ("math.$_mul_div", &math, pos(2, 4)),
        ("import $IERC20", &erc20, Position::default()),
        ("t.$transfer", &erc20, pos(0, 4)),
        ("c.$WAD)\n", &constants, pos(0, 0)),
    ] {
        let d = request(&mut ws, &main, at(source, usage), "definition");
        assert_eq!(d["uri"], *uri, "{usage}");
        assert_eq!(d["range"]["start"], json!(start), "{usage}");
    }
    let hover = request(&mut ws, &main, at(source, "math.$_mul_div"), "hover");
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("def _mul_div(")
    );

    let names = |ws: &mut Workspace, marked: &str| {
        complete_in(ws, &main, marked)
            .into_iter()
            .map(|i| i["label"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&mut ws, "from snekmate.u$"), ["utils"]);
    assert_eq!(names(&mut ws, "from snekmate.utils import m$"), ["math"]);
    assert_eq!(names(&mut ws, "from ethe$"), ["ethereum"]);
    assert_eq!(names(&mut ws, "from ethereum.e$"), ["ercs"]);
    assert_eq!(names(&mut ws, "from ethereum.ercs import IE$"), ["IERC20"]);
}

#[test]
fn installed_packages_are_read_but_never_scanned_or_renamed() {
    let dir = Scratch::new("installed");
    let lib = dir.write(
        &format!("{SITE}/token_lib/base.vy"),
        "def mint():\n    pass",
    );
    // A non-dot virtualenv folder is still recognised by its pyvenv.cfg.
    dir.write("env/pyvenv.cfg", "home = /usr/bin");
    dir.write(
        "env/lib/python3.12/site-packages/copy/base.vy",
        "from token_lib import base\ndef f():\n    base.mint()",
    );
    let source = "from token_lib import base\ndef run():\n    base.mint()";
    let main = dir.write("main.vy", source);
    let other = dir.write(
        "other.vy",
        "import token_lib.base as b\ndef g():\n    b.mint()",
    );
    let mut ws = workspace(&json!({"rootUri":dir.uri("")}));
    ws.open(main.clone(), Document::open(source, 1));
    let p = at(source, "base.$mint");
    let refs = request(&mut ws, &main, p, "references");
    let files: Vec<_> = refs
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(files, [lib.as_str(), other.as_str()]);
    assert_eq!(
        rename(&mut ws, &main, p, "issue").unwrap_err(),
        "The declaration is in a library outside the project"
    );
}

#[test]
fn search_paths_editable_installs_and_the_vyper_on_path() {
    let dir = Scratch::new("search paths");
    // The project is one folder of the scratch dir, so siblings are outside it.
    let project = |file: &str| format!("project/{file}");
    dir.write(
        &project("vendor/oz/access.vy"),
        "OWNER: constant(address) = empty(address)",
    );
    dir.write("shared/libs/units.vy", "WEI: constant(uint256) = 1");
    dir.write("elsewhere/common/util.vy", "def help():\n    pass");
    dir.write(
        &project(&format!("{SITE}/_editable_common.pth")),
        "# editable\nimport _virtualenv\n../../../../../elsewhere\n",
    );
    // A pipx or `uv tool` install: the script's #! line names the environment's python.
    let tool = dir.0.join("tools/vyper");
    let erc20 = dir.write(
        "tools/vyper/lib/python3.13/site-packages/vyper/builtins/interfaces/IERC20.vyi",
        IERC20,
    );
    // The scratch path has spaces, so this is the shell trampoline pip and uv write then.
    let python = tool.join("bin/python");
    let trampoline = format!(
        "#!/bin/sh\n'''exec' \"{}\" \"$0\" \"$@\"\n' '''\nimport sys\n",
        python.display()
    );
    dir.write("bin/vyper", &trampoline);
    let source = "from oz import access\nfrom libs import units\nfrom common import util\nfrom ethereum.ercs import IERC20\nX: constant(address) = access.OWNER\nY: constant(uint256) = units.WEI\ndef f():\n    util.help()";
    let main = dir.write(&project("main.vy"), source);
    let shared = dir.0.join("shared").display().to_string();
    let init = json!({
        "rootUri": dir.uri("project"),
        "initializationOptions": {"searchPaths": ["vendor", shared]},
    });
    let env = libraries::Environment {
        virtual_env: None,
        path: Some(dir.0.join("bin").into_os_string()),
    };
    let mut ws = Workspace::configure(&init, env);
    ws.open(main.clone(), Document::open(source, 1));
    for (usage, uri) in [
        ("import $access", dir.uri(&project("vendor/oz/access.vy"))),
        ("access.$OWNER", dir.uri(&project("vendor/oz/access.vy"))),
        ("units.$WEI", dir.uri("shared/libs/units.vy")),
        ("util.$help", dir.uri("elsewhere/common/util.vy")),
        ("import $IERC20", erc20),
    ] {
        let d = request(&mut ws, &main, at(source, usage), "definition");
        assert_eq!(d["uri"], uri, "{usage}");
    }
    // A search path inside the project is part of it. Libraries outside it are not.
    assert!(rename(&mut ws, &main, at(source, "access.$OWNER"), "ADMIN").is_ok());
    for usage in ["units.$WEI", "util.$help"] {
        assert_eq!(
            rename(&mut ws, &main, at(source, usage), "other").unwrap_err(),
            "The declaration is in a library outside the project",
            "{usage}"
        );
    }
}

#[test]
fn version_pragmas_complete_with_the_installed_vyper() {
    let dir = Scratch::new("vyper version");
    let source = "#pragma version $";
    let main = dir.uri("main.vy");
    let mut ws = workspace(&json!({"rootUri":dir.uri("")}));
    assert!(complete_in(&mut ws, &main, source).is_empty());

    dir.write(
        &format!("{SITE}/vyper/builtins/interfaces/IERC20.vyi"),
        IERC20,
    );
    dir.write(&format!("{SITE}/vyper_extra-9.9.dist-info/METADATA"), "");
    dir.write(
        &format!("{SITE}/vyper-0.4.4+commit.d1c2354.dist-info/METADATA"),
        "",
    );
    let mut ws = workspace(&json!({"rootUri":dir.uri("")}));
    let mut offered = |marked: &str| {
        complete_in(&mut ws, &main, marked)
            .iter()
            .map(|item| item["label"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(offered(source), ["0.4.4", "^0.4.4", ">=0.4.4"]);
    assert_eq!(offered("# @version ^0$"), ["^0.4.4"]);
}

#[test]
fn a_virtualenv_created_after_startup_is_found() {
    let dir = Scratch::new("late venv");
    let source = "from snekmate.auth import ownable\nuses: ownable";
    let main = dir.write("main.vy", source);
    let mut ws = workspace(&json!({"rootUri":dir.uri("")}));
    ws.open(main.clone(), Document::open(source, 1));
    let p = at(source, "uses: $ownable");
    assert!(request(&mut ws, &main, p, "definition").is_null());
    let ownable = dir.write(
        &format!("{SITE}/snekmate/auth/ownable.vy"),
        "owner: public(address)",
    );
    // Failed imports retry discovery at most every few seconds.
    assert!(request(&mut ws, &main, p, "definition").is_null());
    ws.expire_libraries();
    assert_eq!(request(&mut ws, &main, p, "definition")["uri"], ownable);
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

fn issues(source: &str) -> Vec<(String, Position)> {
    Document::open(source, 1)
        .diagnostics()
        .into_iter()
        .map(|d| {
            let Some(lsp_types::NumberOrString::String(code)) = d.code else {
                panic!("missing diagnostic code")
            };
            (code, d.range.start)
        })
        .collect()
}

#[test]
fn syntax_diagnostics_recover_at_later_items_and_ignore_quoted_delimiters() {
    let source = r#"def broken(x: uint256)
    value: uint256 =
    return f("🐍", ]  # )
def next():
    return [1, 2
@external
def other():
    return self.missing
def empty():
    # still empty"#;
    assert_eq!(
        issues(source),
        [
            ("missing-colon".into(), at(source, "uint256$)")),
            ("missing-value".into(), at(source, "uint256 $=")),
            ("mismatched-close".into(), at(source, "$]")),
            ("unclosed-delimiter".into(), at(source, "$[1")),
            ("unknown-member".into(), at(source, "self.$missing")),
            ("missing-body".into(), at(source, "empty()$:")),
        ]
    );
    let quoted = r#"def valid():
    """
(
    # [ \" fake
    """
    s: String[32] = "escaped \" quote ]"
    return self.balance  # self.unknown
"#;
    assert_eq!(issues(quoted), []);
}

#[test]
fn contextual_keywords_still_need_a_name_at_the_top_level() {
    assert_eq!(
        issues("flag\ndef f():\n    flag: bool = True"),
        [("missing-name".into(), Position::new(0, 0))]
    );
}

#[test]
fn string_diagnostics_track_incremental_lexing_and_utf16() {
    let mut doc = Document::open("def f():\n    return \"🐍\" + 'abc", 1);
    let diagnostics = doc.diagnostics();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].range, Range::new(pos(1, 18), pos(1, 19)));
    doc.change(vec![change(pos(1, 22), pos(1, 22), "'")], 2)
        .unwrap();
    assert!(doc.diagnostics().is_empty());
    doc.change(
        vec![change(pos(1, 18), pos(1, 23), "\"\"\"open\nnext line")],
        3,
    )
    .unwrap();
    assert_eq!(
        doc.diagnostics()[0].range,
        Range::new(pos(1, 18), pos(1, 21))
    );
    doc.change(vec![change(pos(2, 9), pos(2, 9), "\"\"\"")], 4)
        .unwrap();
    assert!(doc.diagnostics().is_empty());
}

#[test]
fn diagnostics_check_custom_errors() {
    let source = "error Denied:\n    a: uint256\n    a: bool\nerror Denied: pass\nerror Empty:\nerror\nerror NoColon\nerror: uint256\ndef f():\n    raise Denied(a=1)";
    assert_eq!(
        issues(source),
        [
            ("duplicate-declaration".into(), pos(2, 4)),
            ("duplicate-declaration".into(), pos(3, 6)),
            ("missing-body".into(), pos(4, 11)),
            ("missing-name".into(), pos(5, 0)),
            ("missing-colon".into(), pos(6, 6)),
        ]
    );
}

#[test]
fn diagnostics_distinguish_owners_and_parameter_scopes() {
    let locals = "def f():\n    if True:\n        a: bool = True\n    else:\n        a: bool = False\n        a: uint256 = 1\ndef g():\n    a: uint256 = 2";
    assert_eq!(
        issues(locals),
        [("duplicate-declaration".into(), pos(5, 8))]
    );
    let source = "struct A:\n    x: uint256\n    x: bool\nstruct B:\n    x: bool\ndef f(a: uint256, a: uint256):\n    pass\ndef g(a: uint7):\n    pass\ndef f():\n    pass";
    assert_eq!(
        issues(source),
        [
            ("duplicate-declaration".into(), pos(2, 4)),
            ("duplicate-parameter".into(), pos(5, 18)),
            ("invalid-type".into(), pos(7, 9)),
            ("duplicate-declaration".into(), pos(9, 4)),
        ]
    );
}

#[test]
fn diagnostics_recheck_unresolved_and_edited_imports() {
    let mut ws = Workspace::default();
    let main = project_uri("diagnostics/main.vy");
    let lib = project_uri("diagnostics/data.vy");
    ws.open(
        main.clone(),
        Document::open("from . import data as db\ndef f():\n    return db.value", 1),
    );
    let diagnostics = ws.prepare(&main).unwrap().diagnostics();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].range, Range::new(pos(0, 14), pos(0, 18)));
    assert_eq!(
        diagnostics[0].severity,
        Some(lsp_types::DiagnosticSeverity::WARNING)
    );
    ws.open(lib.clone(), Document::open("value: uint256", 1));
    assert_eq!(ws.importers(&lib), std::slice::from_ref(&main));
    assert!(ws.prepare(&main).unwrap().diagnostics().is_empty());
    ws.buffer(&lib)
        .unwrap()
        .change(vec![change(pos(0, 0), pos(0, 5), "other")], 2)
        .unwrap();
    assert_eq!(
        ws.prepare(&main).unwrap().diagnostics()[0].range,
        Range::new(pos(2, 14), pos(2, 19))
    );
    ws.close(&lib);
    assert_eq!(ws.prepare(&main).unwrap().diagnostics(), diagnostics);
}

#[test]
fn valid_examples_have_no_diagnostics() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut ws = Workspace::default();
    for file in [
        "counter.vy",
        "natspec.vy",
        "multi_file/scoreboard.vy",
        "multi_file/lib/bonus.vy",
        "multi_file/lib/ledger.vy",
        "multi_file/interfaces/IScoreboard.vyi",
    ] {
        let path = root.join(file);
        let uri = url::Url::from_file_path(&path).unwrap().to_string();
        ws.open(
            uri.clone(),
            Document::open(&std::fs::read_to_string(path).unwrap(), 1),
        );
        assert_eq!(ws.prepare(&uri).unwrap().diagnostics(), [], "{file}");
    }
}

// ---------------------------------------------------------------------------
// Compiler diagnostics
// ---------------------------------------------------------------------------

#[test]
fn vyper_locations_use_utf16_and_respect_the_saved_file() {
    let source = "# 🐍\r\n    log IERC20.Transfer(sender=address(_vault), receiver=0)";
    let lines = syntax::parse(source);
    let path = std::path::Path::new("example.vy");
    let offset = source.find("address").unwrap();
    let issue = json!({
        "type":"StructureException","message":"Value is not callable","severity":"error",
        "sourceLocation":{"file":"example.vy"},
        "formattedMessage":"Value is not callable\n\n  contract \"example.vy:2\", function \"__init__\", line 2:31 \n"
    });
    let items = compiler::diagnostics(
        &json!({"errors":[issue, issue, {
            "severity":"warning","message":"warning","sourceLocation":{"start":offset,"end":offset+7}
        },{
            "message":"invalid","sourceLocation":{"lineno":1, "col_offset":6}
        },{
            "message":"bad import","sourceLocation":{"file":"example.vy"},
            "formattedMessage":"contract \"lib.vy:2\", line 2:31"
        }]}),
        path,
        &lines,
    );
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].range, Range::new(pos(1, 31), pos(1, 38)));
    assert_eq!(items[0].source.as_deref(), Some("vyper"));
    assert_eq!(items[1].range, items[0].range);
    assert_eq!(
        items[1].severity,
        Some(lsp_types::DiagnosticSeverity::WARNING)
    );
    assert_eq!(items[2].range.start, pos(0, 4));
    assert_eq!(items[3].range, Range::default());
    assert!(items[3].message.contains("lib.vy"));
}

#[test]
fn save_uses_transitive_buffers_and_discards_superseded_results() {
    let dir = Scratch::new("check");
    let uri = dir.uri("main.vy");
    let api = dir.write("lib/api.vyi", "import main\ndef old(): view");
    dir.write("lib/data.vy", "from . import api");
    dir.write("unused.vy", "x: uint256");
    dir.write("tools/vyper", "");
    let mut ws = workspace(
        &json!({"rootUri":dir.uri(""),"initializationOptions":{"compilerPath":"tools/vyper"}}),
    );
    let source = "from lib import data\ndef broken():\n    return self.unknown";
    ws.open(uri.clone(), Document::open(source, 1));
    let new = "import main\ndef updated(): view";
    ws.open(api.clone(), Document::open(new, 2));
    assert_eq!(ws.progress(), None);
    let first = ws.save(&uri).job().unwrap();
    assert_eq!(ws.progress().as_deref(), Some("Checking main.vy"));
    let input = first.input();
    let sources = input["sources"].as_object().unwrap();
    assert_eq!(sources.len(), 3);
    assert!(sources.values().any(|entry| entry["content"] == new));
    assert!(sources.values().any(|entry| entry["content"] == source));
    let selection = input["settings"]["outputSelection"].as_object().unwrap();
    assert_eq!(selection.len(), 1);
    assert_eq!(selection.values().next().unwrap(), &json!(["abi"]));
    let job = ws.save(&uri).job().unwrap();
    assert!(first.cancelled.load(std::sync::atomic::Ordering::Relaxed));
    let result = |job: compiler::Job| compiler::Report {
        uri: job.uri,
        cancelled: job.cancelled,
        error: None,
        diagnostics: vec![lsp_types::Diagnostic {
            range: Range::new(pos(1, 4), pos(1, 10)),
            message: "bad type".into(),
            source: Some("vyper".into()),
            ..Default::default()
        }],
    };
    assert!(ws.finish(result(first)).is_none());
    assert!(ws.checking(&uri));
    assert!(ws.finish(result(job)).is_some());
    assert_eq!(ws.progress(), None);
    assert_eq!(ws.diagnostics(&uri).unwrap().1.len(), 2);
    assert!(ws.invalidate(&api).contains(&uri));
    let native = ws.diagnostics(&uri).unwrap().1;
    assert_eq!(native.len(), 1);
    assert_eq!(native[0].source.as_deref(), Some("snekplate"));
    let stale = ws.save(&uri).job().unwrap();
    ws.close(&uri);
    ws.invalidate(&uri);
    ws.open(uri.clone(), Document::open(source, 1));
    let _next = ws.save(&uri).job().unwrap();
    assert!(ws.finish(result(stale)).is_none());
}

#[test]
fn compiler_is_optional_and_only_checks_open_project_contracts() {
    let dir = Scratch::new("optional-check");
    let main = dir.uri("main.vy");
    let interface = dir.uri("main.vyi");
    let library = dir.write(&format!("{SITE}/lib.vy"), "x: uint256");
    dir.write("compiler", "");
    for (options, missing) in [
        (
            json!({"compilerPath":"compiler", "checkOnSave":false}),
            None,
        ),
        (json!({}), Some("No Vyper compiler was found")),
        (
            json!({"compilerPath":"missing"}),
            Some("compiler at missing was not found"),
        ),
    ] {
        let mut ws = workspace(&json!({"rootUri":dir.uri(""),"initializationOptions":options}));
        ws.open(main.clone(), Document::open("x: uint7", 1));
        match (ws.save(&main), missing) {
            (Check::Skip, None) => {}
            (Check::Missing(message), Some(expected)) => {
                assert!(message.contains(expected), "{message}")
            }
            _ => panic!("unexpected outcome for {missing:?}"),
        }
        assert_eq!(ws.progress(), None);
        assert_eq!(ws.diagnostics(&main).unwrap().1.len(), 1);
    }
    let mut ws = workspace(
        &json!({"rootUri":dir.uri(""),"initializationOptions":{"compilerPath":"compiler"}}),
    );
    assert!(ws.save(&main).job().is_none());
    for uri in [&interface, &library, "untitled:contract"] {
        ws.open(uri.to_owned(), Document::open("", 1));
        assert!(ws.save(uri).job().is_none());
    }
}

#[test]
fn vyper_exception_list_keeps_each_occurrence_and_its_own_location() {
    let source = "    tkn.max_approve()\n    tkn.max_approve()";
    let lines = syntax::parse(source);
    let path = std::path::Path::new("callback.vy");
    let report = r#"Compilation failed with the following errors:

UndeclaredDefinition: 'tkn' has not been declared.

  contract "callback.vy:2", function "callback_liquidate", line 2:4
       1     tkn.max_approve()
  ---> 2     tkn.max_approve()
  ----------^


UndeclaredDefinition: 'tkn' has not been declared.

  contract "callback.vy:1", function "callback_repay", line 1:4
  ---> 1     tkn.max_approve()
  ----------^
       2     tkn.max_approve()
"#;
    let flat = report.split_whitespace().collect::<Vec<_>>().join(" ");
    for text in [report, &flat] {
        let issue = json!({
            "type":"VyperException", "severity":"error", "message":text,
            "sourceLocation":{"file":"callback.vy","lineno":1,"col_offset":0}
        });
        let mut items = compiler::diagnostics(&json!({"errors":[issue,issue]}), path, &lines);
        items.sort_by_key(|d| d.range.start);
        assert_eq!(items.len(), 2);
        for (row, item) in items.iter().enumerate() {
            assert_eq!(
                item.range,
                Range::new(pos(row as u32, 4), pos(row as u32, 7))
            );
            assert_eq!(item.message, "'tkn' has not been declared.");
            assert_eq!(
                item.code,
                Some(lsp_types::NumberOrString::String(
                    "UndeclaredDefinition".into()
                ))
            );
        }
    }
}

#[test]
fn grouped_vyper_errors_do_not_confuse_context_lines_with_exceptions() {
    let formatted = r#"Compilation failed with the following errors:

TypeMismatch: Expected address

  contract "a.vy:1", line 1:0
  ---> 1   AnswerType: uint256 = 42

InvalidReference: Wrong declaration

  contract "lib.vy:2", line 2:0
"#;
    let output = json!({"errors":[{
        "type":"VyperException","message":"Compilation failed","formattedMessage":formatted,
        "sourceLocation":{"file":"a.vy"}
    }]});
    let items = compiler::diagnostics(
        &output,
        std::path::Path::new("a.vy"),
        &syntax::parse("AnswerType: uint256 = 42\nother"),
    );
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].range, Range::new(pos(0, 0), pos(0, 10)));
    assert_eq!(items[0].message, "Expected address");
    assert_eq!(items[1].message, "lib.vy: Wrong declaration");
    assert_eq!(items[1].range, Range::default());
}
