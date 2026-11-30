//! `to_adf.rs`: what it writes is what Jira takes, and what went to Jira and came back is what
//! was written, in TeamHub as in Jira.

use std::collections::BTreeSet;

use hub_mod_jira::adf::adf_to_markdown;
use hub_mod_jira::roundtrip::survives_markdown;
use hub_mod_jira::to_adf::markdown_to_adf as write;
use serde_json::{json, Value};

/// What is written here can be changed here again: every document of these tests is held to that.
fn markdown_to_adf(markdown: &str, mention: &dyn Fn(&str) -> Option<(String, String)>) -> Value {
    let document = write(markdown, mention);

    assert!(survives_markdown(&document), "{markdown:?} came back as {:?}", adf_to_markdown(&document));
    document
}

const ANNA: &str = "5b10ac8d82e05b22cc7d4ef5";
const JAN: &str = "5c7b3fa1c9a2d4e6f7a8b9c0";
const ONEIL: &str = "5d0f0e0e0e0e0e0e0e0e0e0e";
const OA: &str = "5e1a1a1a1a1a1a1a1a1a1a1a";

/// Who is meant by a `@handle`: four people, and nobody else.
fn who(handle: &str) -> Option<(String, String)> {
    match handle {
        "anna.nowak" => Some((ANNA.to_string(), "Anna Nowak".to_string())),
        "jan.kowalski" => Some((JAN.to_string(), "Jan Kowalski".to_string())),
        "anna.o'neil" => Some((ONEIL.to_string(), "Anna O'Neil".to_string())),
        "anna.o" => Some((OA.to_string(), "Anna O".to_string())),
        _ => None,
    }
}

// What Jira takes. Every document this writes is held against it.

/// A node of Jira's schema: what it may hold, at least how many of it, which attributes it takes
/// and which of them it needs, and which marks it takes.
struct Node {
    /// Empty where the node holds nothing.
    children: &'static [&'static str],
    least: usize,
    attrs: &'static [&'static str],
    needs: &'static [&'static str],
    /// Empty where the node takes no mark.
    marks: &'static [&'static str],
}

const NOTHING: &[&str] = &[];

/// What holds text in a line: a paragraph, a heading or a task.
const INLINE: &[&str] = &["date", "emoji", "hardBreak", "inlineCard", "inlineExtension", "mediaInline", "mention", "placeholder", "status", "text"];
/// What a cell of a table holds.
const CELL: &[&str] = &[
    "blockCard",
    "blockquote",
    "bulletList",
    "codeBlock",
    "decisionList",
    "embedCard",
    "extension",
    "heading",
    "mediaGroup",
    "mediaSingle",
    "nestedExpand",
    "orderedList",
    "panel",
    "paragraph",
    "rule",
    "taskList",
];
const CELL_ATTRS: &[&str] = &["background", "colspan", "colwidth", "localId", "rowspan", "valign"];

/// The marks text takes, and those text under code takes: code goes with none but a link.
const MARKS: &[&str] = &["link", "em", "strong", "strike", "subsup", "underline", "textColor", "annotation", "backgroundColor"];
const CODE_MARKS: &[&str] = &["code", "link", "annotation"];

const fn takes(
    children: &'static [&'static str],
    least: usize,
    attrs: &'static [&'static str],
    needs: &'static [&'static str],
    marks: &'static [&'static str],
) -> Node {
    Node { children, least, attrs, needs, marks }
}

/// The nodes of Jira's schema, as far as this writes them, in the order of the schema. Read off
/// the schema itself and not off what the converter writes: `@atlaskit/adf-schema` 57.7.63, the
/// `full.json` of it, where each node is `<name>_node` in `definitions`. Of a node these are its
/// `content` followed through `$ref` to the `type` of each node it may hold, its `minItems`, the
/// properties of `attrs` and its `required`, and the `marks` of the variants of the node. To read
/// what a node holds off a schema again:
///
///     jq -r '.definitions as $d
///       | def types: if type == "object" then
///           (if has("$ref") then .["$ref"] | ltrimstr("#/definitions/") | $d[.] | types
///            elif (.properties // {}) | has("type") then [.properties.type.enum[]]
///            else [(.allOf // [])[], (.anyOf // [])[], .items // empty] | types end)
///         elif type == "array" then [.[] | types] | flatten else [] end
///       | $d | to_entries[] | select(.key | test("_node$"))
///       | "\(.key) \(.value.properties.content // {} | types | unique | join(" "))"' full.json
///
/// Jira's editor holds two rules more, which the schema does not state: a task and a list of
/// tasks never have one id twice in a document, and a text never has one mark twice.
const NODES: &[(&str, Node)] = &[
    (
        "blockquote",
        takes(&["bulletList", "codeBlock", "extension", "mediaGroup", "mediaSingle", "orderedList", "paragraph"], 1, &["localId"], NOTHING, NOTHING),
    ),
    ("bulletList", takes(&["listItem"], 1, &["localId"], NOTHING, NOTHING)),
    ("codeBlock", takes(&["text"], 0, &["hideLineNumbers", "language", "localId", "uniqueId", "wrap"], NOTHING, NOTHING)),
    (
        "doc",
        takes(
            &[
                "blockCard",
                "blockquote",
                "bodiedExtension",
                "bodiedSyncBlock",
                "bulletList",
                "codeBlock",
                "decisionList",
                "embedCard",
                "expand",
                "extension",
                "heading",
                "layoutSection",
                "mediaGroup",
                "mediaSingle",
                "orderedList",
                "panel",
                "paragraph",
                "rule",
                "syncBlock",
                "table",
                "taskList",
            ],
            0,
            NOTHING,
            NOTHING,
            NOTHING,
        ),
    ),
    ("hardBreak", takes(NOTHING, 0, &["localId", "text"], NOTHING, NOTHING)),
    ("heading", takes(INLINE, 0, &["level", "localId"], &["level"], &["alignment", "indentation"])),
    (
        "listItem",
        takes(&["bulletList", "codeBlock", "extension", "mediaSingle", "orderedList", "paragraph", "taskList"], 1, &["localId"], NOTHING, NOTHING),
    ),
    ("mention", takes(NOTHING, 0, &["accessLevel", "id", "localId", "text", "userType"], &["id"], NOTHING)),
    ("orderedList", takes(&["listItem"], 1, &["localId", "order"], NOTHING, NOTHING)),
    (
        "panel",
        takes(
            &[
                "blockCard",
                "bulletList",
                "codeBlock",
                "decisionList",
                "extension",
                "heading",
                "mediaGroup",
                "mediaSingle",
                "orderedList",
                "paragraph",
                "rule",
                "taskList",
            ],
            1,
            &["localId", "panelColor", "panelIcon", "panelIconId", "panelIconText", "panelType"],
            &["panelType"],
            NOTHING,
        ),
    ),
    ("paragraph", takes(INLINE, 0, &["localId"], NOTHING, &["alignment", "fontSize", "indentation"])),
    ("rule", takes(NOTHING, 0, &["localId"], NOTHING, NOTHING)),
    ("table", takes(&["tableRow"], 1, &["displayMode", "isNumberColumnEnabled", "layout", "localId", "width"], NOTHING, &["fragment"])),
    ("tableCell", takes(CELL, 1, CELL_ATTRS, NOTHING, NOTHING)),
    ("tableHeader", takes(CELL, 1, CELL_ATTRS, NOTHING, NOTHING)),
    ("tableRow", takes(&["tableCell", "tableHeader"], 0, &["localId"], NOTHING, NOTHING)),
    ("taskItem", takes(INLINE, 0, &["localId", "state"], &["localId", "state"], NOTHING)),
    ("taskList", takes(&["blockTaskItem", "taskItem", "taskList"], 1, &["localId"], &["localId"], NOTHING)),
    ("text", takes(NOTHING, 0, NOTHING, NOTHING, MARKS)),
];

/// How `document` breaks the rules Jira refuses a document for; none where it breaks none.
fn wrong(document: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let mut ids = Vec::new();

    if document["version"] != json!(1) || document["type"] != "doc" || !document["content"].is_array() {
        problems.push("not a doc of version 1 holding an array of nodes".to_string());
    }

    walk(document, "", &mut problems, &mut ids);
    problems
}

/// Holds one node against the schema, then what is in it. A node the schema allows where it is
/// but this never writes, a media or an extension, is taken as it is.
fn walk(node: &Value, parent: &str, problems: &mut Vec<String>, ids: &mut Vec<String>) {
    let kind = node["type"].as_str().unwrap_or("");
    let say = |problems: &mut Vec<String>, problem: &str| problems.push(format!("{parent} > {kind}: {problem}"));
    let Some((_, schema)) = NODES.iter().find(|(name, _)| *name == kind) else {
        return;
    };

    // What it holds.
    if let Some(content) = node["content"].as_array() {
        if schema.children.is_empty() {
            say(problems, "holds content");
        }

        if content.len() < schema.least {
            say(problems, "holds nothing");
        }

        content.iter().for_each(|child| {
            let held = child["type"].as_str().unwrap_or("");

            if !schema.children.contains(&held) {
                say(problems, &format!("holds {held}"));
            }
        });
    } else if node.get("content").is_some() {
        say(problems, "holds what is not an array of nodes");
    } else if schema.least > 0 || kind == "tableRow" {
        // A row holds its cells, if only an empty array of them: the schema needs `content` there.
        say(problems, "holds nothing");
    }

    // Its attributes.
    match node.get("attrs").and_then(Value::as_object) {
        Some(attrs) => {
            if attrs.keys().any(|name| !schema.attrs.contains(&name.as_str())) {
                say(problems, "takes an attribute Jira does not know");
            }

            schema.needs.iter().filter(|name| !attrs.contains_key(**name)).for_each(|name| say(problems, &format!("without {name}")));
        }
        None if !schema.needs.is_empty() => say(problems, "without attributes"),
        None => {}
    }

    // Its marks.
    if kind != "text" {
        match node["marks"].as_array() {
            Some(marks) if marks.iter().any(|mark| !schema.marks.contains(&mark["type"].as_str().unwrap_or(""))) => {
                say(problems, "takes a mark Jira does not give it")
            }
            Some(_) => {}
            None if node.get("marks").is_some() => say(problems, "takes what are not marks"),
            None => {}
        }
    }

    match kind {
        "text" => {
            let text = node["text"].as_str();

            if text.is_none_or(str::is_empty) {
                say(problems, "is empty or is not text");
            }

            if let Some(marks) = node["marks"].as_array() {
                let names: Vec<&str> = marks.iter().map(|mark| mark["type"].as_str().unwrap_or("")).collect();
                let taken = if names.contains(&"code") { CODE_MARKS } else { MARKS };

                names
                    .iter()
                    .filter(|name| !taken.contains(name))
                    .for_each(|name| say(problems, &format!("is under a mark that does not go with it: {name}")));

                if names.iter().any(|name| names.iter().filter(|other| *other == name).count() > 1) {
                    say(problems, "is under one mark twice");
                }

                if marks.iter().any(|mark| mark["type"] == "link" && !mark["attrs"]["href"].is_string()) {
                    say(problems, "is under a link without where it goes");
                }
            }

            if parent == "codeBlock" && node.get("marks").is_some_and(|marks| !marks.as_array().is_some_and(Vec::is_empty)) {
                say(problems, "is under a mark in a code block");
            }
        }
        "heading" => {
            if !matches!(node["attrs"]["level"].as_u64(), Some(1..=6)) {
                say(problems, "is of a level outside 1 to 6");
            }
        }
        "orderedList" => {
            if node["attrs"].get("order").is_some_and(|order| order.as_u64().is_none()) {
                say(problems, "starts with what is not a whole number from zero up");
            }
        }
        "panel" => {
            if !matches!(node["attrs"]["panelType"].as_str(), Some("info" | "note" | "tip" | "warning" | "error" | "success" | "custom")) {
                say(problems, "is of a kind Jira does not have");
            }
        }
        "mention" => {
            if node["attrs"].get("id").is_some_and(|id| !id.is_string()) {
                say(problems, "is of someone whose id is not text");
            }
        }
        "taskList" | "taskItem" => {
            let id = node["attrs"]["localId"].as_str().unwrap_or("");

            if ids.contains(&id.to_string()) {
                say(problems, "has a localId used twice");
            }

            ids.push(id.to_string());

            if kind == "taskItem" && !matches!(node["attrs"]["state"].as_str(), Some("TODO" | "DONE")) {
                say(problems, "is of a state Jira does not have");
            }
        }
        _ => {}
    }

    for child in node["content"].as_array().into_iter().flatten() {
        walk(child, kind, problems, ids);
    }
}

// Building what is expected, node by node.

fn text(value: &str) -> Value {
    json!({ "type": "text", "text": value })
}

/// A text node with marks, in the order they are written; `link:<where>` is a link.
fn text_with(value: &str, marks: &[&str]) -> Value {
    let marks: Vec<Value> = marks
        .iter()
        .map(|mark| match mark.split_once(':') {
            Some(("link", href)) => json!({ "type": "link", "attrs": { "href": href } }),
            _ => json!({ "type": mark }),
        })
        .collect();

    json!({ "type": "text", "text": value, "marks": marks })
}

fn linked(value: &str, href: &str) -> Value {
    json!({ "type": "text", "text": value, "marks": [{ "type": "link", "attrs": { "href": href } }] })
}

fn node(kind: &str, content: Vec<Value>) -> Value {
    json!({ "type": kind, "content": content })
}

fn doc(content: Vec<Value>) -> Value {
    json!({ "version": 1, "type": "doc", "content": content })
}

fn paragraph(content: Vec<Value>) -> Value {
    node("paragraph", content)
}

fn heading(level: u8, content: Vec<Value>) -> Value {
    json!({ "type": "heading", "attrs": { "level": level }, "content": content })
}

fn bullet(content: Vec<Value>) -> Value {
    node("bulletList", content)
}

fn ordered(first: u64, content: Vec<Value>) -> Value {
    json!({ "type": "orderedList", "attrs": { "order": first }, "content": content })
}

fn item(content: Vec<Value>) -> Value {
    node("listItem", content)
}

/// A task without its `localId`, which is where it is that makes it.
fn task(state: &str, content: Vec<Value>) -> Value {
    json!({ "type": "taskItem", "attrs": { "state": state }, "content": content })
}

fn tasks(content: Vec<Value>) -> Value {
    node("taskList", content)
}

fn quote(content: Vec<Value>) -> Value {
    node("blockquote", content)
}

fn panel(kind: &str, content: Vec<Value>) -> Value {
    json!({ "type": "panel", "attrs": { "panelType": kind }, "content": content })
}

fn code(language: Option<&str>, value: &str) -> Value {
    let mut code = node("codeBlock", vec![text(value)]);

    if let Some(language) = language {
        code["attrs"] = json!({ "language": language });
    }

    code
}

fn cell(kind: &str, content: Vec<Value>) -> Value {
    node(kind, content)
}

fn row(cells: Vec<Value>) -> Value {
    node("tableRow", cells)
}

fn table(rows: Vec<Value>) -> Value {
    node("table", rows)
}

fn mention(id: &str, name: &str) -> Value {
    json!({ "type": "mention", "attrs": { "id": id, "text": name } })
}

fn hard_break() -> Value {
    json!({ "type": "hardBreak" })
}

/// Text behind hard breaks.
fn breaks(parts: &[&str]) -> Vec<Value> {
    let mut content = Vec::new();

    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            content.push(hard_break());
        }

        content.push(text(part));
    }

    content
}

/// What `markdown` says in its one paragraph.
fn inline(markdown: &str) -> Vec<Value> {
    said(markdown, &who)
}

/// What `markdown` says in its one paragraph, where `mention` tells who a `@handle` is.
fn said(markdown: &str, mention: &dyn Fn(&str) -> Option<(String, String)>) -> Vec<Value> {
    let document = markdown_to_adf(markdown, mention);

    assert_eq!(document["content"].as_array().map(Vec::len), Some(1), "{markdown:?}");
    document["content"][0]["content"].as_array().cloned().unwrap_or_default()
}

fn count(node: &Value, kind: &str) -> usize {
    usize::from(node["type"] == kind) + node["content"].as_array().into_iter().flatten().map(|child| count(child, kind)).sum::<usize>()
}

/// The `localId`s of the tasks and task lists in `document`, in the order they come.
fn local_ids(node: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    find_ids(node, &mut ids);
    ids
}

fn find_ids(node: &Value, ids: &mut Vec<String>) {
    if matches!(node["type"].as_str(), Some("taskList" | "taskItem")) {
        ids.push(node["attrs"]["localId"].as_str().unwrap_or("").to_string());
    }

    for child in node["content"].as_array().into_iter().flatten() {
        find_ids(child, ids);
    }
}

/// `document` without the `localId`s: Jira makes them at random, this by where a task is.
fn without_ids(document: &Value) -> Value {
    let mut document = document.clone();
    drop_ids(&mut document);
    document
}

fn drop_ids(node: &mut Value) {
    if let Some(attrs) = node.get_mut("attrs").and_then(Value::as_object_mut) {
        attrs.remove("localId");

        if attrs.is_empty() {
            node.as_object_mut().map(|node| node.remove("attrs"));
        }
    }

    if let Some(content) = node.get_mut("content").and_then(Value::as_array_mut) {
        content.iter_mut().for_each(drop_ids);
    }
}

// What is written of each construct.

#[test]
fn empty_input_gives_an_empty_document() {
    for empty in ["", " ", "\n\n\n", "\t \n"] {
        assert_eq!(markdown_to_adf(empty, &who), json!({ "version": 1, "type": "doc", "content": [] }), "{empty:?}");
    }
}

#[test]
fn paragraphs_headings_and_rules() {
    assert_eq!(
        markdown_to_adf("# Tytuł\n\nZwykły akapit.\n\n###### Szósty\n\n####### Nie jest nagłówkiem\n\n---\n\nPo linii.\n", &who),
        doc(vec![
            heading(1, vec![text("Tytuł")]),
            paragraph(vec![text("Zwykły akapit.")]),
            heading(6, vec![text("Szósty")]),
            paragraph(vec![text("####### Nie jest nagłówkiem")]),
            json!({ "type": "rule" }),
            paragraph(vec![text("Po linii.")]),
        ])
    );
}

#[test]
fn marks() {
    let cases = [
        (
            "Zażółć **gęślą** jaźń: *kursywa*, ~~skreślenie~~, `kod _i_ *x*`.",
            vec![
                text("Zażółć "),
                text_with("gęślą", &["strong"]),
                text(" jaźń: "),
                text_with("kursywa", &["em"]),
                text(", "),
                text_with("skreślenie", &["strike"]),
                text(", "),
                text_with("kod _i_ *x*", &["code"]),
                text("."),
            ],
        ),
        // Code takes no mark but a link, and no mark is written twice.
        (
            "**`kod` w pogrubieniu** i ***`także`***",
            vec![text_with("kod", &["code"]), text(" "), text_with("w pogrubieniu", &["strong"]), text(" i "), text_with("także", &["code"])],
        ),
        (
            "***wszystko*** i **pół *druga***",
            vec![
                text_with("wszystko", &["strong", "em"]),
                text(" i "),
                text_with("pół", &["strong"]),
                text(" "),
                text_with("druga", &["strong", "em"]),
            ],
        ),
        // A mark does not reach over a space: it is written around what is not a space.
        (
            "**pogrubione** reszta i *kursywa* **razem**",
            vec![text_with("pogrubione", &["strong"]), text(" reszta i "), text_with("kursywa", &["em"]), text(" "), text_with("razem", &["strong"])],
        ),
        // An emphasis around spaces only is not one: it is written as it is.
        ("Puste ** ** i *  *", vec![text("Puste ** ** i *  *")]),
        ("_drugi_ i __init__", vec![text_with("drugi", &["em"]), text(" i "), text_with("init", &["strong"])]),
        ("snake_case i moj_plik.txt", vec![text("snake_case i moj_plik.txt")]),
    ];

    for (markdown, expected) in cases {
        assert_eq!(inline(markdown), expected, "{markdown:?}");
    }
}

#[test]
fn links() {
    let cases = [
        ("[Strona](https://example.com/a?b=1&c=2)", vec![linked("Strona", "https://example.com/a?b=1&c=2")]),
        // Autolinks, and an address of mail with the way to it.
        ("<https://example.com/x>", vec![linked("https://example.com/x", "https://example.com/x")]),
        ("<anna@example.com>", vec![linked("anna@example.com", "mailto:anna@example.com")]),
        // An address written bare is a link, without what belongs to the sentence.
        (
            "Zobacz https://example.com/path?q=1, potem.",
            vec![text("Zobacz "), linked("https://example.com/path?q=1", "https://example.com/path?q=1"), text(", potem.")],
        ),
        // A bracket that closes one in the address is part of it.
        (
            "https://example.com/(paren) i (https://example.com/in)",
            vec![
                linked("https://example.com/(paren)", "https://example.com/%28paren%29"),
                text(" i ("),
                linked("https://example.com/in", "https://example.com/in"),
                text(")"),
            ],
        ),
        // A link in which nothing is written says where it goes.
        ("[](https://example.com/empty)", vec![linked("https://example.com/empty", "https://example.com/empty")]),
        // Where no link may go, there is text.
        (
            "[x](javascript:alert(1)) [y](JaVaScRiPt:alert(1)) [z](data:text/html;base64,AAAA) [w](vbscript:x) [pusty](   )",
            vec![text("x y z w pusty")],
        ),
        ("[`kod`](https://example.com)", vec![text_with("kod", &["link:https://example.com", "code"])]),
        (
            "**https://example.com/bold** i `https://example.com/code`",
            vec![
                text_with("https://example.com/bold", &["link:https://example.com/bold", "strong"]),
                text(" i "),
                text_with("https://example.com/code", &["code"]),
            ],
        ),
        // What is not where the link goes is not kept: a title, the name of a reference.
        ("[spacja](<https://a.b/a b>)", vec![linked("spacja", "https://a.b/a%20b")]),
    ];

    for (markdown, expected) in cases {
        assert_eq!(inline(markdown), expected, "{markdown:?}");
    }

    assert_eq!(
        markdown_to_adf("- abc\n- https://a.b/x\n", &who),
        doc(vec![bullet(vec![item(vec![paragraph(vec![text("abc")])]), item(vec![paragraph(vec![linked("https://a.b/x", "https://a.b/x")])]),])])
    );

    assert_eq!(
        markdown_to_adf("[tekst](https://a.b \"Tytuł\")\n\n[odnośnik][1]\n\n[1]: https://c.d\n", &who),
        doc(vec![paragraph(vec![linked("tekst", "https://a.b")]), paragraph(vec![linked("odnośnik", "https://c.d")])])
    );
}

#[test]
fn images_are_links() {
    assert_eq!(inline("![Logo firmy](https://example.com/logo.png \"tytuł\")"), vec![linked("Logo firmy", "https://example.com/logo.png")]);
    // An image that says nothing says where it is.
    assert_eq!(
        inline("![  ](https://example.com/no-alt) i ![alt *wiele słów*](u)"),
        vec![linked("https://example.com/no-alt", "https://example.com/no-alt"), text(" i "), linked("alt wiele słów", "u")]
    );
    // Where its link may not go, there is what it says.
    assert_eq!(inline("![x](javascript:alert(1))"), vec![text("x")]);
    assert_eq!(markdown_to_adf("![](   )", &who), json!({ "version": 1, "type": "doc", "content": [] }));
    // An image that is a link in itself goes where that link goes.
    assert_eq!(inline("[![alt](img.png)](page)"), vec![linked("alt", "page")]);
    // A link in the text of an image says nothing there: where it goes is not written into the paragraph.
    assert_eq!(inline("![see [x](https://a.b)](img.png)"), vec![linked("see x", "img.png")]);
}

#[test]
fn lists() {
    let said = |value: &str| paragraph(vec![text(value)]);

    assert_eq!(
        markdown_to_adf("- jeden\n- dwa\n  - zagnieżdżony\n  - drugi\n- trzy\n", &who),
        doc(vec![bullet(vec![
            item(vec![said("jeden")]),
            item(vec![said("dwa"), bullet(vec![item(vec![said("zagnieżdżony")]), item(vec![said("drugi")])])]),
            item(vec![said("trzy")]),
        ])])
    );
    assert_eq!(
        markdown_to_adf("3. trzeci\n4. czwarty\n", &who),
        doc(vec![ordered(3, vec![item(vec![said("trzeci")]), item(vec![said("czwarty")])])])
    );

    // An item may open with a list, since Jira takes one first; one that says nothing at all
    // says a space, since an empty item would not be allowed.
    let blank = || paragraph(vec![text(" ")]);

    assert_eq!(markdown_to_adf("- - x\n", &who), doc(vec![bullet(vec![item(vec![bullet(vec![item(vec![said("x")])])])])]));
    assert_eq!(markdown_to_adf("-\n", &who), doc(vec![bullet(vec![item(vec![blank()])])]));
}

#[test]
fn what_a_list_item_cannot_hold_is_written_as_near_as_it_goes() {
    // A heading is a bold paragraph; a table and a rule are their text.
    assert_eq!(
        markdown_to_adf("- # Nagłówek w liście\n", &who),
        doc(vec![bullet(vec![item(vec![paragraph(vec![text_with("Nagłówek w liście", &["strong"])])])])])
    );
    assert_eq!(
        markdown_to_adf("- a\n\n  ---\n\n  | x | y |\n  | - | - |\n  | 1 | 2 |\n", &who),
        doc(vec![bullet(vec![item(vec![paragraph(vec![text("a")]), paragraph(vec![text("---")]), paragraph(breaks(&["x | y", "1 | 2"]))])])])
    );

    // A quote has no border in an item: what it holds is held there. Code may be in an item,
    // first of all too.
    assert_eq!(
        markdown_to_adf("- a\n\n  > cytat\n\n- ```\n  kod\n  ```\n", &who),
        doc(vec![bullet(vec![item(vec![paragraph(vec![text("a")]), paragraph(vec![text("cytat")])]), item(vec![code(None, "kod")]),])])
    );

    // What is in the quote is written as it would be in the item: a heading in bold, a task a task.
    assert_eq!(
        without_ids(&markdown_to_adf("- a\n\n  > # Nagłówek\n  >\n  > - [ ] zadanie\n", &who)),
        doc(vec![bullet(vec![item(vec![
            paragraph(vec![text("a")]),
            paragraph(vec![text_with("Nagłówek", &["strong"])]),
            tasks(vec![task("TODO", vec![text("zadanie")])]),
        ])])])
    );
}

#[test]
fn task_lists() {
    assert_eq!(
        without_ids(&markdown_to_adf("- [ ] do zrobienia\n- [x] zrobione\n- [ ]\n", &who)),
        doc(vec![tasks(vec![task("TODO", vec![text("do zrobienia")]), task("DONE", vec![text("zrobione")]), task("TODO", vec![text(" ")])])])
    );

    // Tasks and other items make different lists, so one list of both is cut where one gives
    // way to the other.
    assert_eq!(
        without_ids(&markdown_to_adf("- [ ] zadanie\n- zwykły\n- [x] drugie\n", &who)),
        doc(vec![
            tasks(vec![task("TODO", vec![text("zadanie")])]),
            bullet(vec![item(vec![paragraph(vec![text("zwykły")])])]),
            tasks(vec![task("DONE", vec![text("drugie")])])
        ])
    );

    // A task holds its text and lists of tasks: what else is in its item keeps its place, behind
    // the marker of the task.
    assert_eq!(
        without_ids(&markdown_to_adf("- [ ] zadanie\n  - podzadanie\n- [x] gotowe\n", &who)),
        doc(vec![
            bullet(vec![item(vec![paragraph(vec![text("[ ] zadanie")]), bullet(vec![item(vec![paragraph(vec![text("podzadanie")])])])])]),
            tasks(vec![task("DONE", vec![text("gotowe")])]),
        ])
    );
    assert_eq!(
        markdown_to_adf("- [ ] **zadanie**\n  - podzadanie\n", &who)["content"][0]["content"][0]["content"][0],
        paragraph(vec![text("[ ] "), text_with("zadanie", &["strong"])])
    );

    // The lists of tasks under a task are written after it, in the list of the task, where Jira
    // shows them under it.
    assert_eq!(
        without_ids(&markdown_to_adf("- [ ] a\n  - [ ] b\n  - [x] c\n- [ ] d\n", &who)),
        doc(vec![tasks(vec![
            task("TODO", vec![text("a")]),
            tasks(vec![task("TODO", vec![text("b")]), task("DONE", vec![text("c")])]),
            task("TODO", vec![text("d")]),
        ])])
    );

    // A task of more than one line keeps its lines behind a hard break.
    assert_eq!(markdown_to_adf("- [ ] zadanie\n\n  opis\n", &who)["content"][0]["content"][0]["content"], json!(breaks(&["zadanie", "opis"])));
}

#[test]
fn a_task_is_read_as_one_where_it_ends_the_text() {
    // The marker of a task is read as one only where a line ends after it, and a task may be the
    // last thing written.
    for markdown in ["- [ ]\n- [x]", "- [ ]\n- [x] ", "- [ ]\n- [x] \n\n"] {
        assert_eq!(
            without_ids(&markdown_to_adf(markdown, &who)),
            doc(vec![tasks(vec![task("TODO", vec![text(" ")]), task("DONE", vec![text(" ")])])]),
            "{markdown:?}"
        );
    }
}

#[test]
fn task_ids_are_unique_and_deterministic() {
    // One list, three tasks: a blank line between items does not end a list.
    let markdown = "- [ ] jedno\n- [ ] drugie\n\n- [ ] trzecie\n";
    let ids = local_ids(&markdown_to_adf(markdown, &who));

    assert_eq!(ids.len(), 4, "three tasks and their list");
    assert!(ids.iter().all(|id| shaped_like_an_id(id)), "{ids:?}");
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len(), "{ids:?}");

    // The same text gives the same ids, and the same tasks in the same order give them wherever
    // they are.
    assert_eq!(local_ids(&markdown_to_adf(markdown, &who)), ids);
    assert_eq!(local_ids(&markdown_to_adf("# Nagłówek\n\n- [ ] jedno\n- [ ] drugie\n\n- [ ] trzecie\n", &who)), ids);
    assert_eq!(&local_ids(&markdown_to_adf("- [ ] inne\n- [ ] słowa\n- [ ] tu\n", &who))[..3], &ids[..3]);

    // Ids are given by where a task is in the finished document: a list of tasks put together
    // from two behind the other is the same document, ids and all, as the one list.
    assert_eq!(
        markdown_to_adf("- [X] wielkie\n- [ ] małe\n1. [ ] numerowane\n", &who),
        markdown_to_adf("- [x] wielkie\n- [ ] małe\n- [ ] numerowane\n", &who)
    );
}

/// Shaped as the ids Jira makes for tasks, `8f0d1b7c-5b8e-4d3f-9a2c-1e6f7b8d9c0a`.
fn shaped_like_an_id(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();

    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, length)| group.len() == length && group.chars().all(|character| character.is_ascii_hexdigit()))
        && id.as_bytes().get(14) == Some(&b'4')
}

#[test]
fn code_blocks() {
    let cases = [
        ("```rust\nfn main() {\n    println!(\"Cześć\");\n}\n```\n", code(Some("rust"), "fn main() {\n    println!(\"Cześć\");\n}")),
        // Indented code is code without a language.
        ("    let x = 1;\n    let y = 2;\n", code(None, "let x = 1;\nlet y = 2;")),
        // The fence is longer than any run of backticks in the code.
        ("````\n```\n````\n", code(None, "```")),
        // The language is the first word of what follows the fence, as Jira names one.
        ("```{{x}}\ny\n```\n", code(Some("x"), "y")),
        ("```C++ Świetne rzeczy\nz\n```\n", code(Some("c++"), "z")),
        ("```java-script#1\nz\n```\n", code(Some("java-script#1"), "z")),
    ];

    for (markdown, expected) in cases {
        assert_eq!(markdown_to_adf(markdown, &who), doc(vec![expected]), "{markdown:?}");
    }
}

#[test]
fn quotes_and_panels() {
    assert_eq!(markdown_to_adf("> Cytat zwykły.\n", &who), doc(vec![quote(vec![paragraph(vec![text("Cytat zwykły.")])])]));

    // A quote that opens with one bold word is a panel of the kind that word names.
    for (name, kind) in [("Info", "info"), ("Note", "note"), ("Tip", "tip"), ("Warning", "warning"), ("Error", "error"), ("Success", "success")] {
        assert_eq!(
            markdown_to_adf(&format!("> **{name}**\n>\n> Nie wdrażać w piątek.\n"), &who),
            doc(vec![panel(kind, vec![paragraph(vec![text("Nie wdrażać w piątek.")])])]),
            "{name}"
        );
    }

    assert_eq!(
        markdown_to_adf("> **Info**\n>\n> # Tytuł\n>\n> - punkt\n", &who),
        doc(vec![panel("info", vec![heading(1, vec![text("Tytuł")]), bullet(vec![item(vec![paragraph(vec![text("punkt")])])])])])
    );

    // A bold word alone is a quote, and so is a bold word that names no kind of panel.
    let bold = |value: &str| paragraph(vec![text_with(value, &["strong"])]);

    assert_eq!(markdown_to_adf("> **Info**\n", &who), doc(vec![quote(vec![bold("Info")])]));
    assert_eq!(markdown_to_adf("> **Uwaga**\n>\n> Treść.\n", &who), doc(vec![quote(vec![bold("Uwaga"), paragraph(vec![text("Treść.")])])]));

    // Code may be in a quote, where a heading may not: the heading says the same in bold.
    assert_eq!(markdown_to_adf("> # Tytuł\n", &who), doc(vec![quote(vec![bold("Tytuł")])]));
    assert_eq!(markdown_to_adf("> ```js\n> code()\n> ```\n", &who), doc(vec![quote(vec![code(Some("js"), "code()")])]));

    // And in a panel code is code, with its empty lines, as in the document.
    assert_eq!(markdown_to_adf("> **Info**\n>\n> ```\n> kod\n> ```\n", &who), doc(vec![panel("info", vec![code(None, "kod")])]));
    assert_eq!(markdown_to_adf("> **Info**\n>\n> ```\n> a\n>\n> b\n> ```\n", &who), doc(vec![panel("info", vec![code(None, "a\n\nb")])]));

    // A quote in a quote has no border of its own, and a task in either says its marker.
    assert_eq!(
        markdown_to_adf("> zewnętrzny\n> > wewnętrzny\n", &who),
        doc(vec![quote(vec![paragraph(vec![text("zewnętrzny")]), paragraph(vec![text("wewnętrzny")])])])
    );
    assert_eq!(
        markdown_to_adf("> - [ ] zadanie w cytacie\n", &who),
        doc(vec![quote(vec![bullet(vec![item(vec![paragraph(vec![text("[ ] zadanie w cytacie")])])])])])
    );

    // A bold word with nothing under it is no panel: the quote that says nothing is dropped.
    assert_eq!(markdown_to_adf("> **Info**\n>\n> ```\n> ```\n", &who), doc(vec![quote(vec![bold("Info")])]));
}

#[test]
fn tables() {
    // The first row is the header. A cell holds a paragraph, and one that says nothing says a
    // space, since an empty paragraph would not be allowed.
    let said = |value: &str| cell("tableCell", vec![paragraph(vec![text(value)])]);

    assert_eq!(
        markdown_to_adf("| Zadanie | Stan |\n| :--- | ---: |\n| **A** | `x` |\n| B [link](https://a.b) | |\n", &who),
        doc(vec![table(vec![
            row(vec![cell("tableHeader", vec![paragraph(vec![text("Zadanie")])]), cell("tableHeader", vec![paragraph(vec![text("Stan")])])]),
            row(vec![
                cell("tableCell", vec![paragraph(vec![text_with("A", &["strong"])])]),
                cell("tableCell", vec![paragraph(vec![text_with("x", &["code"])])]),
            ]),
            row(vec![cell("tableCell", vec![paragraph(vec![text("B "), linked("link", "https://a.b")])]), said(" ")]),
        ])])
    );

    // Rows are as wide as the widest one.
    assert_eq!(
        markdown_to_adf("| a | b |\n| - | - |\n| 1 |\n", &who),
        doc(vec![table(vec![
            row(vec![cell("tableHeader", vec![paragraph(vec![text("a")])]), cell("tableHeader", vec![paragraph(vec![text("b")])])]),
            row(vec![said("1"), said(" ")])
        ])])
    );

    // Markdown has no table without a header row: one in which every cell says nothing, however
    // wide, stands for none, and the rows Jira gets are all rows of the body.
    for markdown in ["|  |  |\n| --- | --- |\n| a | b |\n", "|   |   |\n| --- | --- |\n| a | b |\n"] {
        assert_eq!(markdown_to_adf(markdown, &who), doc(vec![table(vec![row(vec![said("a"), said("b")])])]), "{markdown:?}");
    }

    // A table where no table may be is its lines.
    assert_eq!(markdown_to_adf("> | a | b |\n> | - | - |\n> | 1 | 2 |\n", &who), doc(vec![quote(vec![paragraph(breaks(&["a | b", "1 | 2"]))])]));
}

#[test]
fn raw_html_is_plain_text() {
    assert_eq!(
        markdown_to_adf("<div class=\"x\">Surowy &amp; HTML</div>\n\nPo bloku.\n", &who),
        doc(vec![paragraph(vec![text("<div class=\"x\">Surowy &amp; HTML</div>")]), paragraph(vec![text("Po bloku.")])])
    );
    assert_eq!(inline("Tekst z <b>znacznikiem</b> w środku."), vec![text("Tekst z <b>znacznikiem</b> w środku.")]);
    assert_eq!(inline("tekst <br> i <!-- komentarz --> koniec"), vec![text("tekst <br> i <!-- komentarz --> koniec")]);

    // In a list item the lines of a block say the same as in the document: the indentation of
    // the item is not theirs.
    assert_eq!(
        markdown_to_adf("- text\n\n    <div>\n    html\n    </div>\n", &who),
        doc(vec![bullet(vec![item(vec![
            paragraph(vec![text("text")]),
            paragraph(vec![text("<div>"), hard_break(), text("html"), hard_break(), text("</div>")]),
        ])])])
    );
}

#[test]
fn line_breaks() {
    // Two spaces or a backslash at the end of a line; a soft break is a space; a break at the
    // end says nothing.
    assert_eq!(inline("Linia  \npo twardym łamaniu."), breaks(&["Linia", "po twardym łamaniu."]));
    assert_eq!(inline("a\n\\\nb"), breaks(&["a", "b"]));
    assert_eq!(inline("a \\\nb"), breaks(&["a", "b"]));
    assert_eq!(inline("Miękka\nlinia."), vec![text("Miękka linia.")]);
    assert_eq!(inline("koniec  \n"), vec![text("koniec")]);

    // A heading is one line: a break in it is a space, as in the Markdown of a heading.
    assert_eq!(markdown_to_adf("a\\\nb\n===\n", &who), doc(vec![heading(1, vec![text("a b")])]));
    assert_eq!(markdown_to_adf("a  \nb\n===\n", &who), doc(vec![heading(1, vec![text("a b")])]));
}

#[test]
fn mentions() {
    assert_eq!(
        inline("@anna.nowak proszę o opinię, @jan.kowalski też; nie @nieznany.nikt ani mail@anna.nowak."),
        vec![
            mention(ANNA, "@Anna Nowak"),
            text(" proszę o opinię, "),
            mention(JAN, "@Jan Kowalski"),
            text(" też; nie @nieznany.nikt ani mail@anna.nowak.")
        ]
    );
    // The handle is what TeamHub takes one for: folded, without a dot or a dash at the end.
    assert_eq!(inline("(@ANNA.NOWAK)."), vec![text("("), mention(ANNA, "@Anna Nowak"), text(").")]);

    // A mention is not made of what is glued to a word, or of the text of a link or of code.
    assert_eq!(
        inline("coś@anna.nowak i [@anna.nowak](https://a.b) i `@anna.nowak`"),
        vec![text("coś@anna.nowak i "), linked("@anna.nowak", "https://a.b"), text(" i "), text_with("@anna.nowak", &["code"])]
    );

    // Right before a mark, a line break or the end, a mention leaves no empty text behind it.
    assert_eq!(
        inline("@anna.nowak**dalej**\\\nkoniec"),
        vec![mention(ANNA, "@Anna Nowak"), text_with("dalej", &["strong"]), hard_break(), text("koniec")]
    );
    assert_eq!(inline("@anna.nowak"), vec![mention(ANNA, "@Anna Nowak")]);
    assert_eq!(inline("https://example.com/x."), vec![linked("https://example.com/x", "https://example.com/x"), text(".")]);

    // At the start of a tight item of a list, and after a line break, a mention or an address
    // starts a word as at the start of the text.
    assert_eq!(inline("abc\\\n@anna.nowak"), vec![text("abc"), hard_break(), mention(ANNA, "@Anna Nowak")]);
    assert_eq!(inline("abc\\\nhttps://a.b/x"), vec![text("abc"), hard_break(), linked("https://a.b/x", "https://a.b/x")]);
    assert_eq!(
        markdown_to_adf("- @anna.nowak\n- @jan.kowalski\n", &who),
        doc(vec![bullet(vec![
            item(vec![paragraph(vec![mention(ANNA, "@Anna Nowak")])]),
            item(vec![paragraph(vec![mention(JAN, "@Jan Kowalski")])]),
        ])])
    );

    // Who nobody is stays the text it is.
    let nobody = |_: &str| -> Option<(String, String)> { None };

    assert_eq!(markdown_to_adf("@anna.nowak", &nobody), doc(vec![paragraph(vec![text("@anna.nowak")])]));
}

#[test]
fn a_handle_is_what_a_name_is_folded_into() {
    // `handle_of` keeps every character of a name but its whitespace, an apostrophe in it too.

    assert_eq!(
        said("@anna.o'neil i (@anna.o'neil)", &who),
        vec![mention(ONEIL, "@Anna O'Neil"), text(" i ("), mention(ONEIL, "@Anna O'Neil"), text(")")]
    );
    assert_eq!(said("@ANNA.O'NEIL i @anna.o", &who), vec![mention(ONEIL, "@Anna O'Neil"), text(" i "), mention(OA, "@Anna O")]);

    // An apostrophe with one letter after it does not join a name: the ending is of the sentence.
    assert_eq!(
        said("@jan.kowalski's i @anna.o'neil's", &who),
        vec![mention(JAN, "@Jan Kowalski"), text("'s i "), mention(ONEIL, "@Anna O'Neil"), text("'s"),]
    );

    // A mention Jira wrote of a name with an apostrophe comes back as one.
    let written = doc(vec![paragraph(vec![text("Do "), mention(ONEIL, "@Anna O'Neil"), text("!")])]);

    assert_eq!(adf_to_markdown(&written), "Do @anna.o'neil!");
    assert_eq!(markdown_to_adf(&adf_to_markdown(&written), &who), written);
}

#[test]
fn what_is_not_shown() {
    // A control character that is whitespace parts two words as a space does; any other is nothing.
    assert_eq!(inline("i\u{b}pionowym, koniec\u{c}strony i\u{85}dalej"), vec![text("i pionowym, koniec strony i dalej")]);
    assert_eq!(inline("Znak \u{1}kontroli i \u{7f}del"), vec![text("Znak kontroli i del")]);
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    // Nothing more is opened past a depth, and all of it is still read by `adf.rs`, which follows
    // nesting 60 deep. A quote in a quote has no border of its own, so ten thousand of them are one.
    let quotes = markdown_to_adf(&format!("{} tekst", ">".repeat(10_000)), &who);

    assert_eq!(count(&quotes, "blockquote"), 1);
    assert_eq!(quotes["content"][0]["content"][0]["content"][0]["text"], "tekst");
    assert!(wrong(&quotes).is_empty(), "{:?}", wrong(&quotes));
    assert_eq!(markdown_to_adf(&adf_to_markdown(&quotes), &who), quotes);

    // Lists in quotes just as deep: the containers opened one inside another stop where the
    // document is deep enough for Jira.
    let nested = markdown_to_adf(&format!("{}tekst", "- > ".repeat(3_000)), &who);
    let items = count(&nested, "listItem");

    assert!((10..60).contains(&items), "{items} items deep");
    assert!(wrong(&nested).is_empty(), "{:?}", wrong(&nested));
    assert_eq!(markdown_to_adf(&adf_to_markdown(&nested), &who), nested);

    // Brackets and emphasis, as deep again: none of it is read on the call stack.
    for markdown in [format!("{}tekst{}", "[ ".repeat(5_000), "](u)".repeat(5_000)), format!("{}tekst{}", "*".repeat(10_000), "*".repeat(10_000))] {
        let document = markdown_to_adf(&markdown, &who);

        assert!(wrong(&document).is_empty(), "{:?}", wrong(&document));
        assert_eq!(document["content"][0]["type"], "paragraph");
    }

    // A task marker in an item past the depth is said in the text of the item that holds it: it
    // is not put on that item, which is not the task.
    let deep = markdown_to_adf(&format!("{}- [ ] x", "- ".repeat(20)), &who);

    assert_eq!(count(&deep, "taskItem"), 0);
    assert_eq!(count(&deep, "listItem"), 19);
    assert!(wrong(&deep).is_empty(), "{:?}", wrong(&deep));
    assert_eq!(words(&deep), "[ ] x");
}

/// All the text a document says, in the order it comes.
fn words(node: &Value) -> String {
    let mut said = node["text"].as_str().unwrap_or("").to_string();

    node["content"].as_array().into_iter().flatten().for_each(|child| said.push_str(&words(child)));
    said
}

// What the validator sees, so that it is not the converter's word for it that stands.

#[test]
fn the_validator_sees_what_jira_refuses() {
    let said = |value: &str| paragraph(vec![text(value)]);
    let list_of_tasks = |content: Vec<Value>| json!({ "type": "taskList", "attrs": { "localId": "list" }, "content": content });
    let a_task = |attrs: Value| json!({ "type": "taskItem", "attrs": attrs, "content": [text("a")] });
    // A block in an item of a list, in a quote or in a panel, behind a paragraph.
    let in_item = |block: Value| doc(vec![bullet(vec![item(vec![said("a"), block])])]);
    let in_quote = |block: Value| doc(vec![quote(vec![said("a"), block])]);
    let in_panel = |block: Value| doc(vec![panel("info", vec![said("a"), block])]);
    let with_marks = |marks: Value| doc(vec![paragraph(vec![json!({ "type": "text", "text": "a", "marks": marks })])]);
    let a_table = |rows: Vec<Value>| doc(vec![table(rows)]);
    let task_attrs = json!({ "localId": "task", "state": "TODO" });

    let refused = [
        ("a document of another version", json!({ "version": 2, "type": "doc", "content": [said("a")] })),
        ("a document of another kind", json!({ "version": 1, "type": "paragraph", "content": [said("a")] })),
        ("a document that holds what is not nodes", json!({ "version": 1, "type": "doc", "content": "a" })),
        ("a document without content", json!({ "version": 1, "type": "doc" })),
        ("a node Jira does not have", doc(vec![json!({ "type": "futureBlock", "content": [said("a")] })])),
        ("an empty text", doc(vec![paragraph(vec![text("")])])),
        ("a text that is not text", doc(vec![paragraph(vec![json!({ "type": "text", "text": 5 })])])),
        ("a text that holds something", doc(vec![paragraph(vec![json!({ "type": "text", "text": "a", "content": [] })])])),
        ("a mark twice", doc(vec![paragraph(vec![text_with("a", &["strong", "strong"])])])),
        ("a mark Jira does not have", with_marks(json!([{ "type": "weird" }]))),
        ("code under a strong", with_marks(json!([{ "type": "strong" }, { "type": "code" }]))),
        ("code under an emphasis", with_marks(json!([{ "type": "em" }, { "type": "code" }]))),
        ("code under an underline", with_marks(json!([{ "type": "underline" }, { "type": "code" }]))),
        ("a link without where it goes", with_marks(json!([{ "type": "link" }]))),
        ("a paragraph under a mark", doc(vec![json!({ "type": "paragraph", "marks": [{ "type": "strong" }], "content": [text("a")] })])),
        ("a code block under a mark", doc(vec![json!({ "type": "codeBlock", "marks": [{ "type": "strong" }], "content": [text("a")] })])),
        ("a text under a mark in a code block", doc(vec![node("codeBlock", vec![text_with("a", &["strong"])])])),
        ("a quote in a list item", in_item(quote(vec![said("b")]))),
        ("a panel in a list item", in_item(panel("info", vec![said("b")]))),
        ("a heading in a list item", in_item(heading(1, vec![text("b")]))),
        ("a table in a list item", in_item(table(vec![row(vec![cell("tableCell", vec![said("b")])])]))),
        ("a rule in a list item", in_item(json!({ "type": "rule" }))),
        ("a task in a list item", in_item(a_task(task_attrs.clone()))),
        ("a quote in a quote", in_quote(quote(vec![said("b")]))),
        ("a heading in a quote", in_quote(heading(1, vec![text("b")]))),
        ("a list of tasks in a quote", in_quote(list_of_tasks(vec![a_task(task_attrs.clone())]))),
        ("a rule in a quote", in_quote(json!({ "type": "rule" }))),
        ("a quote in a panel", in_panel(quote(vec![said("b")]))),
        ("a table in a panel", in_panel(table(vec![row(vec![cell("tableCell", vec![said("b")])])]))),
        ("a list item that holds nothing", doc(vec![bullet(vec![item(vec![])])])),
        ("a list item without content", doc(vec![bullet(vec![json!({ "type": "listItem" })])])),
        ("a list that holds nothing", doc(vec![bullet(vec![])])),
        ("a quote that holds nothing", doc(vec![quote(vec![])])),
        ("a panel that holds nothing", doc(vec![panel("info", vec![])])),
        ("a table that holds nothing", doc(vec![table(vec![])])),
        ("a table of what is not rows", doc(vec![table(vec![said("a")])])),
        ("a row without cells", a_table(vec![json!({ "type": "tableRow" })])),
        ("a cell that holds text directly", a_table(vec![row(vec![cell("tableCell", vec![text("a")])])])),
        ("a cell that holds nothing", a_table(vec![row(vec![cell("tableCell", vec![])])])),
        ("a list item in a list of tasks", list_of_tasks(vec![item(vec![said("a")])])),
        ("a paragraph in a task", list_of_tasks(vec![json!({ "type": "taskItem", "attrs": task_attrs, "content": [said("a")] })])),
        ("a list of tasks that holds nothing", list_of_tasks(vec![])),
        ("a list of tasks without a localId", node("taskList", vec![a_task(json!({ "localId": "task", "state": "TODO" }))])),
        ("a list of tasks without attributes", json!({ "type": "taskList", "content": [a_task(json!({ "localId": "task", "state": "TODO" }))] })),
        ("a task without a localId", list_of_tasks(vec![a_task(json!({ "state": "TODO" }))])),
        ("a task without a state", list_of_tasks(vec![a_task(json!({ "localId": "task" }))])),
        ("a task of a state Jira does not have", list_of_tasks(vec![a_task(json!({ "localId": "task", "state": "done" }))])),
        ("a task with an attribute Jira does not know", list_of_tasks(vec![a_task(json!({ "localId": "task", "state": "TODO", "done": true }))])),
        ("a localId used twice", list_of_tasks(vec![a_task(json!({ "localId": "list", "state": "TODO" }))])),
        ("a heading of level 7", doc(vec![heading(7, vec![text("a")])])),
        ("a heading of level 0", doc(vec![heading(0, vec![text("a")])])),
        ("a heading without a level", doc(vec![json!({ "type": "heading", "attrs": {}, "content": [text("a")] })])),
        ("a heading without attributes", doc(vec![json!({ "type": "heading", "content": [text("a")] })])),
        ("a panel of a kind Jira does not have", doc(vec![panel("danger", vec![said("a")])])),
        ("a panel without a kind", doc(vec![json!({ "type": "panel", "attrs": {}, "content": [said("a")] })])),
        ("a panel without attributes", doc(vec![json!({ "type": "panel", "content": [said("a")] })])),
        (
            "an ordered list that starts below zero",
            doc(vec![json!({ "type": "orderedList", "attrs": { "order": -1 }, "content": [item(vec![said("a")])] })]),
        ),
        ("content in a rule", json!({ "type": "rule", "content": [said("a")] })),
        ("content in a line break", doc(vec![paragraph(vec![json!({ "type": "hardBreak", "content": [] })])])),
        ("a mention without an id", doc(vec![paragraph(vec![json!({ "type": "mention", "attrs": { "text": "@Anna Nowak" } })])])),
        (
            "a mention with an attribute Jira does not know",
            doc(vec![paragraph(vec![json!({ "type": "mention", "attrs": { "id": ANNA, "nickname": "anka" } })])]),
        ),
    ];

    for (what, document) in refused {
        assert!(!wrong(&document).is_empty(), "{what} is not refused");
    }
}

#[test]
fn the_validator_takes_what_jira_takes() {
    let said = |value: &str| paragraph(vec![text(value)]);
    let list_of_tasks = |id: &str, content: Vec<Value>| json!({ "type": "taskList", "attrs": { "localId": id }, "content": content });
    let a_task = |id: &str, state: &str| json!({ "type": "taskItem", "attrs": { "localId": id, "state": state }, "content": [text("a")] });
    let taken = [
        json!({ "version": 1, "type": "doc", "content": [] }),
        // What the schema allows in a list item, whatever it was once written to start with.
        doc(vec![bullet(vec![item(vec![code(None, "a")])])]),
        doc(vec![bullet(vec![item(vec![bullet(vec![item(vec![said("a")])])])])]),
        doc(vec![bullet(vec![item(vec![said("a"), list_of_tasks("inner", vec![a_task("task", "TODO")])])])]),
        doc(vec![bullet(vec![item(vec![code(Some("js"), "a"), list_of_tasks("inner", vec![a_task("task", "DONE")])])])]),
        // A list of tasks in a list of tasks.
        doc(vec![list_of_tasks("outer", vec![a_task("first", "TODO"), list_of_tasks("inner", vec![a_task("second", "DONE")])])]),
        // Code in a panel, a rule in one, and each kind of panel, the one of the user's own too.
        doc(vec![panel("tip", vec![code(Some("js"), "a")])]),
        doc(vec![panel("info", vec![json!({ "type": "rule" })])]),
        doc(vec![panel("custom", vec![said("a")])]),
        // A space under a mark is Jira's to write; this writes none.
        doc(vec![paragraph(vec![text_with(" ", &["em"]), text("a")])]),
        // Each mark with what it goes with.
        doc(vec![paragraph(vec![
            text_with("a", &["code", "link:https://a.b"]),
            text(" "),
            text_with("b", &["underline"]),
            text(" "),
            text_with("c", &["em", "strong", "strike", "link:https://a.b"]),
            hard_break(),
        ])]),
        // A mention needs an id alone.
        doc(vec![paragraph(vec![json!({ "type": "mention", "attrs": { "id": ANNA } })])]),
        // An ordered list may start from zero.
        doc(vec![ordered(0, vec![item(vec![said("a")])])]),
        // A cell holds more than a paragraph.
        doc(vec![table(vec![row(vec![
            cell("tableHeader", vec![said("a")]),
            cell("tableCell", vec![bullet(vec![item(vec![said("b")])]), code(None, "c")]),
        ])])]),
    ];

    for document in taken {
        assert!(wrong(&document).is_empty(), "{document}: {:?}", wrong(&document));
    }
}

#[test]
fn a_long_text_takes_time_by_its_length() {
    // Line breaks at the start of a paragraph were taken off one by one, each of them moving all
    // that was after it.
    let breaks = "\\\n".repeat(100_000);

    assert_eq!(markdown_to_adf(&format!("{breaks}koniec"), &who), doc(vec![paragraph(vec![text("koniec")])]));
    // The last backslash is at the end of the text, where it is a backslash written.
    assert_eq!(markdown_to_adf(&breaks, &who), doc(vec![paragraph(vec![text("\\")])]));
}

// The corpus: what is written in TeamHub, sent to Jira and read back.

/// What is written in TeamHub. Of each sample the same document comes out of a trip to Jira and
/// back, and from there on nothing changes; what it is in Markdown after the first trip is
/// `NORMALISED` where it is there, and what was written, but for the spaces and line ends at its
/// end, where it is not.
const ALL: &[&str] = &[
    "Zażółć **gęślą** jaźń: *kursywa*, ~~skreślenie~~, `kod _i_ *x*`.",
    "# Tytuł\n\n###### Szósty\n\nPo nagłówku.",
    "Linia  \npo twardym łamaniu.\n\nMiękka\nlinia.",
    "[Strona](https://example.com/a?b=1&c=2) i <https://example.com> oraz <anna@example.com>.",
    "Zobacz https://example.com/path?q=1, potem wróć.",
    "[zły](javascript:alert(1)) i [dane](data:text/html,x) oraz [pusty](   )",
    "![Logo firmy](https://example.com/logo.png) i ![x](javascript:alert(1))",
    "@anna.nowak proszę o opinię, @jan.kowalski też; nie @nieznany.nikt ani mail@anna.nowak.",
    "- jeden\n- dwa\n  - zagnieżdżony\n  - drugi\n- trzy\n",
    "3. trzeci\n4. czwarty\n",
    "- [ ] do zrobienia\n- [x] zrobione\n",
    "- [ ] zadanie\n  - [ ] podzadanie\n  - [x] gotowe\n- zwykły\n- [ ] ostatnie\n",
    "```rust\nfn main() {\n    println!(\"Cześć\");\n}\n```\n",
    "> Cytat zwykły.\n\n> **Warning**\n>\n> Nie wdrażać w piątek.\n",
    "| Zadanie | Stan |\n| :--- | ---: |\n| **A** | `x` |\n| B [link](https://a.b) | |\n",
    "---\n\nPowyżej jest linia.\n\n***\n",
    "<div class=\"x\">Surowy &amp; HTML</div>\n\nPo bloku.\n",
    "Tekst z <b>znacznikiem</b> w środku.",
    "Przykład\\: dwukropek, gwiazdka \\* i \\_podkreślenie\\_, 100\\% oraz #\\#.",
    "- # Nagłówek w liście\n",
    "> ```js\n> code()\n> ```\n\n> | a | b |\n> | - | - |\n> | 1 | 2 |",
    "Puste ** ** i __  __ oraz `` ` ``",
    "",
    "Mieszko &amp; Spółka, prawa &copy; 2026, znak &lt;foo&gt; i spacja&nbsp;tu.",
    "Pierwsza\r\n\r\nDruga\r\n",
    "Nagłówek\n=========\n\nPodtytuł\n---------\n",
    "    let x = 1;\n    let y = 2;\n",
    "> zewnętrzny\n> > wewnętrzny\n",
    "1. Krok\n\n   ```\n   run()\n   ```\n2. Koniec\n",
    "- pierwszy\n\n- drugi\n",
    "- punkt\n  1. podpunkt\n  2. drugi\n",
    "[tekst](https://a.b \"Tytuł\")\n\n[odnośnik][1]\n\n[1]: https://c.d",
    "``kod ` z backtickiem``",
    "| a\\|b | c |\n| --- | --- |\n| d | e |",
    "Cena: 100 zł, 20% VAT; znaki: + - = ~ ( ) [ ] { } # @ !",
    "snake_case i __init__ oraz plik moj_plik.txt",
    "<ftp://example.com>",
    "[x](JaVaScRiPt:alert(1)) [y](  javascript:alert(1)) [z](data:text/html;base64,AAAA) [w](vbscript:msgbox(1))",
    "„Cudzysłowy” i\u{a0}twarda spacja — myślnik",
    "A  \n\n\n\nB   ",
    "Błąd krytyczny \u{1F6A8} — napraw \u{2705}",
    "- [ ] zadanie\n\n  opis\n",
    "- [ ] zadanie\n\n  ```\n  kod\n  ```\n- [ ] drugie\n",
    "[![alt](img.png)](page)",
    "- a  \n- b",
    "**zobacz [to](https://a.b)** i [`kod`](https://c.d)",
    "***wszystko*** i **pół *druga***",
    "42. odpowiedź na wszystko",
    "* a\n+ b\n",
    "> # Tytuł\n> - punkt\n>\n> akapit\n",
    "- a\n\n---\n\n- b",
    "````\n```\n````",
    "```\n\n\na\n\n\n```",
    "```{{x}}\ny\n```\n\n```C++ Świetne rzeczy\nz\n```",
    "# \\path\\to\\file",
    "tekst <br> i <!-- komentarz --> koniec",
    "2024. Był to dobry rok",
    "-\n-  \n- x\n",
    "- \n  - \n    - y\n",
    "- [X] wielkie\n- [ ] małe\n1. [ ] numerowane\n",
    "@Łukasz.Zając i @ANNA.NOWAK i @anna.nowak. i (@jan.kowalski)",
    "https://example.com/(paren) i (https://example.com/in) oraz https://example.com/end.",
    "**https://example.com/bold** i `https://example.com/code`",
    "[ ](https://example.com/empty)",
    "![  ](https://example.com/no-alt) i ![alt *wielowyrazowy*](u \"tytuł\")",
    "- [ ]\n- [x] \n",
    "1. a\n1. b\n1. c\n",
    "- a\n\n  > cytat\n\n- b\n",
    "  -   wcięta lista\n",
    "Tekst\tz tabem i\u{b}pionowym",
    "Znak \u{1}kontroli i \u{7f}del",
    "a\n\\\nb",
    "hard  \n",
    "> \n>\n> ",
    "```python\nx = \"\"\"a\nb\"\"\"\n```\n",
    "| **nagłówek** | `kod` | [link](https://a.b) |\n|:---|:---:|:---:|\n|  | x \\| y | z |",
    "[link](https://a.b/(x)) i [spacja](<https://a.b/a b>)",
    "coś@domena.pl nie jest wzmianką, @anna.nowak już tak",
    "         za dużo spacji          ",
    "# Nagłówek *z kursywą* i [linkiem](https://a.b)\n",
    "- **pierwszy** _drugi_ `trzeci`\n- ~~czwarty~~",
    "> **Note**\n>\n> Treść.\n",
    "> **Info**\n>\n> ```\n> kod\n> ```\n",
    "- [ ] zadanie\n  - podzadanie\n- [x] gotowe\n",
    "a \\\nb",
    "1. [ ] a\n2. [x] b\n",
    "> - [ ] zadanie w cytacie\n",
    "@anna.nowak \\\ndalej",
    "- [ ]\n  - podzadanie\n",
    // A quote has no border in a list item: what it holds is held there.
    "- a\n\n  > # Nagłówek\n\n  > - punkt",
    "- a\n\n  > - [ ] b",
    "- [ ] a\n\n  > b",
    "- [ ] a\n\n  > - [ ] b",
    // Code is never under another mark: a heading in an item is bold around what is not code.
    "- # Use `npm`",
    "> # `x`",
    "- [ ] a\n\n  # `b`",
    // Code in a panel is code, its empty lines too.
    "> **Info**\n>\n> ```\n> a\n>\n> b\n> ```",
    "> **Info**\n>\n> ```\n> ```",
    // A mention or an address at the start of a tight item, and behind a line break.
    "- @anna.nowak\n- @jan.kowalski",
    "abc\\\n@anna.nowak",
    "abc\\\nhttps://a.b/x",
    "- abc\n- https://a.b/x",
    // A link in the text of an image says nothing there.
    "![see [x](https://a.b)](img.png)",
    // An ordered list goes on counting over the tasks that cut it.
    "1. a\n2. [ ] b\n3. c",
    // A heading keeps the backslash it starts with, and is one line.
    "# \\&copy; 2026",
    "# \\`a\\`",
    "# \\\\",
    "a\\\nb\n===",
    "a  \nb\n===",
    // Code with a space at both ends keeps them.
    "x `  a  ` y",
    // Code may open an item, and a task holds lists of tasks under it.
    "- ```\n  kod\n  ```",
    "- [ ] a\n  - [ ] b",
    "- [ ]\n  - [ ] b",
    "- [ ] a\n  1) [ ] b",
    // A task that ends the text is a task.
    "- [ ]\n- [x]",
    // Two lists of one kind behind the other are one, as Markdown reads them.
    "* a\n+ b",
    "- a\n\n```\n```\n\n- b",
    // The two delimiters of an ordered list keep two lists apart.
    "1. a\n2. b\n\n3) x",
    "3) x\n\n1. a\n2. b",
    "1. a\n2) b",
    "- 3) x\n\n  1. a\n  2. b",
    "3) x",
    // An ordered list that does not start with 1, under the text of an item.
    "- text\n\n  3) x",
    // A table without a header row has none in Jira either.
    "|  |  |\n| --- | --- |\n| a | b |",
    // Three empty lists one in another are a line of markers in Markdown, which is a rule unless
    // the first marker is the other one.
    "- - - # ",
    "- - - &nbsp;",
    "- - - ```\n      ```",
    // The lines of a block of HTML in an item say the same as in the document.
    "- text\n\n    <div>\n    html\n    </div>\n",
];

/// Written in TeamHub, and what it is once it went to a Jira and came back: the same document,
/// put in Markdown the one way `adf.rs` writes it.
const NORMALISED: &[(&str, &str)] = &[
    // The one way of writing each thing.
    ("Linia  \npo twardym łamaniu.\n\nMiękka\nlinia.", "Linia\\\npo twardym łamaniu.\n\nMiękka linia."),
    (
        "[Strona](https://example.com/a?b=1&c=2) i <https://example.com> oraz <anna@example.com>.",
        "[Strona](https://example.com/a?b=1&c=2) i [https://example.com](https://example.com) oraz [anna@example.com](mailto:anna@example.com).",
    ),
    ("Zobacz https://example.com/path?q=1, potem wróć.", "Zobacz [https://example.com/path?q=1](https://example.com/path?q=1), potem wróć."),
    ("---\n\nPowyżej jest linia.\n\n***", "---\n\nPowyżej jest linia.\n\n---"),
    ("Pierwsza\r\n\r\nDruga", "Pierwsza\n\nDruga"),
    ("Nagłówek\n=========\n\nPodtytuł\n---------", "# Nagłówek\n\n## Podtytuł"),
    ("    let x = 1;\n    let y = 2;", "```\nlet x = 1;\nlet y = 2;\n```"),
    ("[tekst](https://a.b \"Tytuł\")\n\n[odnośnik][1]\n\n[1]: https://c.d", "[tekst](https://a.b)\n\n[odnośnik](https://c.d)"),
    ("<ftp://example.com>", "[ftp://example.com](ftp://example.com)"),
    ("snake_case i __init__ oraz plik moj_plik.txt", "snake_case i **init** oraz plik moj_plik.txt"),
    ("- **pierwszy** _drugi_ `trzeci`\n- ~~czwarty~~", "- **pierwszy** *drugi* `trzeci`\n- ~~czwarty~~"),
    ("**zobacz [to](https://a.b)** i [`kod`](https://c.d)", "**zobacz** [**to**](https://a.b) i [`kod`](https://c.d)"),
    ("***wszystko*** i **pół *druga***", "***wszystko*** i **pół** ***druga***"),
    ("1. a\n1. b\n1. c", "1. a\n2. b\n3. c"),
    ("| Zadanie | Stan |\n| :--- | ---: |\n| **A** | `x` |\n| B [link](https://a.b) | |", "| Zadanie | Stan |\n| --- | --- |\n| **A** | `x` |\n| B [link](https://a.b) |  |"),
    (
        "| **nagłówek** | `kod` | [link](https://a.b) |\n|:---|:---:|:---:|\n|  | x \\| y | z |",
        "| **nagłówek** | `kod` | [link](https://a.b) |\n| --- | --- | --- |\n|  | x \\| y | z |",
    ),
    ("[link](https://a.b/(x)) i [spacja](<https://a.b/a b>)", "[link](https://a.b/%28x%29) i [spacja](https://a.b/a%20b)"),
    ("```\n\n\na\n\n\n```", "```\na\n```"),
    ("```{{x}}\ny\n```\n\n```C++ Świetne rzeczy\nz\n```", "```x\ny\n```\n\n```c++\nz\n```"),
    ("         za dużo spacji", "```\n     za dużo spacji          \n```"),
    ("- pierwszy\n\n- drugi", "- pierwszy\n- drugi"),
    ("  -   wcięta lista", "- wcięta lista"),
    ("- \n  - \n    - y", "- - - y"),
    ("-\n-  \n- x", "-\n-\n- x"),
    ("a\n\\\nb", "a\\\nb"),
    ("a \\\nb", "a\\\nb"),
    ("@anna.nowak \\\ndalej", "@anna.nowak\\\ndalej"),
    ("- a\n\n  > cytat\n\n- b", "- a\n\n  cytat\n- b"),
    ("- a  \n- b", "- a\n- b"),
    ("A  \n\n\n\nB", "A\n\nB"),
    ("> \n>\n>", ""),
    ("Tekst\tz tabem i\u{b}pionowym", "Tekst\tz tabem i pionowym"),
    ("Znak \u{1}kontroli i \u{7f}del", "Znak kontroli i del"),
    // Where a link may not go there is text; a link that says nothing says where it goes.
    ("[zły](javascript:alert(1)) i [dane](data:text/html,x) oraz [pusty](   )", "zły i dane oraz pusty"),
    (
        "[x](JaVaScRiPt:alert(1)) [y](  javascript:alert(1)) [z](data:text/html;base64,AAAA) [w](vbscript:msgbox(1))",
        "x y z w",
    ),
    ("[ ](https://example.com/empty)", "[https://example.com/empty](https://example.com/empty)"),
    (
        "https://example.com/(paren) i (https://example.com/in) oraz https://example.com/end.",
        "[https://example.com/(paren)](https://example.com/%28paren%29) i ([https://example.com/in](https://example.com/in)) oraz [https://example.com/end](https://example.com/end).",
    ),
    ("**https://example.com/bold** i `https://example.com/code`", "[**https://example.com/bold**](https://example.com/bold) i `https://example.com/code`"),
    ("@Łukasz.Zając i @ANNA.NOWAK i @anna.nowak. i (@jan.kowalski)", "@Łukasz.Zając i @anna.nowak i @anna.nowak. i (@jan.kowalski)"),
    // An image is a link to it.
    ("![Logo firmy](https://example.com/logo.png) i ![x](javascript:alert(1))", "[Logo firmy](https://example.com/logo.png) i x"),
    ("![  ](https://example.com/no-alt) i ![alt *wielowyrazowy*](u \"tytuł\")", "[https://example.com/no-alt](https://example.com/no-alt) i [alt wielowyrazowy](u)"),
    ("[![alt](img.png)](page)", "[alt](page)"),
    // What Jira cannot hold where it is written is written as near as it goes.
    ("- # Nagłówek w liście", "- **Nagłówek w liście**"),
    ("> # Tytuł\n> - punkt\n>\n> akapit", "> **Tytuł**\n>\n> - punkt\n>\n> akapit"),
    ("> ```js\n> code()\n> ```\n\n> | a | b |\n> | - | - |\n> | 1 | 2 |", "> ```js\n> code()\n> ```\n\n> a | b\\\n> 1 | 2"),
    ("> zewnętrzny\n> > wewnętrzny", "> zewnętrzny\n>\n> wewnętrzny"),
    // A code block that says nothing is nothing, in a panel too.
    ("> **Info**\n>\n> ```\n> ```", "> **Info**"),
    ("1. [ ] a\n2. [x] b", "- [ ] a\n- [x] b"),
    // A task holds its text: its other lines are behind a line break, and what is not text keeps
    // its place behind the marker of the task. The lists of tasks under a task are under it.
    ("- [ ] zadanie\n\n  opis", "- [ ] zadanie\\\n  opis"),
    ("- [ ] zadanie\n\n  ```\n  kod\n  ```\n- [ ] drugie", "- \\[ \\] zadanie\n\n  ```\n  kod\n  ```\n\n- [ ] drugie"),
    ("- [ ] zadanie\n  - podzadanie\n- [x] gotowe", "- \\[ \\] zadanie\n  - podzadanie\n\n- [x] gotowe"),
    (
        "- [ ] zadanie\n  - [ ] podzadanie\n  - [x] gotowe\n- zwykły\n- [ ] ostatnie",
        "- [ ] zadanie\n  - [ ] podzadanie\n  - [x] gotowe\n\n- zwykły\n\n- [ ] ostatnie",
    ),
    ("- [ ]\n  - podzadanie", "- \\[ \\]\n  - podzadanie"),
    ("> - [ ] zadanie w cytacie", "> - \\[ \\] zadanie w cytacie"),
    // `adf.rs` escapes what Markdown would read as markup, and writes what was escaped as it is.
    // The backslash a heading starts with is the heading's own: the one put before it is not.
    ("# \\path\\to\\file", "# \\\\path\\\\to\\\\file"),
    ("<div class=\"x\">Surowy &amp; HTML</div>\n\nPo bloku.", "\\<div class=\"x\">Surowy \\&amp; HTML\\</div>\n\nPo bloku."),
    ("Tekst z <b>znacznikiem</b> w środku.", "Tekst z \\<b>znacznikiem\\</b> w środku."),
    ("tekst <br> i <!-- komentarz --> koniec", "tekst \\<br> i \\<!-- komentarz --> koniec"),
    ("- text\n\n    <div>\n    html\n    </div>", "- text\n\n  \\<div>\\\n  html\\\n  \\</div>"),
    ("Przykład\\: dwukropek, gwiazdka \\* i \\_podkreślenie\\_, 100\\% oraz #\\#.", "Przykład: dwukropek, gwiazdka \\* i \\_podkreślenie\\_, 100% oraz ##."),
    ("Cena: 100 zł, 20% VAT; znaki: + - = ~ ( ) [ ] { } # @ !", "Cena: 100 zł, 20% VAT; znaki: + - = \\~ ( ) \\[ \\] { } # @ !"),
    ("Puste ** ** i __  __ oraz `` ` ``", "Puste \\*\\* \\*\\* i \\_\\_  \\_\\_ oraz `` ` ``"),
    ("Mieszko &amp; Spółka, prawa &copy; 2026, znak &lt;foo&gt; i spacja&nbsp;tu.", "Mieszko & Spółka, prawa © 2026, znak \\<foo> i spacja\u{a0}tu."),
    // A quote has no border in a list item.
    ("- a\n\n  > # Nagłówek\n\n  > - punkt", "- a\n\n  **Nagłówek**\n  - punkt"),
    ("- a\n\n  > - [ ] b", "- a\n  - [ ] b"),
    ("- [ ] a\n\n  > b", "- [ ] a\\\n  b"),
    ("- [ ] a\n\n  > - [ ] b", "- [ ] a\n  - [ ] b"),
    // Code is never under another mark.
    ("- # Use `npm`", "- **Use** `npm`"),
    ("> # `x`", "> `x`"),
    ("- [ ] a\n\n  # `b`", "- [ ] a\\\n  `b`"),
    // A mention or an address behind a line break, or at the start of a tight item.
    ("abc\\\nhttps://a.b/x", "abc\\\n[https://a.b/x](https://a.b/x)"),
    ("- abc\n- https://a.b/x", "- abc\n- [https://a.b/x](https://a.b/x)"),
    // A link in the text of an image says nothing there.
    ("![see [x](https://a.b)](img.png)", "[see x](img.png)"),
    // An ordered list goes on counting over the tasks that cut it.
    ("1. a\n2. [ ] b\n3. c", "1. a\n\n- [ ] b\n\n3. c"),
    // A heading is one line.
    ("a\\\nb\n===", "# a b"),
    ("a  \nb\n===", "# a b"),
    // Two lists of one kind behind the other are one; the two delimiters of an ordered list keep two apart.
    ("* a\n+ b", "- a\n- b"),
    ("- [X] wielkie\n- [ ] małe\n1. [ ] numerowane", "- [x] wielkie\n- [ ] małe\n- [ ] numerowane"),
    ("- a\n\n```\n```\n\n- b", "- a\n- b"),
    ("3) x", "3. x"),
    ("3) x\n\n1. a\n2. b", "3. x\n\n1) a\n2) b"),
    ("1. a\n2) b", "1. a\n\n2) b"),
    ("- 3) x\n\n  1. a\n  2. b", "- 3. x\n  1) a\n  2) b"),
    ("- [ ] a\n  1) [ ] b", "- [ ] a\n  - [ ] b"),
    // Markdown reads a number that does not start with 1, right under the text of an item, as text
    // of it: such a list is written behind a blank line.
    ("- text\n\n  3) x", "- text\n\n  3. x"),
    // Three empty lists one in another.
    ("- - - #", "+ - -"),
    ("- - - &nbsp;", "+ - -"),
    ("- - - ```\n      ```", "+ - -"),
];

/// What the table of the samples that are normalised says of what was written.
fn recorded<'a>(table: &[(&'a str, &'a str)], written: &str) -> Option<&'a str> {
    table.iter().find(|(sample, _)| *sample == written).map(|(_, after)| *after)
}

#[test]
fn a_trip_to_jira_and_back() {
    let stray = NORMALISED.iter().find(|(written, _)| !ALL.iter().any(|sample| sample.trim_end() == *written));

    assert!(stray.is_none(), "{stray:?} is not in the corpus");

    for written in ALL {
        let bare = written.trim_end();
        let a1 = markdown_to_adf(written, &who);
        let m1 = adf_to_markdown(&a1);
        let a2 = markdown_to_adf(&m1, &who);
        let m2 = adf_to_markdown(&a2);
        let a3 = markdown_to_adf(&m2, &who);
        let m3 = adf_to_markdown(&a3);

        for adf in [&a1, &a2, &a3] {
            assert!(wrong(adf).is_empty(), "{written:?}: {:?}", wrong(adf));
        }

        // The same document comes out of the first trip, and from the second on neither the
        // document nor the text changes.
        assert_eq!(a2, a1, "{written:?}: the first trip changed the document");
        assert_eq!(a3, a2, "{written:?}: the third trip changed the document");
        assert_eq!(m2, m1, "{written:?}: the second trip changed the text");
        assert_eq!(m3, m2, "{written:?}: the third trip changed the text");

        // What comes back is what was written, the one way `adf.rs` writes each thing.
        assert_eq!(m1, recorded(NORMALISED, bare).unwrap_or(bare), "{written:?}");
    }
}

/// Documents as Jira writes them, and what comes back once they went through Markdown: the words
/// are the same; what differs is what Markdown cannot say twice.
fn from_jira() -> Vec<(Value, Value)> {
    let said = |value: &str| paragraph(vec![text(value)]);
    let same = |document: Value| (document.clone(), document);
    let blank = || paragraph(vec![text(" ")]);
    let note = doc(vec![panel("note", vec![said("x")])]);
    let tip = doc(vec![panel("tip", vec![said("x")])]);
    let info = doc(vec![panel("info", vec![heading(2, vec![text("x")]), bullet(vec![item(vec![said("y")])])])]);
    let thanked = doc(vec![paragraph(vec![text("Dziękuję, "), mention(ANNA, "@Anna Nowak"), text("!")])]);
    let quote_of_code = doc(vec![quote(vec![code(Some("js"), "x()")])]);
    let rule = doc(vec![said("a"), json!({ "type": "rule" }), said("b")]);

    vec![
        // Text nodes side by side are one; a line break inside a text node is a hard break.
        (doc(vec![paragraph(vec![text("Zażółć "), text("gęślą")])]), doc(vec![said("Zażółć gęślą")])),
        (doc(vec![paragraph(vec![text("pierwsza\ndruga")])]), doc(vec![paragraph(breaks(&["pierwsza", "druga"]))])),
        // A mark does not reach over a space, and marks are written in one order, the link first.
        (
            doc(vec![paragraph(vec![text_with("pogrubione ", &["strong"]), text("reszta")])]),
            doc(vec![paragraph(vec![text_with("pogrubione", &["strong"]), text(" reszta")])]),
        ),
        (doc(vec![paragraph(vec![text_with("  ", &["em"]), text("a")])]), doc(vec![said("a")])),
        (
            doc(vec![paragraph(vec![
                json!({ "type": "text", "text": "a", "marks": [{ "type": "strong" }, { "type": "link", "attrs": { "href": "https://a.b" } }] }),
            ])]),
            doc(vec![paragraph(vec![text_with("a", &["link:https://a.b", "strong"])])]),
        ),
        // An empty paragraph is nothing; so is a line break at the start of a paragraph, and a
        // space before one.
        (
            doc(vec![paragraph(vec![]), paragraph(vec![text("x"), text(" ")]), paragraph(vec![hard_break(), text("y")])]),
            doc(vec![said("x"), said("y")]),
        ),
        (doc(vec![paragraph(vec![text("a "), hard_break(), text("b")])]), doc(vec![paragraph(breaks(&["a", "b"]))])),
        // An address written in text is a link.
        (
            doc(vec![said("zobacz https://example.com/x dziś")]),
            doc(vec![paragraph(vec![text("zobacz "), linked("https://example.com/x", "https://example.com/x"), text(" dziś")])]),
        ),
        // A mention stays a mention; a person TeamHub does not know is text. One behind a line
        // break, one at the start of a tight item, and one of a name with an apostrophe in it too.
        (thanked.clone(), thanked),
        (doc(vec![paragraph(vec![mention("5f0000000000000000000000", "@Nikt Znany")])]), doc(vec![said("@nikt.znany")])),
        same(doc(vec![paragraph(vec![text("abc"), hard_break(), mention(ANNA, "@Anna Nowak")])])),
        same(doc(vec![paragraph(vec![text("abc"), hard_break(), linked("https://a.b/x", "https://a.b/x")])])),
        same(doc(vec![bullet(vec![
            item(vec![paragraph(vec![mention(ANNA, "@Anna Nowak")])]),
            item(vec![paragraph(vec![mention(JAN, "@Jan Kowalski")])]),
        ])])),
        same(doc(vec![paragraph(vec![text("Do "), mention(ONEIL, "@Anna O'Neil"), text("!")])])),
        // Panels stay as they are, of every kind but one `adf.rs` does not write: that is a note.
        // Code in one is code.
        (note.clone(), note),
        (tip.clone(), tip),
        (info.clone(), info),
        (doc(vec![panel("custom", vec![said("x")])]), doc(vec![panel("note", vec![said("x")])])),
        same(doc(vec![panel("info", vec![code(None, "x")])])),
        // The first number of an ordered list is written. Lists of bullets one behind the other
        // are one list in Markdown; two ordered lists keep apart by their two delimiters.
        (doc(vec![json!({ "type": "orderedList", "content": [item(vec![said("a")])] })]), doc(vec![ordered(1, vec![item(vec![said("a")])])])),
        (
            doc(vec![bullet(vec![item(vec![said("a")])]), bullet(vec![item(vec![said("b")])])]),
            doc(vec![bullet(vec![item(vec![said("a")]), item(vec![said("b")])])]),
        ),
        (
            doc(vec![bullet(vec![item(vec![said("a")]), bullet(vec![item(vec![said("b")])])])]),
            doc(vec![bullet(vec![item(vec![said("a"), bullet(vec![item(vec![said("b")])])])])]),
        ),
        same(doc(vec![ordered(3, vec![item(vec![said("x")])]), ordered(1, vec![item(vec![said("a")]), item(vec![said("b")])])])),
        same(doc(vec![bullet(vec![item(vec![said("text"), ordered(3, vec![item(vec![said("x")])])])])])),
        // An item may open with code or with a list, and may hold a list of tasks. An empty item
        // behind a paragraph in an item is written behind a blank line; three empty lists one in
        // another are no rule.
        same(doc(vec![bullet(vec![item(vec![code(None, "x")])])])),
        same(doc(vec![bullet(vec![item(vec![bullet(vec![item(vec![said("b")])])])])])),
        same(doc(vec![bullet(vec![item(vec![said("a"), node("taskList", vec![task("TODO", vec![text("b")])])])])])),
        same(doc(vec![bullet(vec![item(vec![said("a"), bullet(vec![item(vec![blank()])])])])])),
        same(doc(vec![bullet(vec![item(vec![bullet(vec![item(vec![bullet(vec![item(vec![blank()])])])])])])])),
        // Tasks get ids where they had none, and keep their state. A list of tasks under a task
        // stays under it.
        (
            doc(vec![
                json!({ "type": "taskList", "content": [json!({ "type": "taskItem", "attrs": { "state": "DONE" }, "content": [text("a")] })] }),
            ]),
            doc(vec![node("taskList", vec![task("DONE", vec![text("a")])])]),
        ),
        same(doc(vec![node("taskList", vec![task("TODO", vec![text("a")]), node("taskList", vec![task("DONE", vec![text("b")])])])])),
        // The language of code is written as Jira names one.
        (
            doc(vec![json!({ "type": "codeBlock", "attrs": { "language": "Python" }, "content": [text("x = 1")] })]),
            doc(vec![code(Some("python"), "x = 1")]),
        ),
        (
            doc(vec![json!({ "type": "codeBlock", "attrs": { "language": "nie-język!" }, "content": [text("x = 1")] })]),
            doc(vec![code(Some("nie-język"), "x = 1")]),
        ),
        // Code with a space at both ends keeps them.
        same(doc(vec![paragraph(vec![text("x "), text_with(" a ", &["code"]), text(" y")])])),
        // A table keeps no attributes, its first row is its header, and a cell holds one
        // paragraph, which says a space where the cell said nothing. A table with no header row
        // comes back with none: Markdown stands an empty one for it.
        (
            doc(vec![json!({ "type": "table", "attrs": { "isNumberColumnEnabled": true }, "content": [
                row(vec![cell("tableHeader", vec![paragraph(vec![text(" a ")])]), cell("tableHeader", vec![said("b")])]),
                row(vec![cell("tableHeader", vec![said("c")]), cell("tableCell", vec![paragraph(vec![])])]),
            ] })]),
            doc(vec![table(vec![
                row(vec![cell("tableHeader", vec![said("a")]), cell("tableHeader", vec![said("b")])]),
                row(vec![cell("tableCell", vec![said("c")]), cell("tableCell", vec![said(" ")])]),
            ])]),
        ),
        same(doc(vec![table(vec![row(vec![cell("tableCell", vec![said("a")]), cell("tableCell", vec![said("b")])])])])),
        // A heading of a level that is not one is of the nearest that is.
        (doc(vec![heading(7, vec![text("x")])]), doc(vec![heading(6, vec![text("x")])])),
        // A heading keeps the backslash it starts with, and the hashes it ends with; a break in
        // it is a space, since in Markdown a heading is one line.
        same(doc(vec![heading(2, vec![text("\\path\\to\\file")])])),
        same(doc(vec![heading(1, vec![text("&copy; 2026")])])),
        same(doc(vec![heading(1, vec![text("`a`")])])),
        same(doc(vec![heading(1, vec![text("\\")])])),
        same(doc(vec![heading(1, vec![text("###")])])),
        same(doc(vec![heading(1, vec![text("Issue #")])])),
        (doc(vec![heading(1, vec![text("a"), hard_break(), text("b")])]), doc(vec![heading(1, vec![text("a b")])])),
        // What Markdown says as text, or as a code span, comes back as that.
        (
            doc(vec![json!({ "type": "expand", "attrs": { "title": "Szczegóły" }, "content": [said("Treść.")] })]),
            doc(vec![paragraph(vec![text_with("Szczegóły", &["strong"])]), said("Treść.")]),
        ),
        (
            doc(vec![paragraph(vec![text("Stan: "), json!({ "type": "status", "attrs": { "text": "w toku", "color": "neutral" } })])]),
            doc(vec![paragraph(vec![text("Stan: "), text_with("w toku", &["code"])])]),
        ),
        (
            doc(vec![paragraph(vec![text("Do "), json!({ "type": "date", "attrs": { "timestamp": "1706659200000" } })])]),
            doc(vec![said("Do 2024-01-31")]),
        ),
        (
            doc(vec![paragraph(vec![text("Śmieszne "), json!({ "type": "emoji", "attrs": { "shortName": ":grinning:" } })])]),
            doc(vec![said("Śmieszne :grinning:")]),
        ),
        (
            doc(vec![paragraph(vec![json!({ "type": "inlineCard", "attrs": { "url": "https://example.com/card" } })])]),
            doc(vec![paragraph(vec![linked("https://example.com/card", "https://example.com/card")])]),
        ),
        // An external image is a link to it; an attachment is text.
        (
            doc(vec![
                json!({ "type": "mediaSingle", "content": [json!({ "type": "media", "attrs": { "type": "external", "url": "https://example.com/a.png", "alt": "Rysunek" } })] }),
            ]),
            doc(vec![paragraph(vec![linked("Rysunek", "https://example.com/a.png")])]),
        ),
        (
            doc(vec![
                json!({ "type": "mediaSingle", "content": [json!({ "type": "media", "attrs": { "type": "file", "id": "abc", "collection": "x", "__fileName": "raport.pdf" } })] }),
            ]),
            doc(vec![said("[attachment: raport.pdf]")]),
        ),
        // A quote holds no heading, which says the same in bold; a quote in a quote has no border
        // of its own.
        (doc(vec![quote(vec![heading(2, vec![text("x")])])]), doc(vec![quote(vec![paragraph(vec![text_with("x", &["strong"])])])])),
        (doc(vec![quote(vec![said("a"), quote(vec![said("b")])])]), doc(vec![quote(vec![said("a"), said("b")])])),
        (quote_of_code.clone(), quote_of_code),
        // Where a link goes is written as Markdown writes it.
        (doc(vec![paragraph(vec![linked("a", "https://a.b/(x) y")])]), doc(vec![paragraph(vec![linked("a", "https://a.b/%28x%29%20y")])])),
        (rule.clone(), rule),
    ]
}

#[test]
fn what_jira_wrote_comes_back() {
    for (written, back) in from_jira() {
        let markdown = adf_to_markdown(&written);
        let again = markdown_to_adf(&markdown, &who);

        assert!(wrong(&again).is_empty(), "{markdown:?}: {:?}", wrong(&again));
        assert_eq!(without_ids(&again), back, "{markdown:?}");

        // And there it stays: going through once more changes nothing.
        assert_eq!(markdown_to_adf(&adf_to_markdown(&again), &who), again, "{markdown:?}");
    }
}

#[test]
fn what_people_write_here_can_be_changed_here_again() {
    for markdown in [
        "a (**b**) c, **(d)**, *\"e\"* and _f_.",
        "**bold**text and text**bold**",
        "***both*** and **a *b* c** and *a **b** c*",
        "~~gone **bold**~~ `co*de` **`bold code`**",
        "https://example.com/_a_/b?c=d&e=f#g and <https://example.com>",
        "www.example.com, anna@example.com, example.com/a_b_c",
        "[a [b] c](https://example.com/a(b)c) [x](/wiki/y) [z](mailto:a@b.pl)",
        "![a picture](/api/attachments/1) and ![](https://example.com/a.png)",
        "# One\n\n## Two `code`\n\n###### Six\n\nSetext\n===",
        "- a\n  - b\n    1. c\n    2. d\n\n      more\n- e\n\n3. f\n4. g",
        "- [ ] a\n- [x] b **c**\n- [ ] d\n  - [x] e",
        "> a\n> - b\n>\n> > c\n\n> [!WARNING]\n> Careful\n\n> [!NOTE]\n> **So**\n> - a",
        "```\nplain\n```\n\n```Rust ignore\nfn a() {}\n```\n\n    indented\n\n~~~\n```\n~~~",
        "| a | b |\n|---|:-:|\n| `x \\| y` | **z**<br>w |\n|  | [l](https://e.com) |",
        "line one\nline two  \nline three\\\nline four",
        "1 < 2 && 3 > 2; a * b * c; _x; __y; #tag; + z; 1) w; C:\\dir\\file; $x$; ^y^",
        "\\# not a heading\n\n\\- not a list\n\n1\\. not one either\n\n\\> no quote",
        "<b>html</b> &amp; &lt;tag&gt; &nbsp; <!-- note -->\n\n<div>\nblock\n</div>",
        "@anna.nowak, @nobody.known: see WEB-7 😄 :smile: -- --- ...",
        "a\n\n---\n\nb\n\n***\n\nc[^1]\n\n[^1]: note",
        "Zażółć gęślą jaźń — „cytat” … \u{a0}x\u{200b}y",
    ] {
        markdown_to_adf(markdown, &who);
    }
}

#[test]
fn control_characters_do_not_go_to_jira() {
    for markdown in ["a\u{1}b", "<div>\nc\u{2}d\n</div>", "![e\u{3}f](https://example.com/a.png)", "`g\u{4}h`"] {
        let said = write(markdown, &who).to_string();

        assert!(!said.contains("\\u000"), "{markdown:?}: {said}");
    }
}
