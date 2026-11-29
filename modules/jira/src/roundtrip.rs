//! Whether a document of Jira's can be changed here: whether it is the same document after it was
//! written as Markdown and back. What would not be is lost by the first edit.

use hub_core::text::handle_of;
use serde_json::{json, Map, Value};

use crate::adf::adf_to_markdown;
use crate::md::link_target;
use crate::to_adf::markdown_to_adf;

pub fn survives_markdown(document: &Value) -> bool {
    written_over(document, markdown_to_adf(&adf_to_markdown(document), &|_| None))
        .is_some_and(|back| blocks(&document["content"]) == blocks(&back["content"]))
}

/// `document`, which is to stand in place of `original`, with the pictures and files of that one
/// put back where the text here names them. One no longer named is gone. None where it cannot be
/// told which one is meant.
pub fn written_over(original: &Value, mut document: Value) -> Option<Value> {
    let mut held: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();

    for node in pictures(original) {
        let named = blocks(&markdown_to_adf(&adf_to_markdown(&json!({ "type": "doc", "version": 1, "content": [node] })), &|_| None)["content"]);

        if named.is_empty() {
            continue;
        }

        match held.iter_mut().find(|(known, _)| *known == named) {
            Some((_, nodes)) => nodes.push(node.clone()),
            None => held.push((named, vec![node.clone()])),
        }
    }

    for (named, nodes) in held {
        let places = count_of(&document, &named);

        // Fewer than there were, or more: which one of several is not said.
        if nodes.len() > 1 && places != 0 && places != nodes.len() && nodes.iter().any(|node| *node != nodes[0]) {
            return None;
        }

        let mut next = nodes.iter().cycle();

        put_back(&mut document, &named, &mut || next.next().cloned().unwrap_or_default());
    }

    Some(document)
}

fn pictures(node: &Value) -> Vec<&Value> {
    if matches!(kind(node), "mediaSingle" | "mediaGroup") {
        return vec![node];
    }

    node["content"].as_array().into_iter().flatten().flat_map(pictures).collect()
}

fn names(node: &Value, named: &[Value]) -> bool {
    kind(node) == "paragraph" && block(node).is_some_and(|said| *named == [said])
}

fn count_of(node: &Value, named: &[Value]) -> usize {
    node["content"].as_array().into_iter().flatten().map(|child| if names(child, named) { 1 } else { count_of(child, named) }).sum()
}

fn put_back(node: &mut Value, named: &[Value], next: &mut dyn FnMut() -> Value) {
    for child in node["content"].as_array_mut().into_iter().flatten() {
        if names(child, named) {
            *child = next();
        } else if child.get("content").is_some() {
            put_back(child, named, next);
        }
    }
}

fn kind(node: &Value) -> &str {
    node["type"].as_str().unwrap_or_default()
}

fn text_of(node: &Value, name: &str) -> String {
    node["attrs"][name].as_str().unwrap_or_default().to_string()
}

fn inline_text(node: &Value) -> Option<String> {
    Some(match kind(node) {
        "text" => node["text"].as_str().unwrap_or_default().to_string(),
        "hardBreak" => "\n".to_string(),
        // Who is meant is found by the handle again.
        "mention" => {
            let name = text_of(node, "text");
            let name = name.trim_start_matches('@').trim();

            format!("@{}", handle_of(if name.is_empty() { node["attrs"]["id"].as_str().unwrap_or_default() } else { name }))
        }
        "emoji" => Some(text_of(node, "text")).filter(|text| !text.is_empty()).unwrap_or_else(|| text_of(node, "shortName")),
        "inlineCard" => text_of(node, "url"),
        _ => return None,
    })
}

/// The marks on a text: their kinds, and where a link goes.
fn marks(node: &Value) -> Vec<String> {
    let mut found: Vec<String> = node["marks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|mark| match kind(mark) {
            "link" => format!("link {}", link_target(mark["attrs"]["href"].as_str().unwrap_or_default())),
            other => other.to_string(),
        })
        .collect();

    if kind(node) == "inlineCard" {
        found.push(format!("link {}", link_target(&text_of(node, "url"))));
    }

    // Code is under no other mark but a link.
    if found.iter().any(|mark| mark == "code") {
        found.retain(|mark| mark == "code" || mark.starts_with("link "));
    }

    found.sort();
    found.dedup();
    found
}

/// Stands for what is no text, such as a date.
const OTHER: &str = "other";

/// What a paragraph says: runs of characters under the same marks. Which marks a space is under
/// shows nowhere, and neither does a space at an end.
fn inline(nodes: &[&Value]) -> Vec<Value> {
    let mut runs: Vec<(String, Vec<String>)> = Vec::new();
    let is_other = |marks: &[String]| marks.first().is_some_and(|mark| mark.starts_with(OTHER));

    for node in nodes {
        let Some(text) = inline_text(node) else {
            runs.push((format!("{} {}", kind(node), node["attrs"]), vec![OTHER.to_string()]));
            continue;
        };
        let marks = marks(node);

        for character in text.chars().map(|character| if character == '\u{a0}' { ' ' } else { character }) {
            let under = if character.is_whitespace() && !marks.iter().any(|mark| mark == "code") { Vec::new() } else { marks.clone() };

            match runs.last_mut() {
                Some((run, known)) if *known == under => run.push(character),
                _ => runs.push((character.to_string(), under)),
            }
        }
    }

    // An address is a link by itself.
    for (text, marks) in &mut runs {
        marks.retain(|mark| mark.strip_prefix("link ").is_none_or(|target| target != link_target(text)));
    }

    let mut joined: Vec<(String, Vec<String>)> = Vec::new();

    for (text, marks) in runs {
        match joined.last_mut() {
            Some((before, known)) if *known == marks && !is_other(&marks) => before.push_str(&text),
            _ => joined.push((text, marks)),
        }
    }

    let mut runs = joined;

    if let Some((first, _)) = runs.first_mut().filter(|(_, marks)| marks.is_empty()) {
        *first = first.trim_start().to_string();
    }

    if let Some((last, _)) = runs.last_mut().filter(|(_, marks)| marks.is_empty()) {
        *last = last.trim_end().to_string();
    }

    // Nor does a space a line ends with.
    for (text, _) in runs.iter_mut().filter(|(_, marks)| marks.is_empty()) {
        while text.contains(" \n") {
            *text = text.replace(" \n", "\n");
        }
    }

    runs.into_iter().filter(|(text, _)| !text.is_empty()).map(|(text, marks)| json!([text, marks])).collect()
}

fn is_inline(node: &Value) -> bool {
    inline_text(node).is_some() || matches!(kind(node), "status" | "date" | "placeholder" | "mediaInline" | "inlineExtension")
}

fn blocks(content: &Value) -> Vec<Value> {
    let mut found = Vec::new();
    let mut run: Vec<&Value> = Vec::new();
    let close = |run: &mut Vec<&Value>, found: &mut Vec<Value>| {
        let text = inline(&std::mem::take(run));

        if !text.is_empty() {
            found.push(json!({ "paragraph": text }));
        }
    };

    for node in content.as_array().into_iter().flatten() {
        if is_inline(node) {
            run.push(node);
            continue;
        }

        close(&mut run, &mut found);
        found.extend(block(node));
    }

    close(&mut run, &mut found);
    found
}

fn block(node: &Value) -> Option<Value> {
    let attrs = &node["attrs"];
    let plain = || -> String { node["content"].as_array().into_iter().flatten().filter_map(|text| text["text"].as_str()).collect() };
    let mut shape = Map::new();

    match kind(node) {
        "paragraph" | "heading" => {
            let content: Vec<&Value> = node["content"].as_array().into_iter().flatten().collect();
            let text = inline(&content);

            if text.is_empty() {
                return None;
            }

            shape.insert(if kind(node) == "heading" { format!("heading {}", attrs["level"]) } else { "paragraph".to_string() }, json!(text));
        }
        "codeBlock" => {
            shape.insert("code".to_string(), json!([text_of(node, "language").to_lowercase(), plain().trim_matches('\n')]));
        }
        "blockCard" => {
            shape.insert("paragraph".to_string(), json!(inline(&[&json!({ "type": "inlineCard", "attrs": attrs })])));
        }
        other => {
            let said = match other {
                "orderedList" => format!("{other} {}", attrs["order"].as_u64().unwrap_or(1)),
                "taskItem" => format!("{other} {}", text_of(node, "state")),
                "panel" => format!("{other} {}", text_of(node, "panelType")),
                "tableCell" | "tableHeader" => {
                    format!("{other} {} {}", attrs["colspan"].as_u64().unwrap_or(1), attrs["rowspan"].as_u64().unwrap_or(1))
                }
                "doc" | "bulletList" | "listItem" | "taskList" | "blockquote" | "rule" | "table" | "tableRow" => other.to_string(),
                _ => format!("{other} {attrs}"),
            };

            shape.insert(said, json!(blocks(&node["content"])));
        }
    }

    // How it stands: aligned, indented, wide.
    let marks = marks(node);

    if !marks.is_empty() {
        shape.insert("marks".to_string(), json!(marks));
    }

    Some(Value::Object(shape))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Value {
        json!({ "type": "text", "text": text })
    }

    fn marked(content: &str, marks: &[&str]) -> Value {
        json!({ "type": "text", "text": content, "marks": marks.iter().map(|mark| json!({ "type": mark })).collect::<Vec<_>>() })
    }

    fn node(kind: &str, content: Vec<Value>) -> Value {
        json!({ "type": kind, "attrs": { "localId": "x" }, "content": content })
    }

    fn paragraph(said: &str) -> Value {
        node("paragraph", vec![text(said)])
    }

    fn cell(content: Vec<Value>) -> Value {
        json!({ "type": "tableCell", "attrs": { "background": "", "colwidth": [120] }, "content": content })
    }

    fn survives(content: Vec<Value>) -> bool {
        survives_markdown(&json!({ "type": "doc", "version": 1, "content": content }))
    }

    #[test]
    fn what_people_usually_write_can_be_changed_here() {
        assert!(survives(vec![]));
        assert!(survives(vec![
            json!({ "type": "heading", "attrs": { "level": 2 }, "content": [text("Steps to reproduce")] }),
            paragraph("Open the cart. # 2 * 3 = 6, a_b and _c_ [x] &amp; <b>"),
            node("paragraph", vec![]),
            node(
                "paragraph",
                vec![
                    text("A "),
                    marked("bold ", &["strong"]),
                    marked("both", &["em", "strong"]),
                    text(" and "),
                    marked("code_x*", &["code"]),
                    json!({ "type": "hardBreak" }),
                    text("next, "),
                    marked("gone", &["strike"]),
                    text("."),
                ]
            ),
            node(
                "paragraph",
                vec![
                    json!({ "type": "mention", "attrs": { "id": "1", "text": "@Anna Nowak", "accessLevel": "" } }),
                    text(" see "),
                    json!({ "type": "inlineCard", "attrs": { "url": "https://example.com/a" } }),
                    text(" "),
                    json!({ "type": "text", "text": "docs", "marks": [{ "type": "link", "attrs": { "href": "https://example.com/a b" } }] }),
                    json!({ "type": "emoji", "attrs": { "shortName": ":smile:", "id": "1f604", "text": "😄" } }),
                    text(" "),
                ]
            ),
            node(
                "bulletList",
                vec![
                    node(
                        "listItem",
                        vec![
                            paragraph("one"),
                            json!({ "type": "orderedList", "attrs": { "order": 1 }, "content": [node("listItem", vec![paragraph("deep")])] })
                        ]
                    ),
                    node("listItem", vec![paragraph("two"), paragraph("more")]),
                ]
            ),
            node("taskList", vec![json!({ "type": "taskItem", "attrs": { "localId": "a", "state": "DONE" }, "content": [text("done")] })]),
            json!({ "type": "codeBlock", "attrs": { "language": "javascript" }, "content": [text("let a = 1;\n\nb();")] }),
            json!({ "type": "panel", "attrs": { "panelType": "warning" }, "content": [paragraph("Careful")] }),
            node("blockquote", vec![paragraph("Said")]),
            node("rule", vec![]),
            json!({ "type": "table", "attrs": { "isNumberColumnEnabled": false, "layout": "default", "localId": "t" }, "content": [
                node("tableRow", vec![json!({ "type": "tableHeader", "attrs": {}, "content": [paragraph("Name")] }), json!({ "type": "tableHeader", "attrs": {}, "content": [paragraph("Value")] })]),
                node("tableRow", vec![cell(vec![paragraph("a | b")]), cell(vec![node("paragraph", vec![])])]),
            ] }),
            paragraph("See https://example.com/a?b=c, then go on"),
            paragraph("End"),
        ]));
    }

    #[test]
    fn what_an_edit_would_lose_cannot() {
        let table = |inside: Vec<Value>| {
            node(
                "table",
                vec![node("tableRow", vec![json!({ "type": "tableHeader", "content": [paragraph("Name")] })]), node("tableRow", vec![cell(inside)])],
            )
        };

        assert!(survives(vec![table(vec![paragraph("a")])]));

        for lost in [
            json!({ "type": "extension", "attrs": { "extensionKey": "toc" } }),
            json!({ "type": "expand", "attrs": { "title": "More" }, "content": [paragraph("Inside")] }),
            node("layoutSection", vec![node("layoutColumn", vec![paragraph("Left")])]),
            node("decisionList", vec![node("decisionItem", vec![text("Yes")])]),
            node("paragraph", vec![json!({ "type": "status", "attrs": { "text": "DONE", "color": "green" } })]),
            node("paragraph", vec![json!({ "type": "date", "attrs": { "timestamp": "1700000000000" } })]),
            node("paragraph", vec![marked("under", &["underline"])]),
            node("paragraph", vec![json!({ "type": "text", "text": "red", "marks": [{ "type": "textColor", "attrs": { "color": "#ff0000" } }] })]),
            node("paragraph", vec![json!({ "type": "text", "text": "2", "marks": [{ "type": "subsup", "attrs": { "type": "sup" } }] })]),
            json!({ "type": "paragraph", "marks": [{ "type": "alignment", "attrs": { "align": "center" } }], "content": [text("Middle")] }),
            table(vec![node("bulletList", vec![node("listItem", vec![paragraph("a")]), node("listItem", vec![paragraph("b")])])]),
            table(vec![paragraph("one"), paragraph("two")]),
            node("table", vec![node("tableRow", vec![json!({ "type": "tableHeader", "attrs": { "colspan": 2 }, "content": [paragraph("Name")] })])]),
            // Marks and addresses Markdown has no way to write where they stand.
            node("paragraph", vec![text("a"), marked("(b)", &["strong"]), text("c")]),
            node("paragraph", vec![text("https://x.com/_a_/b")]),
        ] {
            assert!(!survives(vec![paragraph("Before"), lost.clone()]), "{lost}");
        }
    }

    fn picture(id: &str, name: &str) -> Value {
        json!({ "type": "mediaSingle", "attrs": { "layout": "align-start" }, "content": [
            { "type": "media", "attrs": { "id": id, "type": "file", "collection": "", "alt": name, "width": 10, "height": 20 } }
        ] })
    }

    fn document(content: Vec<Value>) -> Value {
        json!({ "type": "doc", "version": 1, "content": content })
    }

    fn edited(original: &Value, edit: impl Fn(String) -> String) -> Option<Value> {
        written_over(original, markdown_to_adf(&edit(adf_to_markdown(original)), &|_| None))
    }

    #[test]
    fn lines_broken_anywhere_in_a_paragraph_survive() {
        assert!(survives(vec![paragraph("The end.\n")]));
        assert!(survives(vec![paragraph("\nThe start\n\nand the end\n\n")]));
        assert!(survives(vec![node("paragraph", vec![marked("Bold\n", &["strong"]), text("\n "), json!({ "type": "hardBreak" })])]));
        assert!(survives(vec![node(
            "paragraph",
            vec![marked("Bold", &["strong"]), json!({ "type": "hardBreak", "marks": [{ "type": "strong" }] }), text("plain")]
        )]));
        assert!(survives(vec![paragraph("\n"), paragraph("List: \n  - one\n    - two\n1. three")]));
        assert!(!adf_to_markdown(&document(vec![paragraph("The end.\n")])).contains('\\'));
    }

    #[test]
    fn pictures_stay_where_the_text_names_them() {
        let original = document(vec![
            paragraph("Before"),
            picture("1", "a_shot [1].png"),
            node("bulletList", vec![node("listItem", vec![paragraph("In a list"), picture("2", "b.png")])]),
            node("blockquote", vec![picture("3", "c.png")]),
            node("mediaGroup", vec![json!({ "type": "media", "attrs": { "id": "4", "type": "file", "collection": "" } })]),
        ]);

        assert!(survives_markdown(&original));

        let changed = edited(&original, |text| text.replace("Before", "After")).unwrap();

        assert_eq!(pictures(&changed), pictures(&original));
        assert!(changed.to_string().contains("After"));

        // One that is taken out of the text is taken out.
        let fewer = edited(&original, |text| text.replace("\\[attachment: b.png\\]", "")).unwrap();

        assert_eq!(pictures(&fewer).len(), 3);
        assert!(!fewer.to_string().contains("b.png"));
    }

    #[test]
    fn of_pictures_that_share_a_name_all_stay_or_none() {
        let original = document(vec![picture("1", "image.png"), paragraph("Between"), picture("2", "image.png")]);
        let named = "\\[attachment: image.png\\]";

        assert!(survives_markdown(&original));
        assert_eq!(pictures(&edited(&original, |text| text.replace("Between", "Among")).unwrap()), pictures(&original));
        assert!(pictures(&edited(&original, |_| "Nothing".into()).unwrap()).is_empty());
        assert_eq!(edited(&original, |text| text.replacen(named, "", 1)), None);
    }
}
