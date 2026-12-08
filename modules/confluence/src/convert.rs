//! Confluence storage format to Markdown.
//!
//! The storage format is XHTML with Confluence's own elements (`ac:` for macros, links and
//! tasks, `ri:` for what they point at). The parser here is small and forgiving: it never
//! fails, tags it does not know are dropped and their text is kept.
//!
//! What the Markdown has no exact form for, so that `to_storage` could not write it back as it
//! was, is locked: a macro other than code, noformat and the four panels (or one of those with
//! parameters the Markdown does not carry), a status, a Jira issue, a mention, a link to an
//! attachment or an anchor, an attachment image, an emoticon, a date and a page layout. The
//! storage of a locked element is kept exactly as written, under its hash ([`locked_id`]), and
//! the Markdown names it by that hash only:
//!
//! - inline, and wherever a block cannot stand (in a table cell), as a link:
//!   `[readable text](confluence-locked:name:hash)`;
//! - as a block, as a fenced block whose info string is `confluence-locked:name:hash` and whose
//!   content is a readable rendering of the element, there to be read and searched.
//!
//! `to_storage` writes a locked element back byte for byte, and only from the storage kept for
//! the page: the Markdown never carries storage, so typing a marker cannot put any in.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use hub_core::keys::is_project_key;
use hub_core::text::fold;
use sha2::{Digest, Sha256};

/// What a locked element's link target and fenced block info string start with.
pub const LOCKED: &str = "confluence-locked";

/// Stands for a line break inside inline text until the surrounding block decides how to write it.
const BREAK: char = '\u{e000}';
/// Elements nested deeper than this are flattened into their parent.
const MAX_DEPTH: usize = 100;

const VOID: &[&str] = &["br", "hr", "img", "col", "input", "meta", "link", "wbr", "area", "base", "embed", "source", "track", "param"];
const CONTAINERS: &[&str] = &[
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "aside",
    "nav",
    "figure",
    "figcaption",
    "details",
    "summary",
    "address",
    "dl",
    "dt",
    "dd",
    "center",
    "form",
    "fieldset",
    "body",
    "html",
    "tbody",
    "thead",
    "tfoot",
    "tr",
    "td",
    "th",
    "li",
    "ac:layout",
    "ac:layout-section",
    "ac:layout-cell",
    "ac:rich-text-body",
    "ac:adf-content",
    "ac:task",
    "ac:task-body",
];
const HIDDEN: &[&str] = &[
    "ac:parameter",
    "ac:placeholder",
    "ac:task-id",
    "ac:task-uuid",
    "ac:task-status",
    "ac:adf-attribute",
    "ac:adf-fallback",
    "script",
    "style",
    "head",
    "title",
    "colgroup",
    "caption",
];
const CODE: &[&str] = &["code", "tt", "kbd", "samp", "var"];
/// Elements whose look the Markdown drops while keeping their text.
const FORMATTING: &[&str] = &["u", "sup", "sub", "ins", "mark", "font", "big", "small"];
pub(crate) const UNSAFE_SCHEMES: &[&str] = &["javascript:", "vbscript:", "data:"];
/// The panels Markdown holds as a quote that opens with the bold label, and the macro of each.
pub(crate) const PANELS: [(&str, &str); 4] = [("Info", "info"), ("Note", "note"), ("Warning", "warning"), ("Tip", "tip")];

/// Something of a page that the Markdown does not carry, so that writing the page back from its
/// Markdown would lose it. Locked elements are not losses: they are written back as they were.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WriteBackLoss {
    /// Underline, colour, alignment, superscript and other looks the Markdown has no form for.
    Formatting,
    /// Table cells that span more than one column or row.
    MergedCells,
    /// More than one paragraph, or a list or a block, in a table cell, which a Markdown table
    /// holds as a single line.
    CellStructure,
    /// Inline comments (`ac:inline-comment-marker`): the Markdown keeps the text they mark, and
    /// Confluence resolves a comment whose marker is gone.
    InlineComments,
    /// Written back and read again, the page does not come out as it went in.
    Inexact,
}

/// A page converted to Markdown, with the storage of its locked elements.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Converted {
    pub markdown: String,
    /// The storage of each locked element, exactly as written, by its [`locked_id`].
    pub locked: BTreeMap<String, String>,
    /// What the Markdown drops (see [`WriteBackLoss`]); [`WriteBackLoss::Inexact`] is decided by
    /// `to_storage::write_back_losses`, which writes the page back to find out.
    pub losses: BTreeSet<WriteBackLoss>,
}

/// The name a locked element is kept under: the hash of its storage, so the same element is
/// the same name on every import.
pub fn locked_id(storage: &str) -> String {
    Sha256::digest(storage.as_bytes()).iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Text(String),
    /// A CDATA section: text exactly as written.
    Raw(String),
    Element(Element),
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<Node>,
    /// Where the element is written in the source, from its `<` to the end of its closing tag
    /// (or to where it ended without one).
    span: Range<usize>,
    /// Whether the element ended with its own closing tag, or closed itself.
    closed: bool,
}

impl Element {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|element| element.name == name)
    }

    /// The value of the macro parameter `name` (`<ac:parameter ac:name="...">`).
    fn parameter(&self, name: &str) -> Option<String> {
        self.elements()
            .find(|element| element.name == "ac:parameter" && element.attribute("ac:name") == Some(name))
            .map(|element| plain_text(&element.children))
            .filter(|value| !value.is_empty())
    }

    /// Whether a link (`a` or `ac:link`) is somewhere inside the element.
    fn holds_link(&self) -> bool {
        self.elements().any(|child| matches!(child.name.as_str(), "a" | "ac:link") || child.holds_link())
    }

    fn holds_inline_comment(&self) -> bool {
        self.elements().any(|child| child.name == "ac:inline-comment-marker" || child.holds_inline_comment())
    }

    /// Whether every parameter of the macro is one of `known`.
    fn parameters_within(&self, known: &[&str]) -> bool {
        self.elements().filter(|element| element.name == "ac:parameter").all(|parameter| parameter.attribute("ac:name").is_some_and(|name| known.contains(&name)))
    }
}

// ---------- parsing ----------

fn named_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{a0}",
        "ndash" => "–",
        "mdash" => "—",
        "hellip" => "…",
        "laquo" => "«",
        "raquo" => "»",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "bdquo" => "„",
        "sbquo" => "‚",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "deg" => "°",
        "euro" => "€",
        "pound" => "£",
        "sect" => "§",
        "para" => "¶",
        "times" => "×",
        "divide" => "÷",
        "plusmn" => "±",
        "micro" => "µ",
        "middot" => "·",
        "bull" => "•",
        "rarr" => "→",
        "larr" => "←",
        "uarr" => "↑",
        "darr" => "↓",
        "harr" => "↔",
        "le" => "≤",
        "ge" => "≥",
        "ne" => "≠",
        "frac12" => "½",
        "oacute" => "ó",
        "Oacute" => "Ó",
        "shy" => "",
        "zwnj" | "zwj" => "",
        _ => return None,
    })
}

/// Replaces `&name;`, `&#123;` and `&#x7b;`; what is not an entity stays as written.
fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }

    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;

    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start..];

        let end = rest[1..].find(|character: char| !(character.is_ascii_alphanumeric() || character == '#')).map(|index| index + 1);
        let replacement = end.filter(|end| rest[*end..].starts_with(';') && *end <= 12).and_then(|end| {
            let name = &rest[1..end];
            let character = if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32).map(String::from)
            } else if let Some(decimal) = name.strip_prefix('#') {
                decimal.parse::<u32>().ok().and_then(char::from_u32).map(String::from)
            } else {
                named_entity(name).map(String::from)
            };

            character.map(|character| (character, end + 1))
        });

        match replacement {
            Some((character, consumed)) => {
                decoded.push_str(&character);
                rest = &rest[consumed..];
            }
            None => {
                decoded.push('&');
                rest = &rest[1..];
            }
        }
    }

    decoded.push_str(rest);

    decoded
}

/// The index of the `>` that ends the tag starting at the beginning of `text`, skipping quoted values.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;

    for (index, character) in text.char_indices() {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), close) if open == close => quote = None,
            (None, '>') => return Some(index),
            _ => {}
        }
    }

    None
}

fn parse_attributes(text: &str) -> Vec<(String, String)> {
    let mut attributes = Vec::new();
    let mut rest = text.trim_start();

    while !rest.is_empty() {
        let name_end = rest.find(|character: char| character.is_whitespace() || character == '=').unwrap_or(rest.len());
        let name = rest[..name_end].trim_end_matches('/').to_lowercase();
        rest = rest[name_end..].trim_start();

        let value = match rest.strip_prefix('=') {
            Some(after) => {
                let after = after.trim_start();
                let (value, remaining) = match after.chars().next() {
                    Some(quote @ ('"' | '\'')) => match after[1..].find(quote) {
                        Some(end) => (&after[1..end + 1], &after[end + 2..]),
                        None => (&after[1..], ""),
                    },
                    _ => {
                        let end = after.find(char::is_whitespace).unwrap_or(after.len());

                        (&after[..end], &after[end..])
                    }
                };
                rest = remaining.trim_start();

                decode_entities(value)
            }
            None => String::new(),
        };

        if !name.is_empty() {
            attributes.push((name, value));
        }
    }

    attributes
}

/// Whether markup is whole: every tag closed in order, no stray closing tag, no `<` that opens
/// nothing, and no unterminated CDATA section or comment. Storage from Confluence always is.
fn balanced(markup: &str) -> bool {
    let mut open: Vec<String> = Vec::new();
    let mut rest = markup;

    while let Some(start) = rest.find('<') {
        rest = &rest[start..];

        if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let Some(end) = after.find("]]>") else { return false };
            rest = &after[end + 3..];
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else { return false };
            rest = &after[end + 3..];
        } else if let Some(after) = rest.strip_prefix("</") {
            let Some(end) = after.find('>') else { return false };

            if open.pop().as_deref() != Some(after[..end].trim().to_lowercase().as_str()) {
                return false;
            }

            rest = &after[end + 1..];
        } else if rest[1..].starts_with(|character: char| character.is_ascii_alphabetic()) {
            let Some(end) = tag_end(rest) else { return false };
            let inner = &rest[1..end];
            let name = inner.trim_end_matches('/').split_whitespace().next().unwrap_or("").to_lowercase();

            if !inner.ends_with('/') && !VOID.contains(&name.as_str()) {
                open.push(name);
            }

            rest = &rest[end + 1..];
        } else {
            return false;
        }
    }

    open.is_empty()
}

/// Closes the innermost open element called `name`, written at `tag` in the source, and every
/// element opened inside it, which end where the closing tag starts.
fn close(stack: &mut Vec<Element>, name: &str, tag: Range<usize>) {
    let Some(depth) = stack.iter().rposition(|element| element.name == name).filter(|depth| *depth > 0) else {
        return;
    };

    while stack.len() > depth {
        let Some(mut finished) = stack.pop() else { break };
        finished.closed = stack.len() == depth;
        finished.span.end = if finished.closed { tag.end } else { tag.start };

        if let Some(parent) = stack.last_mut() {
            parent.children.push(Node::Element(finished));
        }
    }
}

fn parse(input: &str) -> Vec<Node> {
    let mut stack = vec![Element::default()];
    let mut rest = input;
    let offset = |part: &str| input.len() - part.len();

    let push = |stack: &mut Vec<Element>, node: Node| {
        if let Some(top) = stack.last_mut() {
            top.children.push(node);
        }
    };

    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let end = after.find("]]>");
            push(&mut stack, Node::Raw(after[..end.unwrap_or(after.len())].to_string()));
            rest = end.map_or("", |end| &after[end + 3..]);
        } else if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |end| &after[end + 3..]);
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            rest = rest.find('>').map_or("", |end| &rest[end + 1..]);
        } else if let Some(after) = rest.strip_prefix("</") {
            let start = offset(rest);
            let end = after.find('>');
            let remaining = end.map_or("", |end| &after[end + 1..]);
            close(&mut stack, after[..end.unwrap_or(after.len())].trim().to_lowercase().as_str(), start..offset(remaining));
            rest = remaining;
        } else if rest.starts_with('<') && rest[1..].starts_with(|character: char| character.is_ascii_alphabetic()) {
            let Some(end) = tag_end(rest) else {
                push(&mut stack, Node::Text(decode_entities(rest)));
                break;
            };
            let start = offset(rest);
            let inner = &rest[1..end];
            let self_closing = inner.ends_with('/');
            let inner = inner.trim_end_matches('/');
            let name_end = inner.find(char::is_whitespace).unwrap_or(inner.len());
            let element = Element {
                name: inner[..name_end].to_lowercase(),
                attributes: parse_attributes(&inner[name_end..]),
                children: Vec::new(),
                span: start..start + end + 1,
                closed: self_closing || VOID.contains(&inner[..name_end].to_lowercase().as_str()),
            };

            if element.closed || stack.len() > MAX_DEPTH {
                push(&mut stack, Node::Element(element));
            } else {
                stack.push(element);
            }

            rest = &rest[end + 1..];
        } else {
            // The first character is text even when it is a `<` that opens no tag.
            let first = rest.chars().next().map_or(1, char::len_utf8);
            let end = rest[first..].find('<').map_or(rest.len(), |index| index + first);
            push(&mut stack, Node::Text(decode_entities(&rest[..end])));
            rest = &rest[end..];
        }
    }

    while stack.len() > 1 {
        let Some(mut finished) = stack.pop() else { break };
        finished.span.end = input.len();

        if let Some(parent) = stack.last_mut() {
            parent.children.push(Node::Element(finished));
        }
    }

    stack.pop().map(|root| root.children).unwrap_or_default()
}

// ---------- text ----------

/// The text of the nodes without any markup, with runs of white space collapsed.
fn plain_text(nodes: &[Node]) -> String {
    fn collect(nodes: &[Node], text: &mut String) {
        for node in nodes {
            match node {
                Node::Text(part) | Node::Raw(part) => text.push_str(part),
                Node::Element(element) if element.name == "br" => text.push(' '),
                Node::Element(element) => collect(&element.children, text),
            }
        }
    }

    let mut text = String::new();
    collect(nodes, &mut text);

    text.split(|character: char| character.is_whitespace() || character == '\u{a0}').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The text of the nodes exactly as written, for code.
fn raw_text(nodes: &[Node]) -> String {
    let mut text = String::new();

    for node in nodes {
        match node {
            Node::Text(part) | Node::Raw(part) => text.push_str(part),
            Node::Element(element) if element.name == "br" => text.push('\n'),
            Node::Element(element) => text.push_str(&raw_text(&element.children)),
        }
    }

    text
}

fn looks_like_entity(rest: &str) -> bool {
    let name = rest.chars().take_while(|character| character.is_ascii_alphanumeric() || *character == '#').count();

    name > 0 && rest[name..].starts_with(';')
}

/// Appends prose to inline Markdown: white space collapses, and characters that would start
/// formatting are escaped.
fn push_text(buffer: &mut String, text: &str) {
    let mut previous: Option<char> = None;

    for (index, character) in text.char_indices() {
        let rest = &text[index + character.len_utf8()..];

        if character.is_whitespace() || character == '\u{a0}' {
            if !buffer.ends_with(' ') && !buffer.ends_with(BREAK) {
                buffer.push(' ');
            }
        } else {
            let escape = match character {
                '\\' | '*' | '`' | '[' | ']' | '<' => true,
                '_' => !(previous.is_some_and(char::is_alphanumeric) && rest.starts_with(char::is_alphanumeric)),
                '&' => looks_like_entity(rest),
                '~' => rest.starts_with('~') || previous == Some('~'),
                _ => false,
            };

            if escape {
                buffer.push('\\');
            }

            buffer.push(character);
        }

        previous = Some(character);
    }
}

/// Appends already formatted inline Markdown without doubling the space at the seam.
fn push_markdown(buffer: &mut String, markdown: &str) {
    // A `!` right before a link would make the link an image.
    if markdown.starts_with('[') && buffer.ends_with('!') && !buffer.ends_with("\\!") {
        buffer.insert(buffer.len() - 1, '\\');
    }

    if (buffer.ends_with(' ') || buffer.ends_with(BREAK)) && markdown.starts_with(' ') {
        buffer.push_str(&markdown[1..]);
    } else {
        buffer.push_str(markdown);
    }
}

/// Wraps inline Markdown in an emphasis marker, keeping surrounding spaces outside of it.
fn wrap(inner: &str, marker: &str) -> String {
    let trimmed = inner.trim_matches(|character: char| character == ' ' || character == BREAK);
    let wrapped_already = trimmed
        .strip_prefix(marker)
        .and_then(|rest| rest.strip_suffix(marker))
        .is_some_and(|core| !core.is_empty() && !core.starts_with('*') && !core.ends_with('*') && !core.contains(marker));

    if trimmed.is_empty() || wrapped_already {
        return inner.to_string();
    }

    let lead = if inner.starts_with(' ') { " " } else { "" };
    let trail = if inner.ends_with(' ') { " " } else { "" };

    format!("{lead}{marker}{trimmed}{marker}{trail}")
}

fn code_span(code: &str) -> String {
    let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut longest = 0;
    let mut run = 0;

    for character in code.chars() {
        run = if character == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }

    // The span is delimited by a run of backticks longer than any inside it.
    let fence = "`".repeat(longest + 1);

    if code.is_empty() {
        String::new()
    } else if longest > 0 {
        format!("{fence} {code} {fence}")
    } else {
        format!("`{code}`")
    }
}

/// Appends a code span. Right after another one it is set apart by a space: glued together,
/// the two would read as a single span.
fn push_code(buffer: &mut String, code: &str) {
    let span = code_span(code);

    if !span.is_empty() && buffer.ends_with('`') && !buffer.ends_with("\\`") {
        buffer.push(' ');
    }

    buffer.push_str(&span);
}

fn link_target(href: &str) -> Option<String> {
    let href = href.trim();
    let lower = href.to_lowercase();

    if href.is_empty() || UNSAFE_SCHEMES.iter().any(|scheme| lower.starts_with(scheme)) {
        return None;
    }

    Some(href.replace(' ', "%20").replace('(', "%28").replace(')', "%29").replace('<', "%3C").replace('>', "%3E"))
}

fn escaped(text: &str) -> String {
    let mut buffer = String::new();
    push_text(&mut buffer, text);

    buffer.trim().to_string()
}

/// The address of an image, when it is one on the web (and not an attachment of the page).
fn web_image(source: Option<&str>) -> Option<String> {
    source.map(str::trim).filter(|source| source.starts_with("https://") || source.starts_with("http://")).and_then(link_target)
}

fn image_name<'a>(alt: Option<&'a str>, filename: Option<&'a str>) -> &'a str {
    alt.map(str::trim).filter(|alt| !alt.is_empty()).or(filename).unwrap_or("image")
}

fn image(source: Option<&str>, alt: Option<&str>, filename: Option<&str>) -> String {
    let name = image_name(alt, filename);

    match web_image(source) {
        Some(url) => format!("![{}]({url})", escaped(name)),
        // An attachment stays in Confluence; what remains here is its name.
        None => format!("*(image: {})*", escaped(name)),
    }
}

/// Whether a page title or a link text can stand inside `[[...]]`.
fn fits_wiki_link(text: &str) -> bool {
    !text.contains("]]") && !text.contains("[[") && !text.contains('|')
}

fn link_label(element: &Element) -> Option<String> {
    element
        .child("ac:plain-text-link-body")
        .or_else(|| element.child("ac:link-body"))
        .map(|body| plain_text(&body.children))
        .filter(|label| !label.is_empty())
}

/// `<ac:link>`: a link to a page becomes `[[Title]]`, anything else keeps its text.
fn confluence_link(element: &Element) -> String {
    let label = link_label(element);

    if let Some(title) =
        element.child("ri:page").and_then(|page| page.attribute("ri:content-title")).map(str::trim).filter(|title| !title.is_empty() && fits_wiki_link(title))
    {
        let space = element.child("ri:page").and_then(|page| page.attribute("ri:space-key")).filter(|key| is_project_key(key));
        let target = match space {
            Some(space) => format!("{space}:{title}"),
            None => title.to_string(),
        };

        return match label.filter(|label| fits_wiki_link(label) && fold(label) != fold(title)) {
            Some(label) => format!("[[{target}|{label}]]"),
            None => format!("[[{target}]]"),
        };
    }

    escaped(&link_fallback(element, label))
}

/// The text left of a link that is not to a page: its own text, or the name of what it points at.
fn link_fallback(element: &Element, label: Option<String>) -> String {
    let fallback = element
        .elements()
        .find_map(|target| target.attribute("ri:content-title").or_else(|| target.attribute("ri:filename")).or_else(|| target.attribute("ri:value")));

    label.or_else(|| fallback.map(String::from)).unwrap_or_default()
}

/// The space and the title `[[...]]` names: `SPACE:Title` when the text before the first `:`
/// reads as a space key and a title follows, the whole text as a title otherwise.
pub(crate) fn wiki_link_target(whole: &str) -> (Option<&str>, &str) {
    match whole.split_once(':') {
        Some((prefix, title)) if is_project_key(prefix.trim()) && !title.trim().is_empty() => (Some(prefix.trim()), title.trim()),
        _ => (None, whole),
    }
}

/// Whether `[[...]]` says everything the `<ac:link>` says: a page by its title, in no space or
/// in one whose key reads as a space key here, with no anchor or look of its own, and a text
/// with no formatting. A title in no space that would read back as `SPACE:Title` (such as
/// `FAQ:Billing`) is not: written back, it would name another page in another space.
fn page_link_writable(element: &Element) -> bool {
    let Some(page) = element.child("ri:page") else { return false };
    let title = page.attribute("ri:content-title").map(str::trim).unwrap_or("");
    let label = link_label(element);
    let space = page.attribute("ri:space-key");

    !title.is_empty()
        && fits_wiki_link(title)
        && space.is_none_or(is_project_key)
        && (space.is_some() || wiki_link_target(title).0.is_none())
        && element.attributes.is_empty()
        && label.as_deref().is_none_or(fits_wiki_link)
        && element.elements().all(|child| match child.name.as_str() {
            "ri:page" | "ac:plain-text-link-body" => true,
            "ac:link-body" => child.elements().next().is_none(),
            _ => false,
        })
}

fn emoticon(element: &Element) -> String {
    match element.attribute("ac:name") {
        Some("tick") => "✓".to_string(),
        Some("cross") => "✗".to_string(),
        _ => element.attribute("ac:emoji-fallback").filter(|fallback| !fallback.starts_with(':')).unwrap_or("").to_string(),
    }
}

/// The name a locked element goes by in its marker: letters, digits, `-` and `_` only.
fn locked_name(name: &str) -> String {
    let name: String =
        name.to_lowercase().chars().filter(|character| character.is_ascii_alphanumeric() || *character == '-' || *character == '_').take(40).collect();

    if name.is_empty() {
        "macro".to_string()
    } else {
        name
    }
}

/// A locked element as an inline link: its readable text, and its name and hash as the target.
fn locked_link(name: &str, id: &str, label: &str) -> String {
    let label = escaped(&label.replace(BREAK, " "));
    let label = if label.is_empty() { escaped(name) } else { label };

    format!("[{label}]({LOCKED}:{name}:{id})")
}

/// A locked element as a fenced block that holds its readable rendering.
fn locked_block(name: &str, id: &str, readable: &str) -> String {
    let mut longest = 0;
    let mut run = 0;

    for character in readable.chars() {
        run = if character == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }

    let fence = "`".repeat((longest + 1).max(3));

    if readable.is_empty() {
        format!("{fence}{LOCKED}:{name}:{id}\n{fence}")
    } else {
        format!("{fence}{LOCKED}:{name}:{id}\n{readable}\n{fence}")
    }
}

/// The Markdown of a page that no longer has Confluence to keep its locked elements, with each
/// of them as what it reads as. A locked block becomes the readable rendering it holds (nothing,
/// for one with none, such as a table of contents). A locked link becomes the readable rendering
/// of its storage in `locked` (the page's, by hash) on one line, as a table cell holds it, since
/// a block locked in a cell keeps no more than its name in the link's text; it becomes its text
/// when that rendering is empty (a mention by account) or its storage is not there. Everything
/// else, the contents of code blocks included, stays as it is.
pub fn unlock(markdown: &str, locked: &BTreeMap<String, String>) -> String {
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    // The fence character and length of the code block the line is in, if it is in one.
    let mut code: Option<(char, usize)> = None;
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index];
        let (prefix, rest) = container_prefix(line);
        index += 1;

        if let Some((character, length)) = code {
            let run = rest.trim_end();

            if run.len() >= length && run.chars().all(|found| found == character) {
                code = None;
            }

            out.push(line.to_string());
            continue;
        }

        let fence = rest.chars().take_while(|character| *character == '`').count();

        if fence >= 3 && locked_reference(&rest[fence..]).is_some() {
            let closing = lines[index..].iter().position(|later| container_prefix(later).1.trim_end() == &rest[..fence]);

            if let Some(offset) = closing {
                let inner = &lines[index..index + offset];
                let continuation = container_prefix(lines[index + offset]).0;
                index += offset + 1;

                if let Some((first, others)) = inner.split_first() {
                    let first = first.strip_prefix(continuation).or_else(|| first.strip_prefix(continuation.trim_end())).unwrap_or(*first);
                    out.push(format!("{prefix}{first}"));
                    out.extend(others.iter().map(|other| other.to_string()));
                } else if !blank(prefix) {
                    out.push(prefix.trim_end().to_string());
                } else if index < lines.len() && blank(lines[index]) {
                    // Nothing is left of the block: neither is the blank line that set it apart.
                    index += 1;
                } else if out.last().is_some_and(|last| blank(last)) {
                    out.pop();
                }

                continue;
            }
        }

        let opening = rest.chars().next().filter(|character| *character == '`' || *character == '~');

        if let Some(character) = opening {
            let length = rest.chars().take_while(|found| *found == character).count();

            if length >= 3 {
                code = Some((character, length));
                out.push(line.to_string());
                continue;
            }
        }

        out.push(unlock_links(line, locked));
    }

    out.join("\n")
}

/// What a locked element's storage reads as on one line, as a table cell holds it.
fn readable_in_cell(storage: &str) -> String {
    cell_text(&Ctx::new(storage, false).blocks_of(&parse(storage), true))
}

/// The quote marks, indentation and list markers a line starts with, and the rest of it.
fn container_prefix(line: &str) -> (&str, &str) {
    let mut at = 0;

    loop {
        at += line[at..].len() - line[at..].trim_start_matches([' ', '\t', '>']).len();
        let rest = &line[at..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let marker = if rest.starts_with(['-', '*', '+']) {
            1
        } else if digits > 0 && rest[digits..].starts_with(['.', ')']) {
            digits + 1
        } else {
            0
        };

        if marker == 0 || !rest[marker..].starts_with(' ') {
            return (&line[..at], rest);
        }

        at += marker;
    }
}

/// Whether the line holds nothing but quote marks and spaces.
fn blank(line: &str) -> bool {
    line.trim_matches([' ', '\t', '>', '\r']).is_empty()
}

/// The hash a locked marker names after the opening `confluence-locked:` (`name:hash`, and
/// nothing after it but spaces), if it is one: the shape `locked_name` and `locked_id` write.
fn locked_reference(reference: &str) -> Option<&str> {
    let (name, hash) = reference.strip_prefix(LOCKED)?.strip_prefix(':')?.trim_end().split_once(':')?;
    let name_ok = (1..=40).contains(&name.len()) && name.chars().all(|character| character.is_ascii_lowercase() || character.is_ascii_digit() || "-_".contains(character));
    let hash_ok = hash.len() == 16 && hash.chars().all(|character| character.is_ascii_digit() || ('a'..='f').contains(&character));

    (name_ok && hash_ok).then_some(hash)
}

/// The line with each locked link (`[text](confluence-locked:name:hash)`) as its text. The text
/// was written with `[`, `]` and `\` escaped, so its opening bracket is the nearest one before
/// that is not escaped, with no closing bracket that is not escaped between.
fn unlock_links(line: &str, locked: &BTreeMap<String, String>) -> String {
    const TARGET: &str = "](";
    let escaped_at = |text: &str, at: usize| text[..at].chars().rev().take_while(|character| *character == '\\').count() % 2 == 1;
    let mut out = String::new();
    let mut rest = line;

    while let Some(at) = rest.find(TARGET) {
        let after = &rest[at + TARGET.len()..];
        let reference = after.split_once(')').map(|(reference, _)| reference).filter(|reference| !reference.contains(' '));
        let unescaped = |bracket: char| rest[..at].match_indices(bracket).map(|(found, _)| found).filter(|found| !escaped_at(rest, *found)).last();
        let open = unescaped('[').filter(|open| unescaped(']').is_none_or(|close| close < *open));

        match (reference.and_then(|reference| Some((reference, locked_reference(reference)?))), open) {
            (Some((reference, hash)), Some(open)) if !escaped_at(rest, at) => {
                let readable = locked.get(hash).map(|storage| readable_in_cell(storage)).filter(|readable| !readable.is_empty());
                out.push_str(&rest[..open]);
                out.push_str(readable.as_deref().unwrap_or(&rest[open + 1..at]));
                rest = &after[reference.len() + 1..];
            }
            _ => {
                out.push_str(&rest[..at + 1]);
                rest = &rest[at + 1..];
            }
        }
    }

    out.push_str(rest);

    out
}

// ---------- blocks ----------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Paragraph,
    List,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
struct Block {
    kind: Kind,
    text: String,
}

fn other(text: String) -> Block {
    Block { kind: Kind::Other, text }
}

/// Stops a line of prose from reading as a heading, a quote, a list item or a rule.
fn guard_line(line: &str) -> String {
    let Some(first) = line.chars().next() else { return String::new() };
    let marks_alone = line.chars().all(|character| character == first);

    match first {
        '#' | '>' => format!("\\{line}"),
        '-' | '+' if line[1..].starts_with(' ') || marks_alone => format!("\\{line}"),
        '=' if marks_alone => format!("\\{line}"),
        _ if first.is_ascii_digit() => {
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            let after = &line[digits..];

            if after.starts_with(". ") || after.starts_with(") ") {
                format!("{}\\{after}", &line[..digits])
            } else {
                line.to_string()
            }
        }
        _ => line.to_string(),
    }
}

/// Inline Markdown as a paragraph: line breaks written out, nothing mistaken for block syntax.
fn paragraph(inline: &str) -> String {
    inline.split(BREAK).map(str::trim).filter(|line| !line.is_empty()).map(guard_line).collect::<Vec<_>>().join("\\\n")
}

/// The marker a list's first item is written with: `-` or `*`, or the `.` or `)` after a number.
fn list_marker(list: &str) -> Option<char> {
    let first = list.chars().next()?;

    if first == '-' || first == '*' {
        return Some(first);
    }

    let digits = list.chars().take_while(char::is_ascii_digit).count();

    list[digits..].chars().next().filter(|marker| digits > 0 && (*marker == '.' || *marker == ')'))
}

/// The texts of the blocks, a list right after a list of the same kind written with the other
/// marker of that kind (`*` for `-`, `)` for `.`): with the same marker the two would read as one.
fn apart(blocks: &[Block]) -> Vec<String> {
    let mut texts: Vec<String> = Vec::with_capacity(blocks.len());

    for (index, block) in blocks.iter().enumerate() {
        let previous = index.checked_sub(1).filter(|before| blocks[*before].kind == Kind::List && block.kind == Kind::List).and_then(|before| list_marker(&texts[before]));
        let swap = match (previous, list_marker(&block.text)) {
            (Some('-'), Some('-')) => Some(('-', '*')),
            (Some('*'), Some('*')) => Some(('*', '-')),
            (Some('.'), Some('.')) => Some(('.', ')')),
            (Some(')'), Some(')')) => Some((')', '.')),
            _ => None,
        };
        let text = match swap {
            // Only the lines that open an item of this list start at the margin.
            Some((from, to)) => block
                .text
                .lines()
                .map(|line| {
                    let digits = line.chars().take_while(char::is_ascii_digit).count();

                    match line[digits..].strip_prefix(from) {
                        Some(rest) if (from == '-' || from == '*' || digits > 0) && (rest.is_empty() || rest.starts_with(' ')) => format!("{}{to}{rest}", &line[..digits]),
                        _ => line.to_string(),
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            None => block.text.clone(),
        };

        texts.push(text);
    }

    texts
}

fn join(blocks: &[Block]) -> String {
    apart(blocks).join("\n\n")
}

/// Blocks as a table cell holds them: on one line, with line breaks as `<br>`.
fn cell_text(blocks: &[Block]) -> String {
    let text = blocks.iter().map(|block| block.text.replace("\\\n", "<br>").replace('\n', "<br>")).collect::<Vec<_>>().join("<br>");

    text.replace('|', "\\|")
}

fn quote(text: &str) -> String {
    text.lines().map(|line| if line.is_empty() { ">".to_string() } else { format!("> {line}") }).collect::<Vec<_>>().join("\n")
}

/// The language of a code block as Markdown names it, empty for plain text.
pub(crate) fn language_name(language: &str) -> String {
    let language: String =
        language.trim().to_lowercase().chars().filter(|character| character.is_ascii_alphanumeric() || "+#-_.".contains(*character)).collect();

    match language.as_str() {
        "none" | "text" | "plain" | "plaintext" => String::new(),
        "c#" => "csharp".to_string(),
        "js" => "javascript".to_string(),
        "py" => "python".to_string(),
        _ => language,
    }
}

fn fence(code: &str, language: &str) -> String {
    let code = code.replace("\r\n", "\n");
    let code = code.trim_matches('\n');
    let mut longest = 0;
    let mut run = 0;

    for character in code.chars() {
        run = if character == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }

    let fence = "`".repeat((longest + 1).max(3));

    format!("{fence}{}\n{code}\n{fence}", language_name(language))
}

/// One list item: the marker, then its blocks, with every further line indented under the text.
fn list_item(marker: &str, indent: usize, blocks: &[Block]) -> String {
    let mut text = String::new();

    for (index, written) in apart(blocks).iter().enumerate() {
        if index > 0 {
            let tight = blocks[index].kind == Kind::List && blocks[index - 1].kind != Kind::Other;
            text.push_str(if tight { "\n" } else { "\n\n" });
        }

        text.push_str(written);
    }

    let indent = " ".repeat(indent);
    let mut item = marker.to_string();

    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            item.push('\n');

            if !line.is_empty() {
                item.push_str(&indent);
            }
        }

        item.push_str(line);
    }

    item
}

fn rows_of<'a>(element: &'a Element, rows: &mut Vec<&'a Element>) {
    for child in element.elements() {
        match child.name.as_str() {
            "tr" => rows.push(child),
            "thead" | "tbody" | "tfoot" => rows_of(child, rows),
            _ => {}
        }
    }
}

fn panel_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "info" => "Info",
        "note" => "Note",
        "warning" | "error" => "Warning",
        "tip" | "success" => "Tip",
        _ => return None,
    })
}

/// Whether Markdown that opens a quote would be read back as the label of a panel.
fn reads_as_panel(first_block: &str) -> bool {
    PANELS.iter().any(|(label, _)| first_block == format!("**{label}**") || first_block.starts_with(&format!("**{label}:**")))
}

/// One conversion: the source it reads from, and what it keeps of the locked elements.
struct Ctx<'s> {
    source: &'s str,
    /// Off while the readable rendering of a locked element is written: what is inside a locked
    /// element is part of it, and is neither locked again nor counted as lost.
    locking: Cell<bool>,
    locked: RefCell<BTreeMap<String, String>>,
    /// The hashes in `locked`, in the order they were first kept, so that what was kept while
    /// trying one way can be taken back.
    journal: RefCell<Vec<String>>,
    losses: RefCell<BTreeSet<WriteBackLoss>>,
}

impl<'s> Ctx<'s> {
    fn new(source: &'s str, locking: bool) -> Self {
        Self { source, locking: Cell::new(locking), locked: RefCell::default(), journal: RefCell::default(), losses: RefCell::default() }
    }

    /// Keeps the storage of the element as written and returns its hash; `None` while a
    /// readable rendering is written, when nothing is locked. Broken markup (an element that
    /// never closed) is not kept, since it could not be written back as it was: what it says
    /// is written as Markdown, and the page is not written back exactly.
    fn lock(&self, element: &Element) -> Option<String> {
        if !self.locking.get() {
            return None;
        }

        let storage = self.source.get(element.span.clone()).filter(|storage| element.closed && balanced(storage));

        let Some(storage) = storage else {
            self.lose(WriteBackLoss::Inexact);

            return None;
        };
        let id = locked_id(storage);

        if self.locked.borrow_mut().insert(id.clone(), storage.to_string()).is_none() {
            self.journal.borrow_mut().push(id.clone());
        }

        Some(id)
    }

    /// Where to come back to, with [`Ctx::rollback`], if what is written next is thrown away.
    fn checkpoint(&self) -> (usize, BTreeSet<WriteBackLoss>) {
        (self.journal.borrow().len(), self.losses.borrow().clone())
    }

    /// Forgets what was locked and lost since the checkpoint.
    fn rollback(&self, (kept, losses): (usize, BTreeSet<WriteBackLoss>)) {
        let mut journal = self.journal.borrow_mut();
        let mut locked = self.locked.borrow_mut();

        for id in journal.drain(kept..) {
            locked.remove(&id);
        }

        *self.losses.borrow_mut() = losses;
    }

    /// Runs `write` with locking off: for the readable rendering of a locked element.
    fn readable<T>(&self, write: impl FnOnce() -> T) -> T {
        let was = self.locking.replace(false);
        let written = write();
        self.locking.set(was);

        written
    }

    fn lose(&self, loss: WriteBackLoss) {
        if self.locking.get() {
            self.losses.borrow_mut().insert(loss);
        }
    }

    /// Notes what the Markdown drops of an element while keeping its text: its look, or the
    /// inline comment it marks.
    fn note_dropped(&self, element: &Element) {
        if FORMATTING.contains(&element.name.as_str()) || element.attribute("style").is_some_and(|style| !style.trim().is_empty()) {
            self.lose(WriteBackLoss::Formatting);
        }

        // Code is written from its text alone, so a marker inside it is never walked.
        let flattened = element.name == "pre" || CODE.contains(&element.name.as_str());

        if element.name == "ac:inline-comment-marker" || (flattened && element.holds_inline_comment()) {
            self.lose(WriteBackLoss::InlineComments);
        }
    }

    /// Appends the element as a locked link, or, while nothing is locked, as `readable` writes it.
    fn push_locked(&self, buffer: &mut String, element: &Element, name: &str, label: impl FnOnce() -> String, readable: impl FnOnce(&mut String)) {
        match self.lock(element) {
            Some(id) => push_markdown(buffer, &locked_link(&locked_name(name), &id, &label())),
            None => readable(buffer),
        }
    }

    /// Inline Markdown for the nodes. Block elements met here are flattened to their text.
    fn inline_of(&self, nodes: &[Node]) -> String {
        let mut buffer = String::new();

        for node in nodes {
            match node {
                Node::Text(text) | Node::Raw(text) => push_text(&mut buffer, text),
                Node::Element(element) => self.inline_element(&mut buffer, element),
            }
        }

        buffer
    }

    fn inline_element(&self, buffer: &mut String, element: &Element) {
        let name = element.name.as_str();
        self.note_dropped(element);

        match name {
            "br" => {
                let kept = buffer.trim_end_matches(' ').len();
                buffer.truncate(kept);
                buffer.push(BREAK);
            }
            "strong" | "b" => push_markdown(buffer, &wrap(&self.inline_of(&element.children), "**")),
            "em" | "i" => push_markdown(buffer, &wrap(&self.inline_of(&element.children), "*")),
            "s" | "del" | "strike" => push_markdown(buffer, &wrap(&self.inline_of(&element.children), "~~")),
            "a" => {
                let checkpoint = self.checkpoint();
                let text = self.inline_of(&element.children).replace(BREAK, " ");

                // A link cannot hold a link: one around a locked element or another link is locked
                // as a whole.
                if text.contains(&format!("]({LOCKED}:")) || element.holds_link() {
                    self.rollback(checkpoint);

                    if let Some(id) = self.lock(element) {
                        push_markdown(buffer, &locked_link("link", &id, &plain_text(&element.children)));

                        return;
                    }
                }

                // Broken markup that could not be locked: its readable text, holding no marker
                // of what was taken back.
                let mut text = if text.contains(&format!("]({LOCKED}:")) { self.readable(|| self.inline_of(&element.children)).replace(BREAK, " ") } else { text };

                // A line break in it was a space; next to another space it is none.
                while text.contains("  ") {
                    text = text.replace("  ", " ");
                }

                let shown = text.trim();
                let lead = if text.starts_with(' ') { " " } else { "" };
                let trail = if text.ends_with(' ') { " " } else { "" };
                let raw = element.attribute("href").map(str::trim).unwrap_or("");

                match element.attribute("href").and_then(link_target) {
                    Some(href) if shown.is_empty() => push_markdown(buffer, &format!("<{href}>")),
                    // A link whose text is its address reads back as one written `<address>`.
                    Some(href) if href == raw && (href.starts_with("https://") || href.starts_with("http://")) && plain_text(&element.children) == href => {
                        push_markdown(buffer, &format!("{lead}<{href}>{trail}"))
                    }
                    Some(href) => push_markdown(buffer, &format!("{lead}[{shown}]({href}){trail}")),
                    None => push_markdown(buffer, &text),
                }
            }
            "img" => {
                let source = element.attribute("src");
                let filename =
                    source.and_then(|source| source.split(['?', '#']).next()).and_then(|path| path.rsplit('/').next()).filter(|file| !file.is_empty());
                let alt = element.attribute("alt").or_else(|| element.attribute("title"));
                let writable = web_image(source).is_some() && element.attributes.iter().all(|(key, _)| matches!(key.as_str(), "src" | "alt" | "title"));

                if writable {
                    buffer.push_str(&image(source, alt, filename));
                } else {
                    self.push_locked(buffer, element, "image", || format!("image: {}", image_name(alt, filename)), |buffer| buffer.push_str(&image(source, alt, filename)));
                }
            }
            "ac:image" => {
                let source = element.child("ri:url").and_then(|url| url.attribute("ri:value"));
                let filename = element.child("ri:attachment").and_then(|attachment| attachment.attribute("ri:filename"));
                let alt = element.attribute("ac:alt").or_else(|| element.attribute("ac:title"));
                let writable = web_image(source).is_some()
                    && element.attributes.iter().all(|(key, _)| key == "ac:alt")
                    && element.elements().all(|child| child.name == "ri:url");

                if writable {
                    buffer.push_str(&image(source, alt, filename));
                } else {
                    self.push_locked(buffer, element, "image", || format!("image: {}", image_name(alt, filename)), |buffer| buffer.push_str(&image(source, alt, filename)));
                }
            }
            "ac:link" if page_link_writable(element) => buffer.push_str(&confluence_link(element)),
            "ac:link" => {
                let user = element.child("ri:user");
                let kind = if user.is_some() {
                    "mention"
                } else if element.child("ri:attachment").is_some() {
                    "attachment"
                } else {
                    "link"
                };
                let label = || match user {
                    Some(user) => format!("@{}", user.attribute("ri:username").map(str::trim).filter(|name| !name.is_empty()).unwrap_or("user")),
                    None => link_fallback(element, link_label(element)),
                };

                self.push_locked(buffer, element, kind, label, |buffer| buffer.push_str(&confluence_link(element)));
            }
            "ac:emoticon" => {
                let label = || {
                    let shown = emoticon(element);

                    if shown.is_empty() {
                        element.attribute("ac:emoji-shortname").or_else(|| element.attribute("ac:name")).unwrap_or("emoticon").to_string()
                    } else {
                        shown
                    }
                };

                self.push_locked(buffer, element, "emoticon", label, |buffer| buffer.push_str(&emoticon(element)));
            }
            "time" => {
                let datetime = element.attribute("datetime").unwrap_or("");

                self.push_locked(buffer, element, "date", || datetime.to_string(), |buffer| push_text(buffer, datetime));
            }
            "ac:structured-macro" | "ac:macro" => {
                let macro_name = element.attribute("ac:name").unwrap_or("").to_lowercase();

                match macro_name.as_str() {
                    // A Jira issue macro names an issue; keeping the key lets the page link to ours.
                    "jira" => {
                        let key = element.parameter("key").unwrap_or_default();

                        self.push_locked(buffer, element, "jira", || key.clone(), |buffer| push_text(buffer, &key));
                    }
                    "status" => {
                        let title = element.parameter("title").unwrap_or_default();

                        self.push_locked(buffer, element, "status", || title.clone(), |buffer| push_markdown(buffer, &wrap(&escaped(&title), "**")));
                    }
                    "code" | "noformat" => {
                        let code = element.child("ac:plain-text-body").map(|body| raw_text(&body.children)).unwrap_or_default();

                        self.push_locked(buffer, element, &macro_name, || code.split_whitespace().collect::<Vec<_>>().join(" "), |buffer| push_code(buffer, &code));
                    }
                    _ => {
                        let readable = |buffer: &mut String| {
                            if let Some(body) = element.child("ac:rich-text-body") {
                                push_markdown(buffer, &self.inline_of(&body.children));
                            }
                        };
                        let label = || element.child("ac:rich-text-body").map(|body| plain_text(&body.children)).unwrap_or_default();

                        self.push_locked(buffer, element, &macro_name, label, readable);
                    }
                }
            }
            _ if CODE.contains(&name) => push_code(buffer, &raw_text(&element.children)),
            _ if HIDDEN.contains(&name) => {}
            _ => {
                let inner = self.inline_of(&element.children);
                let block = CONTAINERS.contains(&name)
                    || matches!(name, "p" | "ul" | "ol" | "table" | "blockquote" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6");

                if block && !buffer.is_empty() && !buffer.ends_with(' ') && !buffer.ends_with(BREAK) {
                    buffer.push(' ');
                }

                push_markdown(buffer, &inner);

                if block && !buffer.ends_with(' ') {
                    buffer.push(' ');
                }
            }
        }
    }

    fn list(&self, element: &Element, ordered: bool, cell: bool) -> String {
        let mut items: Vec<String> = Vec::new();
        let mut number = element.attribute("start").and_then(|start| start.parse::<u64>().ok()).unwrap_or(1);

        for child in element.elements() {
            match child.name.as_str() {
                "li" => {
                    let blocks = self.blocks_of(&child.children, cell);

                    if blocks.is_empty() {
                        continue;
                    }

                    let marker = if ordered { format!("{number}. ") } else { "- ".to_string() };
                    items.push(list_item(&marker, marker.len(), &blocks));
                    number += 1;
                }
                // A list directly inside a list, without an item around it, belongs to the item before.
                "ul" | "ol" => {
                    let nested = self.list(child, child.name == "ol", cell);

                    if nested.is_empty() {
                        continue;
                    }

                    match items.last_mut() {
                        Some(last) => {
                            let indent = if ordered { 3 } else { 2 };
                            let nested = nested
                                .lines()
                                .map(|line| if line.is_empty() { String::new() } else { format!("{}{line}", " ".repeat(indent)) })
                                .collect::<Vec<_>>()
                                .join("\n");
                            last.push('\n');
                            last.push_str(&nested);
                        }
                        // With no item before it, it is the content of an item of its own.
                        None => {
                            let marker = if ordered { format!("{number}. ") } else { "- ".to_string() };
                            items.push(list_item(&marker, marker.len(), &[Block { kind: Kind::List, text: nested }]));
                            number += 1;
                        }
                    }
                }
                _ => {}
            }
        }

        items.join("\n")
    }

    fn task_list(&self, element: &Element, cell: bool) -> String {
        element
            .elements()
            .filter(|task| task.name == "ac:task")
            .map(|task| {
                let done = task.child("ac:task-status").is_some_and(|status| plain_text(&status.children) == "complete");
                let blocks = task.child("ac:task-body").map(|body| self.blocks_of(&body.children, cell)).unwrap_or_default();

                list_item(if done { "- [x] " } else { "- [ ] " }, 2, &blocks).trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn table(&self, element: &Element) -> String {
        let mut rows = Vec::new();
        rows_of(element, &mut rows);

        let mut cells: Vec<(bool, Vec<String>)> = Vec::new();

        for row in rows {
            let mut header = false;
            let mut texts = Vec::new();

            for cell in row.elements().filter(|cell| cell.name == "td" || cell.name == "th") {
                header |= cell.name == "th";

                let blocks = self.blocks_of(&cell.children, true);

                if blocks.len() > 1 || blocks.iter().any(|block| block.kind != Kind::Paragraph) {
                    self.lose(WriteBackLoss::CellStructure);
                }

                texts.push(cell_text(&blocks));

                let span = cell.attribute("colspan").and_then(|span| span.parse::<usize>().ok()).unwrap_or(1).min(50);
                let rows_spanned = cell.attribute("rowspan").and_then(|span| span.parse::<usize>().ok()).unwrap_or(1);

                if span > 1 || rows_spanned > 1 {
                    self.lose(WriteBackLoss::MergedCells);
                }

                texts.extend(std::iter::repeat_n(String::new(), span.saturating_sub(1)));
            }

            if !texts.is_empty() {
                cells.push((header, texts));
            }
        }

        let width = cells.iter().map(|(_, texts)| texts.len()).max().unwrap_or(0);

        if width == 0 {
            return String::new();
        }

        let line = |texts: &[String]| {
            let mut line = String::from("|");

            for index in 0..width {
                match texts.get(index).filter(|text| !text.is_empty()) {
                    Some(text) => line.push_str(&format!(" {text} |")),
                    None => line.push_str(" |"),
                }
            }

            line
        };
        let header = if cells.first().is_some_and(|(header, _)| *header) { cells.remove(0).1 } else { Vec::new() };
        let mut lines = vec![line(&header), format!("|{}", " --- |".repeat(width))];
        lines.extend(cells.iter().map(|(_, texts)| line(texts)));

        lines.join("\n")
    }

    /// A callout: a blockquote that opens with a bold label, and the title if there is one.
    fn callout(&self, label: Option<&str>, title: Option<&str>, body: &[Node], cell: bool) -> String {
        let title = title.map(escaped).filter(|title| !title.is_empty());
        let heading = match (label, title) {
            (Some(label), Some(title)) => Some(format!("**{label}:** {title}")),
            (Some(label), None) => Some(format!("**{label}**")),
            (None, Some(title)) => Some(format!("**{title}**")),
            (None, None) => None,
        };
        let mut blocks: Vec<Block> = heading.into_iter().map(other).collect();
        blocks.extend(self.blocks_of(body, cell));

        quote(&join(&blocks))
    }

    fn blocks_of(&self, nodes: &[Node], cell: bool) -> Vec<Block> {
        let mut flow = Flow::new(self, cell);
        flow.container(nodes);

        flow.blocks
    }
}

struct Flow<'c> {
    ctx: &'c Ctx<'c>,
    /// In a table cell, where a block cannot stand: a locked block is a locked link there.
    cell: bool,
    blocks: Vec<Block>,
    inline: String,
}

impl<'c> Flow<'c> {
    fn new(ctx: &'c Ctx<'c>, cell: bool) -> Self {
        Self { ctx, cell, blocks: Vec::new(), inline: String::new() }
    }

    fn flush(&mut self) {
        let text = paragraph(&std::mem::take(&mut self.inline));

        if !text.is_empty() {
            self.blocks.push(Block { kind: Kind::Paragraph, text });
        }
    }

    fn block(&mut self, kind: Kind, text: String) {
        self.flush();

        if !text.is_empty() {
            self.blocks.push(Block { kind, text });
        }
    }

    fn container(&mut self, nodes: &[Node]) {
        self.flush();
        self.walk(nodes);
        self.flush();
    }

    fn walk(&mut self, nodes: &[Node]) {
        for node in nodes {
            match node {
                Node::Text(text) | Node::Raw(text) => push_text(&mut self.inline, text),
                Node::Element(element) => self.element(element),
            }
        }
    }

    /// Locks the element as a block: a fenced block holding what `readable` writes of it, or a
    /// locked link in a table cell. While nothing is locked, it is just what `readable` writes.
    fn lock_block(&mut self, element: &Element, name: &str, label: String, readable: impl FnOnce(&mut Flow<'c>)) {
        let ctx = self.ctx;
        let Some(id) = ctx.lock(element) else {
            readable(self);

            return;
        };
        let name = locked_name(name);

        if self.cell {
            push_markdown(&mut self.inline, &format!(" {} ", locked_link(&name, &id, &label)));

            return;
        }

        let text = ctx.readable(|| {
            let mut flow = Flow::new(ctx, false);
            readable(&mut flow);
            flow.flush();

            join(&flow.blocks)
        });

        self.block(Kind::Other, locked_block(&name, &id, &text));
    }

    fn element(&mut self, element: &Element) {
        let name = element.name.as_str();
        let ctx = self.ctx;

        if name != "ac:structured-macro" && name != "ac:macro" && name != "ac:layout" {
            ctx.note_dropped(element);
        }

        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name[1..].parse::<usize>().unwrap_or(1);
                let text = ctx.inline_of(&element.children).replace(BREAK, " ");
                let mut text = text.split(' ').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
                // Hashes at the end after a space would read as the heading's closing marks.
                let run = text.len() - text.trim_end_matches('#').len();

                if run > 0 && (run == text.len() || text[..text.len() - run].ends_with(' ')) {
                    text.insert(text.len() - run, '\\');
                }

                self.block(Kind::Other, if text.is_empty() { text } else { format!("{} {text}", "#".repeat(level)) });
            }
            "p" => self.container(&element.children),
            "hr" => self.block(Kind::Other, "---".to_string()),
            "ul" | "ol" => self.block(Kind::List, ctx.list(element, name == "ol", self.cell)),
            "ac:task-list" => self.block(Kind::List, ctx.task_list(element, self.cell)),
            "blockquote" => {
                // A quote that would read back as a panel is not one, and cannot be written as one.
                // The readable rendering decides; it is only needed while locking, so that quotes
                // inside quotes are not converted again at every level.
                if ctx.locking.get() {
                    let readable = ctx.readable(|| ctx.blocks_of(&element.children, self.cell));

                    if readable.first().is_some_and(|block| reads_as_panel(&block.text)) {
                        self.lock_block(element, "quote", "quote".to_string(), |flow| flow.block(Kind::Other, quote(&join(&readable))));

                        return;
                    }
                }

                let blocks = ctx.blocks_of(&element.children, self.cell);
                self.block(Kind::Other, quote(&join(&blocks)));
            }
            "pre" => self.block(Kind::Other, fence(&raw_text(&element.children), "")),
            "table" => self.block(Kind::Other, ctx.table(element)),
            "ac:structured-macro" | "ac:macro" => self.structured_macro(element),
            "ac:adf-extension" => {
                let kind = element.child("ac:adf-node").and_then(|node| node.attribute("type")).unwrap_or("adf-extension").to_string();

                self.lock_block(element, &kind, kind.clone(), |flow| flow.adf_extension(element));
            }
            "ac:layout" => self.lock_block(element, "layout", "layout".to_string(), |flow| flow.container(&element.children)),
            _ if CONTAINERS.contains(&name) => self.container(&element.children),
            _ if HIDDEN.contains(&name) => {}
            "br" | "strong" | "b" | "em" | "i" | "s" | "del" | "strike" | "a" | "img" | "ac:image" | "ac:link" | "ac:emoticon" | "time" => {
                ctx.inline_element(&mut self.inline, element);
            }
            _ if CODE.contains(&name) => ctx.inline_element(&mut self.inline, element),
            _ => self.walk(&element.children),
        }
    }

    fn structured_macro(&mut self, element: &Element) {
        let name = element.attribute("ac:name").unwrap_or("").to_lowercase();
        let rich = element.child("ac:rich-text-body").is_some();
        let plain = element.child("ac:plain-text-body").is_some();
        let writable = element.name == "ac:structured-macro"
            && match name.as_str() {
                "code" => element.parameters_within(&["language"]) && !rich,
                "noformat" => element.parameters_within(&[]) && !rich,
                "info" | "note" | "warning" | "tip" => element.parameters_within(&["title"]) && !plain,
                _ => false,
            };

        if matches!(name.as_str(), "jira" | "status") {
            // Inline wherever they stand; `inline_element` locks them.
            self.ctx.inline_element(&mut self.inline, element);
        } else if writable {
            self.macro_as_markdown(element, &name);
        } else {
            let label = match element.parameter("title") {
                Some(title) => format!("{name}: {title}"),
                None => name.clone(),
            };

            self.lock_block(element, &name, label, |flow| flow.macro_as_markdown(element, &name));
        }
    }

    /// What the Markdown says of a macro: everything of a writable one, the readable rendering
    /// of any other.
    fn macro_as_markdown(&mut self, element: &Element, name: &str) {
        let ctx = self.ctx;
        let rich = element.child("ac:rich-text-body").map(|body| body.children.as_slice());
        let plain = element.child("ac:plain-text-body").map(|body| raw_text(&body.children));
        let title = element.parameter("title");

        match name {
            "code" => self.block(Kind::Other, fence(&plain.unwrap_or_default(), &element.parameter("language").unwrap_or_default())),
            "noformat" => self.block(Kind::Other, fence(&plain.unwrap_or_default(), "")),
            "info" | "note" | "warning" | "tip" => self.block(Kind::Other, ctx.callout(panel_label(name), title.as_deref(), rich.unwrap_or_default(), self.cell)),
            "panel" => self.block(Kind::Other, ctx.callout(None, title.as_deref(), rich.unwrap_or_default(), self.cell)),
            "expand" => {
                self.block(Kind::Other, title.map(|title| format!("**{}**", escaped(&title))).unwrap_or_default());
                self.container(rich.unwrap_or_default());
            }
            _ => match (rich, plain) {
                (Some(body), _) => self.container(body),
                (None, Some(text)) if !text.trim().is_empty() => self.block(Kind::Other, fence(&text, "")),
                _ => {}
            },
        }
    }

    /// The new editor wraps panels in `ac:adf-extension`, with the same content a second time
    /// as a fallback for old clients; only one of the two is kept.
    fn adf_extension(&mut self, element: &Element) {
        let ctx = self.ctx;
        let Some(node) = element.child("ac:adf-node") else {
            if let Some(fallback) = element.child("ac:adf-fallback") {
                self.container(&fallback.children);
            }

            return;
        };
        let content = node.child("ac:adf-content").map(|content| content.children.as_slice()).unwrap_or_default();
        let kind = node
            .elements()
            .find(|attribute| attribute.name == "ac:adf-attribute" && attribute.attribute("key") == Some("panel-type"))
            .map(|attribute| plain_text(&attribute.children));

        if node.attribute("type") == Some("panel") {
            self.block(Kind::Other, ctx.callout(kind.as_deref().and_then(panel_label), None, content, self.cell));
        } else {
            self.container(content);
        }
    }
}

fn convert(storage: &str, locking: bool) -> Converted {
    let ctx = Ctx::new(storage, locking);
    let markdown = join(&ctx.blocks_of(&parse(storage), false));

    Converted { markdown, locked: ctx.locked.take(), losses: ctx.losses.take() }
}

/// Converts a page body in Confluence storage format to Markdown, keeping the storage of what
/// it locks.
pub fn convert_storage(storage: &str) -> Converted {
    convert(storage, true)
}

/// Converts a page body in Confluence storage format to Markdown.
pub fn storage_to_markdown(storage: &str) -> String {
    convert_storage(storage).markdown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(storage: &str) -> String {
        storage_to_markdown(storage)
    }

    /// The readable rendering, with nothing locked: what a locked block holds.
    fn readable(storage: &str) -> String {
        convert(storage, false).markdown
    }

    fn id(storage: &str) -> String {
        locked_id(storage)
    }

    #[test]
    fn headings_paragraphs_and_line_breaks() {
        assert_eq!(
            md("<h1>Title</h1><p>First   line<br/>second\n line</p><h3> Sub <strong>bold</strong></h3><p></p><p> </p>"),
            "# Title\n\nFirst line\\\nsecond line\n\n### Sub **bold**"
        );
        assert_eq!(md("<h2>Two<br/>lines</h2>"), "## Two lines");
        assert_eq!(md("<h2>Issue #</h2><h3>C#</h3><h4>##</h4>"), "## Issue \\#\n\n### C#\n\n#### \\##");
        assert_eq!(md("<h2></h2><p>Alone</p>"), "Alone");
        assert_eq!(md("loose text<p>then a paragraph</p>and more"), "loose text\n\nthen a paragraph\n\nand more");
    }

    #[test]
    fn inline_formatting() {
        assert_eq!(
            md("<p>A <strong>bold</strong>, <em>italic</em>, <b>b</b>, <i>i</i>, <s>gone</s> and <code>let x = 1;</code>.</p>"),
            "A **bold**, *italic*, **b**, *i*, ~~gone~~ and `let x = 1;`."
        );
        assert_eq!(
            md("<p>Spaces<strong> stay outside </strong>the markers, <em></em>empty ones vanish.</p>"),
            "Spaces **stay outside** the markers, empty ones vanish."
        );
        assert_eq!(
            md("<p><strong><em>both</em></strong> <u>underlined</u> <span style=\"color: red\">red</span> x<sup>2</sup></p>"),
            "***both*** underlined red x2"
        );
        assert_eq!(md("<p><code>a `tick` b</code> <code>&lt;T&gt;</code></p>"), "`` a `tick` b `` `<T>`");
        assert_eq!(md("<p><code>a ``two`` b</code><code>next</code></p>"), "``` a ``two`` b ``` `next`");
    }

    #[test]
    fn text_that_looks_like_markdown_is_escaped() {
        assert_eq!(
            md("<p>2 * 3 * 4, snake_case, _private, [1], a &lt;b&gt; c\\d, `tick`</p>"),
            "2 \\* 3 \\* 4, snake_case, \\_private, \\[1\\], a \\<b> c\\\\d, \\`tick\\`"
        );
        assert_eq!(
            md("<p># not a heading</p><p>- not a list</p><p>1. not numbered</p><p>&gt; not a quote</p><p>---</p>"),
            "\\# not a heading\n\n\\- not a list\n\n1\\. not numbered\n\n\\> not a quote\n\n\\---"
        );
        assert_eq!(md("<p>AT&amp;T, &amp;amp; and R&amp;D</p>"), "AT&T, \\&amp; and R&D");
    }

    #[test]
    fn entities_are_decoded() {
        assert_eq!(
            md("<p>Zaż&oacute;łć &amp; gęślą&nbsp;jaźń &mdash; &#261;&#x105; &hellip; &bogus; &#xZZ; 5 &lt; 6 &euro;</p>"),
            "Zażółć & gęślą jaźń — ąą … \\&bogus; \\&#xZZ; 5 \\< 6 €"
        );
        assert_eq!(decode_entities("a &amp;&amp; b & c &"), "a && b & c &");
    }

    #[test]
    fn links() {
        assert_eq!(
            md("<p>See <a href=\"https://example.com/a b?(x)\">the <strong>docs</strong></a>.</p>"),
            "See [the **docs**](https://example.com/a%20b?%28x%29)."
        );
        assert_eq!(
            md("<p><a href=\"https://example.com\"></a> <a name=\"anchor\">just text</a> <a href=\"javascript:alert(1)\">click</a></p>"),
            "<https://example.com> just text click"
        );
    }

    #[test]
    fn nested_lists() {
        let storage = "<ul><li>one</li><li><p>two</p><ol><li>first</li><li>second<ul><li>deep</li></ul></li></ol></li><li>three<br/>continued</li><li></li></ul>";

        assert_eq!(md(storage), "- one\n- two\n  1. first\n  2. second\n     - deep\n- three\\\n  continued");
        assert_eq!(md("<ol start=\"3\"><li>c</li><li><p>d</p><p>more d</p></li></ol>"), "3. c\n4. d\n\n   more d");
        assert_eq!(md("<ul><li>a</li><ul><li>stray</li></ul><li>b</li></ul>"), "- a\n  - stray\n- b");
        assert_eq!(md("<ul><ol><ul><li>first</li></ul></ol></ul>"), "- 1. - first");
        assert_eq!(md("<ol><ol><li>x</li></ol><li>y</li></ol>"), "1. 1. x\n2. y");
        assert_eq!(md("<ul><li>a</li><ul></ul></ul><p>b</p>"), "- a\n\nb");
        // Lists one after the other stay apart.
        assert_eq!(md("<ul><li>a</li></ul><ul><li>b<ul><li>c</li></ul></li></ul><ul><li>d</li></ul>"), "- a\n\n* b\n  - c\n\n- d");
        assert_eq!(md("<ol><li>a</li></ol><ol start=\"7\"><li>b</li></ol>"), "1. a\n\n7) b");
        assert_eq!(md("<ul><li><ul><li>x</li></ul><ul><li>y</li></ul></li></ul>"), "- - x\n  * y");
        assert_eq!(md("<p>Before</p><ul><li>item</li></ul><p>After</p>"), "Before\n\n- item\n\nAfter");
    }

    #[test]
    fn blockquotes_rules_and_preformatted_text() {
        assert_eq!(
            md("<blockquote><p>Quoted</p><p>twice</p><ul><li>x</li></ul></blockquote><hr/><p>after</p>"),
            "> Quoted\n>\n> twice\n>\n> - x\n\n---\n\nafter"
        );
        assert_eq!(md("<pre>line 1\n  indented &lt;tag&gt;\n</pre>"), "```\nline 1\n  indented <tag>\n```");
    }

    #[test]
    fn tables_become_gfm_tables() {
        let storage = "<table><colgroup><col/><col/></colgroup><tbody><tr><th>Name</th><th><p>Value</p></th></tr><tr><td>a|b</td><td><p>one</p><p>two<br/>three</p></td></tr><tr><td colspan=\"2\">wide</td></tr><tr><td>short</td></tr></tbody></table>";

        assert_eq!(md(storage), "| Name | Value |\n| --- | --- |\n| a\\|b | one<br>two<br>three |\n| wide | |\n| short | |");
        assert_eq!(
            md("<table><tr><td>no</td><td>header</td></tr><tr><td><ul><li>x</li><li>y</li></ul></td><td></td></tr></table>"),
            "| | |\n| --- | --- |\n| no | header |\n| - x<br>- y | |"
        );
        assert_eq!(md("<table></table><p>x</p>"), "x");
    }

    #[test]
    fn images_keep_their_alt_text_or_file_name() {
        assert_eq!(md("<p><img src=\"https://example.com/a.png\" alt=\"A diagram\"/></p>"), "![A diagram](https://example.com/a.png)");
        assert_eq!(readable("<p><img src=\"/download/attachments/1/shot.png?version=2\"/></p>"), "*(image: shot.png)*");
        assert_eq!(readable("<p><ac:image ac:alt=\"Flow\"><ri:attachment ri:filename=\"flow.png\"/></ac:image></p>"), "*(image: Flow)*");
        assert_eq!(readable("<ac:image ac:width=\"200\"><ri:attachment ri:filename=\"my_flow.png\" /></ac:image>"), "*(image: my_flow.png)*");
        assert_eq!(md("<ac:image><ri:url ri:value=\"https://example.com/x.png\"/></ac:image>"), "![image](https://example.com/x.png)");
    }

    #[test]
    fn the_code_macro_becomes_a_fenced_block() {
        let storage = "<ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\"><ac:parameter ac:name=\"language\">Python</ac:parameter><ac:parameter ac:name=\"title\">example.py</ac:parameter><ac:plain-text-body><![CDATA[def f(x):\n    return x * 2  # <not> &amp; escaped\n]]></ac:plain-text-body></ac:structured-macro>";

        assert_eq!(readable(storage), "```python\ndef f(x):\n    return x * 2  # <not> &amp; escaped\n```");
        assert_eq!(
            md("<ac:structured-macro ac:name=\"code\"><ac:plain-text-body><![CDATA[a ``` b]]></ac:plain-text-body></ac:structured-macro>"),
            "````\na ``` b\n````"
        );
        assert_eq!(md("<ac:structured-macro ac:name=\"code\"><ac:parameter ac:name=\"language\">none</ac:parameter><ac:plain-text-body><![CDATA[x]]]]><![CDATA[>y]]></ac:plain-text-body></ac:structured-macro>"), "```\nx]]>y\n```");
        assert_eq!(
            md("<ac:structured-macro ac:name=\"noformat\"><ac:plain-text-body><![CDATA[plain]]></ac:plain-text-body></ac:structured-macro>"),
            "```\nplain\n```"
        );
        assert_eq!(md("<ul><li>Run:<ac:structured-macro ac:name=\"code\"><ac:parameter ac:name=\"language\">bash</ac:parameter><ac:plain-text-body><![CDATA[make\n\nmake install]]></ac:plain-text-body></ac:structured-macro></li></ul>"), "- Run:\n\n  ```bash\n  make\n\n  make install\n  ```");
    }

    #[test]
    fn panels_become_quotes_with_a_bold_label() {
        assert_eq!(
            md("<ac:structured-macro ac:name=\"info\"><ac:rich-text-body><p>Read this.</p></ac:rich-text-body></ac:structured-macro>"),
            "> **Info**\n>\n> Read this."
        );
        assert_eq!(
            md("<ac:structured-macro ac:name=\"warning\"><ac:parameter ac:name=\"title\">Careful</ac:parameter><ac:rich-text-body><p>One</p><ul><li>two</li></ul></ac:rich-text-body></ac:structured-macro>"),
            "> **Warning:** Careful\n>\n> One\n>\n> - two"
        );
        assert_eq!(md("<ac:structured-macro ac:name=\"note\"><ac:rich-text-body><p>n</p></ac:rich-text-body></ac:structured-macro><ac:structured-macro ac:name=\"tip\"><ac:rich-text-body><p>t</p></ac:rich-text-body></ac:structured-macro>"), "> **Note**\n>\n> n\n\n> **Tip**\n>\n> t");
        assert_eq!(readable("<ac:structured-macro ac:name=\"panel\"><ac:parameter ac:name=\"title\">Box</ac:parameter><ac:rich-text-body><p>in</p></ac:rich-text-body></ac:structured-macro>"), "> **Box**\n>\n> in");

        let adf = "<ac:adf-extension><ac:adf-node type=\"panel\"><ac:adf-attribute key=\"panel-type\">note</ac:adf-attribute><ac:adf-content><p>New editor</p></ac:adf-content></ac:adf-node><ac:adf-fallback><div class=\"panel\"><p>New editor</p></div></ac:adf-fallback></ac:adf-extension>";
        assert_eq!(readable(adf), "> **Note**\n>\n> New editor");
    }

    #[test]
    fn other_macros_read_as_their_content_without_their_parameters() {
        assert_eq!(readable("<ac:structured-macro ac:name=\"toc\"><ac:parameter ac:name=\"maxLevel\">2</ac:parameter></ac:structured-macro><p>x</p>"), "x");
        assert_eq!(readable("<ac:structured-macro ac:name=\"expand\"><ac:parameter ac:name=\"title\">Details</ac:parameter><ac:rich-text-body><p>Hidden</p></ac:rich-text-body></ac:structured-macro>"), "**Details**\n\nHidden");
        assert_eq!(readable("<ac:structured-macro ac:name=\"excerpt\"><ac:parameter ac:name=\"hidden\">true</ac:parameter><ac:rich-text-body><p>Kept</p></ac:rich-text-body></ac:structured-macro>"), "Kept");
        assert_eq!(readable("<p>Tracked in <ac:structured-macro ac:name=\"jira\"><ac:parameter ac:name=\"server\">Jira</ac:parameter><ac:parameter ac:name=\"key\">WEB-12</ac:parameter></ac:structured-macro> <ac:structured-macro ac:name=\"status\"><ac:parameter ac:name=\"colour\">Green</ac:parameter><ac:parameter ac:name=\"title\">DONE</ac:parameter></ac:structured-macro></p>"), "Tracked in WEB-12 **DONE**");
        assert_eq!(readable("<ac:layout><ac:layout-section ac:type=\"two_equal\"><ac:layout-cell><p>left</p></ac:layout-cell><ac:layout-cell><p>right</p></ac:layout-cell></ac:layout-section></ac:layout>"), "left\n\nright");
    }

    #[test]
    fn page_links_become_wiki_links() {
        assert_eq!(md("<p>See <ac:link><ri:page ri:content-title=\"Release plan\"/></ac:link>.</p>"), "See [[Release plan]].");
        assert_eq!(md("<p><ac:link><ri:page ri:content-title=\"Release plan\" ri:space-key=\"OPS\"/><ac:plain-text-link-body><![CDATA[the plan]]></ac:plain-text-link-body></ac:link></p>"), "[[OPS:Release plan|the plan]]");
        assert_eq!(readable("<p><ac:link><ri:page ri:content-title=\"Płatności\"/><ac:link-body>płatności</ac:link-body></ac:link> <ac:link><ri:page ri:content-title=\"Home\" ri:space-key=\"~jan\"/></ac:link></p>"), "[[Płatności]] [[Home]]");
        assert_eq!(readable("<p><ac:link><ri:page ri:content-title=\"A | B\"/></ac:link>, <ac:link><ri:attachment ri:filename=\"spec_v2.pdf\"/></ac:link>, <ac:link ac:anchor=\"top\"><ac:plain-text-link-body><![CDATA[up]]></ac:plain-text-link-body></ac:link>, <ac:link><ri:user ri:account-id=\"42\"/></ac:link>!</p>"), "A | B, spec_v2.pdf, up, !");
    }

    #[test]
    fn task_lists_become_checkboxes() {
        let storage = "<ac:task-list>\n<ac:task><ac:task-id>1</ac:task-id><ac:task-status>incomplete</ac:task-status><ac:task-body><span class=\"placeholder-inline-tasks\">Order <strong>keys</strong></span></ac:task-body></ac:task>\n<ac:task><ac:task-id>2</ac:task-id><ac:task-status>complete</ac:task-status><ac:task-body>Book the window<ac:task-list><ac:task><ac:task-status>incomplete</ac:task-status><ac:task-body>Tell support</ac:task-body></ac:task></ac:task-list></ac:task-body></ac:task>\n</ac:task-list>";

        assert_eq!(md(storage), "- [ ] Order **keys**\n- [x] Book the window\n  - [ ] Tell support");
        assert_eq!(
            md("<ac:task-list><ac:task><ac:task-id>7</ac:task-id><ac:task-uuid>4f1c0e2a-1</ac:task-uuid><ac:task-status>incomplete</ac:task-status><ac:task-body>Cloud</ac:task-body></ac:task></ac:task-list>"),
            "- [ ] Cloud"
        );
    }

    #[test]
    fn unknown_tags_are_dropped_and_their_text_kept() {
        assert_eq!(readable("<p>Some <blink>old</blink> <ac:unknown-thing>markup</ac:unknown-thing><ac:placeholder>type here</ac:placeholder> <time datetime=\"2026-03-01\"/> <ac:emoticon ac:name=\"tick\"/></p>"), "Some old markup 2026-03-01 ✓");
        assert_eq!(
            md("<div><span>a</span><custom>b</custom></div><section>c</section><!-- comment --><?xml version=\"1.0\"?><!DOCTYPE html>"),
            "ab\n\nc"
        );
    }

    #[test]
    fn broken_markup_does_not_break_the_converter() {
        assert_eq!(md("<p>unclosed <strong>bold<p>next</p>"), "unclosed **bold next**");
        assert_eq!(md("</p>stray close</div> text <"), "stray close text \\<");
        assert_eq!(md("<p>a < b and <3</p>"), "a \\< b and \\<3");
        assert_eq!(md("<p attr=\"never closed"), "\\<p attr=\"never closed");
        assert_eq!(md("<![CDATA[unterminated"), "unterminated");
        assert_eq!(md(""), "");
        assert_eq!(md(&"<div>".repeat(5000)), "");
        assert_eq!(md(&format!("{}deep{}", "<ul><li>".repeat(300), "</li></ul>".repeat(300))).lines().count(), 1);
    }

    #[test]
    fn text_in_any_alphabet_right_after_a_tag() {
        assert_eq!(md("<p>Żółta kartka</p><p><strong>ąę</strong>ść</p>€<br/>→ koniec"), "Żółta kartka\n\n**ąę**ść\n\n€\\\n→ koniec");
    }

    /// Markup glued together at random: whatever comes in, the converter answers.
    #[test]
    fn random_markup_never_panics() {
        let pieces = [
            "<p>",
            "</p>",
            "<ul>",
            "<li>",
            "</li>",
            "</ul>",
            "<ol>",
            "<table>",
            "<tr>",
            "<td>",
            "<th colspan=\"3\">",
            "</table>",
            "<br/>",
            "<strong>",
            "</strong>",
            "<a href=\"x y\">",
            "</a>",
            "<![CDATA[",
            "]]>",
            "<ac:structured-macro ac:name=\"code\">",
            "<ac:plain-text-body>",
            "</ac:structured-macro>",
            "<ac:parameter ac:name=\"language\">",
            "<ac:task-list>",
            "<ac:task>",
            "<ac:task-body>",
            "<ac:link>",
            "<ri:page ri:content-title=\"Zażółć\"/>",
            "<",
            ">",
            "&",
            "&amp;",
            "&#x;",
            "\"",
            "'",
            "=",
            "/",
            "żółć ",
            "text ",
            "\n",
            "*",
            "_",
            "`",
            "[[",
            "]]",
            "|",
            "# ",
            "- ",
            "1. ",
            "<!--",
            "-->",
            "<h2>",
            "</h2>",
            "<blockquote>",
            "<pre>",
            "</pre>",
            "<ac:structured-macro ac:name=\"info\"><ac:rich-text-body>",
            "</ac:rich-text-body>",
            "<img src=\"ż\"",
            "🙂",
        ];
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;

        for _ in 0..3000 {
            let mut storage = String::new();

            for _ in 0..40 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                storage.push_str(pieces[(state % pieces.len() as u64) as usize]);
            }

            for markdown in [md(&storage), readable(&storage)] {
                assert!(!markdown.contains(BREAK), "{storage}");
            }
        }
    }

    #[test]
    fn a_whole_page() {
        let storage = r#"<h1>Wdrożenie</h1>
<p>Opis procesu dla <ac:link><ri:page ri:content-title="Architektura sklepu" /></ac:link>, zob. WEB-13.</p>
<ac:structured-macro ac:name="warning" ac:schema-version="1"><ac:rich-text-body><p>Tylko w oknie serwisowym.</p></ac:rich-text-body></ac:structured-macro>
<ol>
  <li>Oznacz wydanie</li>
  <li>Zatwierdź w potoku</li>
</ol>
<ac:task-list><ac:task><ac:task-status>incomplete</ac:task-status><ac:task-body>Zapowiedź na kanale</ac:task-body></ac:task></ac:task-list>
<table><tbody><tr><th>Krok</th><th>Kto</th></tr><tr><td>Tag</td><td>Dyżurny</td></tr></tbody></table>"#;

        assert_eq!(
            md(storage),
            "# Wdrożenie\n\nOpis procesu dla [[Architektura sklepu]], zob. WEB-13.\n\n> **Warning**\n>\n> Tylko w oknie serwisowym.\n\n1. Oznacz wydanie\n2. Zatwierdź w potoku\n\n- [ ] Zapowiedź na kanale\n\n| Krok | Kto |\n| --- | --- |\n| Tag | Dyżurny |"
        );
    }

    #[test]
    fn what_markdown_cannot_say_is_locked_and_kept_byte_for_byte() {
        let toc = r#"<ac:structured-macro ac:name="toc"><ac:parameter ac:name="maxLevel">2</ac:parameter></ac:structured-macro>"#;
        let jira = r#"<ac:structured-macro ac:name="jira"><ac:parameter ac:name="server">Jira</ac:parameter><ac:parameter ac:name="key">WEB-12</ac:parameter></ac:structured-macro>"#;
        let status = r#"<ac:structured-macro ac:name="status"><ac:parameter ac:name="colour">Green</ac:parameter><ac:parameter ac:name="title">DONE</ac:parameter></ac:structured-macro>"#;
        let mention = r#"<ac:link><ri:user ri:account-id="42"/></ac:link>"#;
        let attachment = r#"<ac:image ac:width="200"><ri:attachment ri:filename="flow.png"/></ac:image>"#;
        let code = r#"<ac:structured-macro ac:name="code"><ac:parameter ac:name="language">python</ac:parameter><ac:parameter ac:name="title">a.py</ac:parameter><ac:plain-text-body><![CDATA[print(1)]]></ac:plain-text-body></ac:structured-macro>"#;
        let nested = r#"<ac:structured-macro ac:name="jira"><ac:parameter ac:name="key">WEB-13</ac:parameter></ac:structured-macro>"#;
        let expand = format!(r#"<ac:structured-macro ac:name="expand"><ac:parameter ac:name="title">Details</ac:parameter><ac:rich-text-body><p>Hidden {nested}</p></ac:rich-text-body></ac:structured-macro>"#);
        let storage = format!("{toc}<p>Tracked in {jira} {status} by {mention} {attachment}.</p>{code}{expand}");

        let converted = convert_storage(&storage);

        assert_eq!(
            converted.markdown,
            format!(
                "```confluence-locked:toc:{}\n```\n\nTracked in [WEB-12](confluence-locked:jira:{}) [DONE](confluence-locked:status:{}) by [@user](confluence-locked:mention:{}) [image: flow.png](confluence-locked:image:{}).\n\n````confluence-locked:code:{}\n```python\nprint(1)\n```\n````\n\n```confluence-locked:expand:{}\n**Details**\n\nHidden WEB-13\n```",
                id(toc),
                id(jira),
                id(status),
                id(mention),
                id(attachment),
                id(code),
                id(&expand)
            )
        );
        // What is inside a locked element is part of it, not a locked element of its own.
        let kept: BTreeMap<String, String> = [toc, jira, status, mention, attachment, code, expand.as_str()].iter().map(|storage| (id(storage), storage.to_string())).collect();
        assert_eq!(converted.locked, kept);
        assert!(converted.losses.is_empty());
        // The same element is the same name on every import.
        assert_eq!(convert_storage(&storage), converted);
        assert_eq!(id(toc).len(), 16);
        // Without Confluence to keep them, each reads as what it says.
        assert_eq!(
            unlock(&converted.markdown, &converted.locked),
            "Tracked in WEB-12 **DONE** by @user *(image: flow.png)*.\n\n```python\nprint(1)\n```\n\n**Details**\n\nHidden WEB-13"
        );
        // A mention by account reads as nothing, so it keeps its text; without its storage, each keeps its text.
        assert_eq!(
            unlock(&converted.markdown, &BTreeMap::new()),
            "Tracked in WEB-12 DONE by @user image: flow.png.\n\n```python\nprint(1)\n```\n\n**Details**\n\nHidden WEB-13"
        );
    }

    #[test]
    fn unlocking_keeps_where_an_element_stands_and_leaves_code_and_other_links_alone() {
        let markdown = "> ```confluence-locked:info:0123456789abcdef\n> **Info**\n>\n> x\n> ```\n\n- ```confluence-locked:expand:0123456789abcdef\n  **More**\n\n  y\n  ```\n- [a \\[b\\]](confluence-locked:status:0123456789abcdef) and [c](confluence-locked:date:fedcba9876543210) [d](https://x.org)\n\n| A |\n| --- |\n| [toc](confluence-locked:toc:0123456789abcdef) |\n\n```\n[e](confluence-locked:toc:0123456789abcdef)\n```\n\nText\n\n```confluence-locked:toc:0123456789abcdef\n```";

        assert_eq!(
            unlock(markdown, &BTreeMap::new()),
            "> **Info**\n>\n> x\n\n- **More**\n\n  y\n- a \\[b\\] and c [d](https://x.org)\n\n| A |\n| --- |\n| toc |\n\n```\n[e](confluence-locked:toc:0123456789abcdef)\n```\n\nText"
        );
        // An element with nothing to read goes, with the blank line that set it apart.
        assert_eq!(unlock("a\n\n```confluence-locked:toc:0123456789abcdef\n```\n\nb", &BTreeMap::new()), "a\n\nb");
        assert_eq!(unlock("```confluence-locked:toc:0123456789abcdef\n```\n\nb", &BTreeMap::new()), "b");
        // What only looks like a marker is not one.
        let lookalike = "[x](confluence-locked:toc:short) [y](confluence-locked:toc) [q] \\[z](confluence-locked:toc:0123456789abcdef)";
        assert_eq!(unlock(lookalike, &BTreeMap::new()), lookalike);
        assert_eq!(unlock("Nothing locked.", &BTreeMap::new()), "Nothing locked.");

        // A block locked in a table cell keeps only its name in the link's text: what it says
        // comes from its storage, on the cell's one line.
        let toc = "<ac:structured-macro ac:name=\"toc\"/>";
        let expand = "<ac:structured-macro ac:name=\"expand\"><ac:parameter ac:name=\"title\">More</ac:parameter><ac:rich-text-body><p>m | n</p><p>o</p></ac:rich-text-body></ac:structured-macro>";
        let table = convert_storage(&format!("<table><tbody><tr><th>A</th><th>B</th></tr><tr><td>{toc}</td><td><p>x {expand}</p></td></tr></tbody></table>"));
        assert_eq!(unlock(&table.markdown, &table.locked), "| A | B |\n| --- | --- |\n| toc | x **More**<br>m \\| n<br>o |");
    }

    #[test]
    fn more_locked_elements() {
        let personal = r#"<ac:link><ri:page ri:content-title="Home" ri:space-key="~jan"/></ac:link>"#;
        let anchor = r#"<ac:link ac:anchor="top"><ac:plain-text-link-body><![CDATA[up]]></ac:plain-text-link-body></ac:link>"#;
        let file = r#"<ac:link><ri:attachment ri:filename="spec_v2.pdf"/></ac:link>"#;
        let formatted = r#"<ac:link><ri:page ri:content-title="Plan"/><ac:link-body><strong>the</strong> plan</ac:link-body></ac:link>"#;
        let tick = r#"<ac:emoticon ac:name="tick"/>"#;
        let date = r#"<time datetime="2026-03-01"/>"#;
        let named = r#"<ac:link><ri:user ri:username="jan.kowalski"/></ac:link>"#;
        let storage = format!("<p>{personal} {anchor} {file} {formatted} {tick} {date} {named}</p>");

        assert_eq!(
            md(&storage),
            format!(
                "[Home](confluence-locked:link:{}) [up](confluence-locked:link:{}) [spec_v2.pdf](confluence-locked:attachment:{}) [the plan](confluence-locked:link:{}) [✓](confluence-locked:emoticon:{}) [2026-03-01](confluence-locked:date:{}) [@jan.kowalski](confluence-locked:mention:{})",
                id(personal),
                id(anchor),
                id(file),
                id(formatted),
                id(tick),
                id(date),
                id(named)
            )
        );

        // A link around a locked element is locked whole, and only it is kept.
        let jira = r#"<ac:structured-macro ac:name="jira"><ac:parameter ac:name="key">WEB-1</ac:parameter></ac:structured-macro>"#;
        let link = format!(r#"<a href="https://example.com">see {jira}</a>"#);
        let converted = convert_storage(&format!("<p>{link}</p>"));
        assert_eq!(converted.markdown, format!("[see WEB-1](confluence-locked:link:{})", id(&link)));
        assert_eq!(converted.locked.keys().cloned().collect::<Vec<_>>(), [id(&link)]);
        let link = r#"<a href="https://example.com">see <ac:link><ri:page ri:content-title="Page"/></ac:link></a>"#;
        assert_eq!(md(&format!("<p>{link}</p>")), format!("[see](confluence-locked:link:{})", id(link)));

        // Panels with parameters the Markdown has no place for, the panel macro and new-editor panels.
        let icon = r#"<ac:structured-macro ac:name="info"><ac:parameter ac:name="icon">false</ac:parameter><ac:rich-text-body><p>x</p></ac:rich-text-body></ac:structured-macro>"#;
        assert_eq!(md(icon), format!("```confluence-locked:info:{}\n> **Info**\n>\n> x\n```", id(icon)));
        let adf = "<ac:adf-extension><ac:adf-node type=\"panel\"><ac:adf-content><p>n</p></ac:adf-content></ac:adf-node></ac:adf-extension>";
        assert_eq!(md(adf), format!("```confluence-locked:panel:{}\n> n\n```", id(adf)));
        let layout = "<ac:layout><ac:layout-section ac:type=\"two_equal\"><ac:layout-cell><p>left</p></ac:layout-cell><ac:layout-cell><p>right</p></ac:layout-cell></ac:layout-section></ac:layout>";
        assert_eq!(md(layout), format!("```confluence-locked:layout:{}\nleft\n\nright\n```", id(layout)));
    }

    #[test]
    fn a_link_right_after_an_exclamation_mark_stays_a_link() {
        let status = "<ac:structured-macro ac:name=\"status\"><ac:parameter ac:name=\"title\">OK</ac:parameter></ac:structured-macro>";

        assert_eq!(md(&format!("<p>Hi!{status} Yes!<a href=\"https://x.org\">x</a></p>")), format!("Hi\\![OK](confluence-locked:status:{}) Yes\\![x](https://x.org)", id(status)));
    }

    #[test]
    fn writable_macros_stay_markdown() {
        assert_eq!(
            md("<ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\" ac:macro-id=\"abc\"><ac:parameter ac:name=\"language\">js</ac:parameter><ac:plain-text-body><![CDATA[x()]]></ac:plain-text-body></ac:structured-macro>"),
            "```javascript\nx()\n```"
        );
        assert_eq!(
            md("<ac:structured-macro ac:name=\"tip\"><ac:parameter ac:name=\"title\">Hint</ac:parameter><ac:rich-text-body><p>t</p></ac:rich-text-body></ac:structured-macro>"),
            "> **Tip:** Hint\n>\n> t"
        );
        assert!(convert_storage("<ac:structured-macro ac:name=\"note\"><ac:rich-text-body><p>n</p></ac:rich-text-body></ac:structured-macro>").locked.is_empty());
    }

    #[test]
    fn a_locked_block_in_a_table_cell_is_a_link() {
        let toc = "<ac:structured-macro ac:name=\"toc\"/>";
        let expand = "<ac:structured-macro ac:name=\"expand\"><ac:parameter ac:name=\"title\">More</ac:parameter><ac:rich-text-body><p>m</p></ac:rich-text-body></ac:structured-macro>";

        assert_eq!(
            md(&format!("<table><tbody><tr><th>A</th><th>B</th></tr><tr><td>{toc}</td><td><p>x {expand}</p></td></tr></tbody></table>")),
            format!("| A | B |\n| --- | --- |\n| [toc](confluence-locked:toc:{}) | x [expand: More](confluence-locked:expand:{}) |", id(toc), id(expand))
        );
    }

    #[test]
    fn a_quote_that_would_read_as_a_panel_is_locked() {
        let quote = "<blockquote><p><strong>Note</strong></p><p>x</p></blockquote>";

        assert_eq!(md(quote), format!("```confluence-locked:quote:{}\n> **Note**\n>\n> x\n```", id(quote)));
        assert_eq!(md("<blockquote><p><strong>Notes</strong></p></blockquote>"), "> **Notes**");

        // Quotes inside quotes are converted once per level, not twice.
        let deep = format!("{}<p>deep</p>{}", "<blockquote>".repeat(90), "</blockquote>".repeat(90));
        let started = std::time::Instant::now();
        assert!(md(&deep).ends_with("> deep"));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn broken_markup_is_not_locked() {
        let converted = convert_storage("<p>a<ac:structured-macro ac:name=\"toc\"></p><p>b</p>");

        assert_eq!(converted.markdown, "a\n\nb");
        assert!(converted.locked.is_empty());
        assert_eq!(converted.losses.into_iter().collect::<Vec<_>>(), [WriteBackLoss::Inexact]);

        // Closed itself, but with an unclosed element inside: not locked either; what is
        // inside and well-formed is.
        let status = "<ac:structured-macro ac:name=\"status\"><ac:parameter ac:name=\"title\">OK</ac:parameter></ac:structured-macro>";
        let converted = convert_storage(&format!("<ac:structured-macro ac:name=\"expand\"><ac:rich-text-body><p>x {status} <em>open</ac:rich-text-body></ac:structured-macro>"));
        assert_eq!(converted.locked.keys().cloned().collect::<Vec<_>>(), [id(status)]);

        // Nor is one that holds a stray closing tag or a `<` that opens nothing.
        let converted = convert_storage("<p><ac:structured-macro ac:name=\"toc\"></li></ac:structured-macro> <ac:structured-macro ac:name=\"toc\">a < b</ac:structured-macro></p>");
        assert!(converted.locked.is_empty());

        // The span of an element that closed is exactly its markup.
        let converted = convert_storage("<p>x</p><ac:structured-macro ac:name=\"toc\"><ac:parameter ac:name=\"a\">1</ac:parameter></ac:structured-macro> tail");
        assert_eq!(converted.locked.values().next().map(String::as_str), Some("<ac:structured-macro ac:name=\"toc\"><ac:parameter ac:name=\"a\">1</ac:parameter></ac:structured-macro>"));
    }

    #[test]
    fn a_locked_block_holding_backticks_gets_a_longer_fence() {
        let macro_ = "<ac:structured-macro ac:name=\"excerpt\"><ac:rich-text-body><ac:structured-macro ac:name=\"code\"><ac:plain-text-body><![CDATA[a ```` b]]></ac:plain-text-body></ac:structured-macro></ac:rich-text-body></ac:structured-macro>";

        assert_eq!(md(macro_), format!("``````confluence-locked:excerpt:{}\n`````\na ```` b\n`````\n``````", id(macro_)));
    }

    #[test]
    fn a_line_break_in_a_link_is_a_single_space() {
        assert_eq!(md("<p><a href=\"https://x.org\">a <br/> b<br/>c</a></p>"), "[a b c](https://x.org)");
    }

    #[test]
    fn a_link_whose_text_is_its_address_is_written_in_angle_brackets() {
        assert_eq!(md("<p><a href=\"https://example.com/x\">https://example.com/x</a></p>"), "<https://example.com/x>");
        assert_eq!(md("<p><a href=\"/relative\">/relative</a></p>"), "[/relative](/relative)");
    }

    #[test]
    fn losses_name_what_the_markdown_drops() {
        let losses = |storage: &str| convert_storage(storage).losses.into_iter().collect::<Vec<_>>();

        assert_eq!(losses("<p>plain <strong>bold</strong> <a href=\"https://x.org\">x</a></p>"), []);
        assert_eq!(losses("<p><u>under</u></p>"), [WriteBackLoss::Formatting]);
        assert_eq!(losses("<p style=\"text-align: center;\">centred</p>"), [WriteBackLoss::Formatting]);
        assert_eq!(losses("<p><span style=\"color: red\">red</span></p>"), [WriteBackLoss::Formatting]);
        for page in [
            "<p>a <ac:inline-comment-marker ac:ref=\"6f1c\">b</ac:inline-comment-marker></p>",
            "<p><code>a <ac:inline-comment-marker ac:ref=\"6f1c\">b</ac:inline-comment-marker></code></p>",
            "<pre>a <ac:inline-comment-marker ac:ref=\"6f1c\">b</ac:inline-comment-marker></pre>",
            "<h2>a <ac:inline-comment-marker ac:ref=\"6f1c\">b</ac:inline-comment-marker></h2>",
            "<table><tr><td>a <ac:inline-comment-marker ac:ref=\"6f1c\">b</ac:inline-comment-marker></td></tr></table>",
        ] {
            assert_eq!(losses(page), [WriteBackLoss::InlineComments], "{page}");
        }
        assert_eq!(losses("<table><tr><td colspan=\"2\">wide</td></tr></table>"), [WriteBackLoss::MergedCells]);
        assert_eq!(losses("<table><tr><td><ul><li>x</li></ul></td></tr></table>"), [WriteBackLoss::CellStructure]);
        assert_eq!(losses("<table><tr><td><p>one</p><p>two</p></td></tr></table>"), [WriteBackLoss::CellStructure]);
        // Inside a locked element nothing is lost: it is written back as it was.
        assert_eq!(losses("<ac:structured-macro ac:name=\"expand\"><ac:rich-text-body><p><u>x</u></p></ac:rich-text-body></ac:structured-macro>"), []);
    }
}
