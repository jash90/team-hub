//! Markdown written in the wiki to Confluence storage format, the other way round from
//! `convert.rs`: what that writes, this reads back, so that a page imported and written back
//! unchanged reads the same when imported again. A pure function of the text and of the locked
//! elements kept for the page.
//!
//! Read back: headings, paragraphs, line breaks, strong, emphasis, strikethrough, inline code,
//! links, images on the web (as `ac:image` with `ri:url`), lists, task lists (`ac:task-list`),
//! tables, rules, quotes, a quote that opens with `**Info**`, `**Note**`, `**Warning**` or
//! `**Tip**` (with `:` and a title or without) as that panel, fenced and indented code as the
//! code macro with its language, and `[[Title]]`, `[[SPACE:Title]]` and `[[Title|text]]` as a
//! link to the page (`ac:link`).
//!
//! A locked element (see `convert.rs`) is written back byte for byte from the storage kept for
//! the page, and from nowhere else: a marker whose hash the page does not have is written as
//! the text it shows, and reported in [`Exported::rejected`]. So is everything else that would
//! be markup: HTML in the Markdown is text, every text and attribute is escaped, code is CDATA,
//! links to `javascript:`, `vbscript:` and `data:` are their text, and characters XML does not
//! allow are dropped.
//!
//! Not read back, since Markdown does not tell them from plain text: an issue key is text, not
//! the Jira macro (an imported Jira macro is locked and goes back as it was), and `@name` is
//! text, not a mention.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::convert::{self, language_name, WriteBackLoss, LOCKED, PANELS, UNSAFE_SCHEMES};

/// Containers opened one inside another. Past the last of them nothing more is opened and what
/// is inside goes into the innermost one, so writing never recurses deeper than this.
const MAX_DEPTH: usize = 40;

/// A page written back to storage format.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Exported {
    pub storage: String,
    /// Hashes of locked elements the Markdown names that the page does not have (typed or
    /// copied from another page). They are written as the text they show.
    pub rejected: Vec<String>,
    /// Hashes of the page's locked elements the Markdown no longer names: they were deleted
    /// in the wiki and are not written.
    pub missing: Vec<String>,
}

/// One character of text, and whether it was written as it reads: an escaped `\[` or an
/// entity is never part of `[[...]]`.
type Char = (char, bool);

#[derive(Debug, Clone, PartialEq)]
enum Inline {
    Text(Vec<Char>),
    Code(String),
    Strong(Vec<Inline>),
    Emphasis(Vec<Inline>),
    Strike(Vec<Inline>),
    Link { kind: LinkType, target: String, children: Vec<Inline> },
    Image { target: String, alt: Vec<Inline> },
    SoftBreak,
    HardBreak,
    Html(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Block {
    Paragraph(Vec<Inline>),
    /// The text of an item of a tight list, which has no paragraph around it.
    Plain(Vec<Inline>),
    Heading(u8, Vec<Inline>),
    Code { info: String, text: String },
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<Item> },
    Table { head: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>> },
    Rule,
    Html(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Item {
    /// `Some` for a task: done when `true`.
    task: Option<bool>,
    blocks: Vec<Block>,
}

enum Frame {
    Root(Vec<Block>),
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<Item> },
    Item(Item),
    Table { head: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>>, row: Vec<Vec<Inline>> },
}

#[derive(Clone, Copy, PartialEq)]
enum TextKind {
    Paragraph,
    Plain,
    Heading(u8),
    Cell,
}

enum Mark {
    Root,
    Strong,
    Emphasis,
    Strike,
    Link { kind: LinkType, target: String },
    Image { target: String },
}

/// Turns the events of the Markdown parser into blocks.
struct Reader<'m> {
    markdown: &'m str,
    escaped: HashSet<usize>,
    frames: Vec<Frame>,
    /// Block containers past `MAX_DEPTH` that were not opened.
    skipped: usize,
    text: Option<(TextKind, Vec<(Mark, Vec<Inline>)>)>,
    /// Inline marks past `MAX_DEPTH` that were not opened.
    skipped_marks: usize,
    code: Option<(String, String)>,
    html: Option<String>,
}

/// Where the Markdown escapes a character with a backslash: the byte offset of each character
/// written after a `\\`.
fn escapes(markdown: &str) -> HashSet<usize> {
    let mut escaped = HashSet::new();
    let mut chars = markdown.char_indices().peekable();

    while let Some((_, character)) = chars.next() {
        if character == '\\' {
            if let Some(&(at, next)) = chars.peek() {
                if next.is_ascii_punctuation() {
                    escaped.insert(at);
                    chars.next();
                }
            }
        }
    }

    escaped
}

/// Lines `text` up with how it is written in `raw`, which starts at byte `start` of the
/// Markdown: a character written as it reads may be syntax, one that was escaped or written as
/// an entity may not.
fn align(text: &str, raw: &str, start: usize, escaped: &HashSet<usize>) -> Vec<Char> {
    let mut chars = Vec::with_capacity(text.len());
    let mut raw = raw.char_indices().peekable();
    let mut text = text.chars().peekable();

    while let Some(&character) = text.peek() {
        match raw.peek().copied() {
            Some((at, written)) if written == character => {
                raw.next();
                chars.push((character, !escaped.contains(&(start + at))));
                text.next();
            }
            // The backslash of an escape, which the text does not have.
            Some((_, '\\')) => {
                raw.next();
            }
            Some((_, '&')) => {
                // An entity: everything up to its `;` stands for this one character.
                for (length, (_, part)) in raw.by_ref().enumerate() {
                    if part == ';' || length > 32 {
                        break;
                    }
                }

                chars.push((character, false));
                text.next();
            }
            _ => break,
        }
    }

    // Whatever could not be lined up is taken as text, never as syntax.
    chars.extend(text.map(|character| (character, false)));

    chars
}

impl<'m> Reader<'m> {
    fn new(markdown: &'m str) -> Self {
        Self { markdown, escaped: escapes(markdown), frames: vec![Frame::Root(Vec::new())], skipped: 0, text: None, skipped_marks: 0, code: None, html: None }
    }

    fn read(mut self) -> Vec<Block> {
        let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;

        for (event, range) in Parser::new_ext(self.markdown, options).into_offset_iter() {
            let raw = self.markdown.get(range.clone()).unwrap_or("");
            self.event(event, raw, range.start);
        }

        self.close_text();

        while self.frames.len() > 1 {
            self.close_frame();
        }

        match self.frames.pop() {
            Some(Frame::Root(blocks)) => blocks,
            _ => Vec::new(),
        }
    }

    fn event(&mut self, event: Event, raw: &str, start: usize) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => {
                if let Some((_, code)) = self.code.as_mut() {
                    code.push_str(&text);
                } else if let Some(html) = self.html.as_mut() {
                    html.push_str(&text);
                } else {
                    let chars = align(&text, raw, start, &self.escaped);
                    self.inline(Inline::Text(chars));
                }
            }
            Event::Code(code) => self.inline(Inline::Code(code.to_string())),
            Event::Html(html) => match self.html.as_mut() {
                Some(block) => block.push_str(&html),
                None => self.inline(Inline::Html(html.to_string())),
            },
            Event::InlineHtml(html) => self.inline(Inline::Html(html.to_string())),
            Event::SoftBreak => self.inline(Inline::SoftBreak),
            Event::HardBreak => self.inline(Inline::HardBreak),
            Event::Rule => {
                self.close_text();
                self.push_block(Block::Rule);
            }
            Event::TaskListMarker(done) => {
                if let Some(Frame::Item(item)) = self.frames.iter_mut().rev().find(|frame| matches!(frame, Frame::Item(_))) {
                    item.task = Some(done);
                }
            }
            Event::FootnoteReference(text) | Event::InlineMath(text) | Event::DisplayMath(text) => {
                self.inline(Inline::Text(text.chars().map(|character| (character, false)).collect()))
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => self.open_text(TextKind::Paragraph),
            Tag::Heading { level, .. } => self.open_text(TextKind::Heading(level as u8)),
            Tag::TableCell => self.open_text(TextKind::Cell),
            Tag::BlockQuote(_) => self.open_frame(Frame::Quote(Vec::new())),
            Tag::List(start) => self.open_frame(Frame::List { start, items: Vec::new() }),
            Tag::Item => self.open_frame(Frame::Item(Item::default())),
            Tag::Table(_) => self.open_frame(Frame::Table { head: Vec::new(), rows: Vec::new(), row: Vec::new() }),
            Tag::TableHead | Tag::TableRow => {}
            Tag::CodeBlock(kind) => {
                self.close_text();

                let info = match kind {
                    CodeBlockKind::Fenced(info) => info.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((info, String::new()));
            }
            Tag::HtmlBlock => {
                self.close_text();
                self.html = Some(String::new());
            }
            Tag::Emphasis => self.open_mark(Mark::Emphasis),
            Tag::Strong => self.open_mark(Mark::Strong),
            Tag::Strikethrough => self.open_mark(Mark::Strike),
            Tag::Link { link_type, dest_url, .. } => self.open_mark(Mark::Link { kind: link_type, target: dest_url.to_string() }),
            Tag::Image { dest_url, .. } => self.open_mark(Mark::Image { target: dest_url.to_string() }),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.close_text(),
            TagEnd::TableCell => {
                let cell = self.take_text();

                if let Some(Frame::Table { row, .. }) = self.frames.last_mut() {
                    row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(Frame::Table { head, row, .. }) = self.frames.last_mut() {
                    *head = std::mem::take(row);
                }
            }
            TagEnd::TableRow => {
                if let Some(Frame::Table { rows, row, .. }) = self.frames.last_mut() {
                    rows.push(std::mem::take(row));
                }
            }
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item | TagEnd::Table => {
                self.close_text();

                if self.skipped > 0 {
                    self.skipped -= 1;
                } else {
                    self.close_frame();
                }
            }
            TagEnd::CodeBlock => {
                if let Some((info, text)) = self.code.take() {
                    self.push_block(Block::Code { info, text });
                }
            }
            TagEnd::HtmlBlock => {
                if let Some(html) = self.html.take() {
                    self.push_block(Block::Html(html));
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image => self.close_mark(),
            _ => {}
        }
    }

    fn open_frame(&mut self, frame: Frame) {
        self.close_text();

        if self.frames.len() > MAX_DEPTH {
            self.skipped += 1;
        } else {
            self.frames.push(frame);
        }
    }

    fn close_frame(&mut self) {
        let Some(frame) = self.frames.pop() else { return };
        let block = match frame {
            Frame::Root(blocks) => {
                // Never popped while reading; put back if it is.
                self.frames.push(Frame::Root(blocks));

                return;
            }
            Frame::Quote(blocks) => Block::Quote(blocks),
            Frame::List { start, items } => Block::List { start, items },
            Frame::Item(item) => {
                match self.frames.last_mut() {
                    Some(Frame::List { items, .. }) => items.push(item),
                    // An item outside a list cannot happen; its blocks are kept anyway.
                    _ => {
                        for block in item.blocks {
                            self.push_block(block);
                        }
                    }
                }

                return;
            }
            Frame::Table { head, rows, .. } => Block::Table { head, rows },
        };

        self.push_block(block);
    }

    fn push_block(&mut self, block: Block) {
        match self.frames.last_mut() {
            Some(Frame::Root(blocks) | Frame::Quote(blocks)) => blocks.push(block),
            Some(Frame::Item(item)) => item.blocks.push(block),
            // Blocks never come straight into a list or a table; keep them in the item or root.
            Some(Frame::List { items, .. }) => match items.last_mut() {
                Some(item) => item.blocks.push(block),
                None => items.push(Item { task: None, blocks: vec![block] }),
            },
            Some(Frame::Table { .. }) | None => {}
        }
    }

    fn open_text(&mut self, kind: TextKind) {
        self.close_text();
        self.text = Some((kind, vec![(Mark::Root, Vec::new())]));
        self.skipped_marks = 0;
    }

    /// Ends the open text and returns what it holds, with every mark still open closed.
    fn take_text(&mut self) -> Vec<Inline> {
        let Some((_, mut marks)) = self.text.take() else { return Vec::new() };

        while marks.len() > 1 {
            let Some((mark, children)) = marks.pop() else { break };

            if let Some((_, parent)) = marks.last_mut() {
                parent.push(wrap(mark, children));
            }
        }

        marks.pop().map(|(_, children)| children).unwrap_or_default()
    }

    fn close_text(&mut self) {
        let Some(kind) = self.text.as_ref().map(|(kind, _)| *kind) else { return };
        let inlines = self.take_text();

        if inlines.is_empty() && kind != TextKind::Cell {
            return;
        }

        let block = match kind {
            TextKind::Paragraph => Block::Paragraph(inlines),
            TextKind::Plain => Block::Plain(inlines),
            TextKind::Heading(level) => Block::Heading(level, inlines),
            TextKind::Cell => return,
        };

        self.push_block(block);
    }

    fn inline(&mut self, inline: Inline) {
        if self.text.is_none() {
            // The text of an item of a tight list comes without a paragraph.
            self.open_text(TextKind::Plain);
        }

        if let Some((_, marks)) = self.text.as_mut() {
            if let Some((_, children)) = marks.last_mut() {
                children.push(inline);
            }
        }
    }

    fn open_mark(&mut self, mark: Mark) {
        if self.text.is_none() {
            self.open_text(TextKind::Plain);
        }

        if let Some((_, marks)) = self.text.as_mut() {
            if marks.len() > MAX_DEPTH {
                self.skipped_marks += 1;
            } else {
                marks.push((mark, Vec::new()));
            }
        }
    }

    fn close_mark(&mut self) {
        if self.skipped_marks > 0 {
            self.skipped_marks -= 1;

            return;
        }

        let Some((_, marks)) = self.text.as_mut() else { return };

        if marks.len() > 1 {
            if let Some((mark, children)) = marks.pop() {
                if let Some((_, parent)) = marks.last_mut() {
                    parent.push(wrap(mark, children));
                }
            }
        }
    }
}

fn wrap(mark: Mark, children: Vec<Inline>) -> Inline {
    match mark {
        Mark::Root => Inline::Strong(children),
        Mark::Strong => Inline::Strong(children),
        Mark::Emphasis => Inline::Emphasis(children),
        Mark::Strike => Inline::Strike(children),
        Mark::Link { kind, target } => Inline::Link { kind, target, children },
        Mark::Image { target } => Inline::Image { target, alt: children },
    }
}

// ---------- writing ----------

/// Whether XML 1.0 allows the character in a document.
fn allowed(character: char) -> bool {
    !matches!(character, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

fn escape_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());

    for character in text.chars().filter(|character| allowed(*character)) {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(character),
        }
    }

    escaped
}

fn escape_attribute(text: &str) -> String {
    escape_text(text).replace('"', "&quot;")
}

/// Text in a CDATA section, split where it holds `]]>`, which would end the section.
fn cdata(text: &str) -> String {
    let text: String = text.chars().filter(|character| allowed(*character)).collect();

    format!("<![CDATA[{}]]>", text.replace("]]>", "]]]]><![CDATA[>"))
}

/// A link target as it is written: without the characters XML does not allow, without the tabs
/// and line breaks a browser drops from a URL, and trimmed of the controls and spaces it drops
/// from its ends. `None` when that is empty or runs a script, so that what is checked is what
/// the browser reads (`&#1;javascript:` or `java&#9;script:` is `javascript:` to it).
fn safe_target(target: &str) -> Option<String> {
    let target: String = target.chars().filter(|character| allowed(*character) && !matches!(character, '\t' | '\n' | '\r')).collect();
    let target = target.trim_matches(|character: char| character <= ' ' || character.is_whitespace());
    let lower = target.to_lowercase();

    (!lower.is_empty() && !UNSAFE_SCHEMES.iter().any(|scheme| lower.starts_with(scheme))).then(|| target.to_string())
}

fn plain_of(inlines: &[Inline], text: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text(chars) => text.extend(chars.iter().map(|(character, _)| character)),
            Inline::Code(code) | Inline::Html(code) => text.push_str(code),
            Inline::Strong(children) | Inline::Emphasis(children) | Inline::Strike(children) | Inline::Link { children, .. } => plain_of(children, text),
            Inline::Image { alt, .. } => plain_of(alt, text),
            Inline::SoftBreak | Inline::HardBreak => text.push(' '),
        }
    }
}

/// The text of inline Markdown without its marks.
fn plain(inlines: &[Inline]) -> String {
    let mut text = String::new();
    plain_of(inlines, &mut text);

    text
}

/// Whether the inline Markdown is text only, with no marks, links or code.
fn text_only(inlines: &[Inline]) -> bool {
    inlines.iter().all(|inline| matches!(inline, Inline::Text(_) | Inline::SoftBreak))
}

/// The hash a locked marker names (`confluence-locked:name:hash`), if it is one.
fn locked_reference(reference: &str) -> Option<&str> {
    let rest = reference.strip_prefix(LOCKED)?.strip_prefix(':')?;

    Some(rest.rsplit(':').next().unwrap_or(rest))
}

/// The panel a quote stands for, its title, and how many of its blocks are the label.
fn panel(blocks: &[Block]) -> Option<(&'static str, Option<String>)> {
    let Some(Block::Paragraph(first)) = blocks.first() else { return None };
    let (Inline::Strong(label), rest) = first.split_first()? else { return None };

    if !text_only(label) {
        return None;
    }

    let label = plain(label);

    for (name, kind) in PANELS {
        if label == name && rest.is_empty() {
            return Some((kind, None));
        }

        if label == format!("{name}:") && text_only(rest) {
            let title = plain(rest).split_whitespace().collect::<Vec<_>>().join(" ");

            if !title.is_empty() {
                return Some((kind, Some(title)));
            }
        }
    }

    None
}

struct Writer<'l> {
    locked: &'l BTreeMap<String, String>,
    used: BTreeSet<String>,
    rejected: Vec<String>,
    out: String,
    tasks: u64,
}

impl Writer<'_> {
    /// The kept storage of the locked element a marker names; `None`, and the hash noted as
    /// rejected, when the page has no such element.
    fn locked(&mut self, reference: &str) -> Option<&str> {
        let id = locked_reference(reference)?;

        match self.locked.get(id) {
            Some(storage) => {
                self.used.insert(id.to_string());

                Some(storage.as_str())
            }
            None => {
                if !self.rejected.iter().any(|rejected| rejected == id) {
                    self.rejected.push(id.to_string());
                }

                None
            }
        }
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            self.block(block);
        }
    }

    fn block(&mut self, block: &Block) {
        match block {
            Block::Paragraph(inlines) => {
                self.out.push_str("<p>");
                self.inlines(inlines, false);
                self.out.push_str("</p>");
            }
            Block::Plain(inlines) => self.inlines(inlines, false),
            Block::Heading(level, inlines) => {
                self.out.push_str(&format!("<h{level}>"));
                self.inlines(inlines, false);
                self.out.push_str(&format!("</h{level}>"));
            }
            Block::Code { info, text } => self.code(info, text),
            Block::Quote(blocks) => match panel(blocks) {
                Some((kind, title)) => {
                    self.out.push_str(&format!("<ac:structured-macro ac:name=\"{kind}\" ac:schema-version=\"1\">"));

                    if let Some(title) = title {
                        self.out.push_str(&format!("<ac:parameter ac:name=\"title\">{}</ac:parameter>", escape_text(&title)));
                    }

                    self.out.push_str("<ac:rich-text-body>");
                    self.blocks(&blocks[1..]);
                    self.out.push_str("</ac:rich-text-body></ac:structured-macro>");
                }
                None => {
                    self.out.push_str("<blockquote>");
                    self.blocks(blocks);
                    self.out.push_str("</blockquote>");
                }
            },
            Block::List { start, items } => self.list(*start, items),
            Block::Table { head, rows } => {
                self.out.push_str("<table><tbody>");

                // An empty header row is how a table without one is written, unless it is all there is.
                if head.iter().any(|cell| !cell.is_empty()) || rows.is_empty() {
                    self.row(head, "th");
                }

                for row in rows {
                    self.row(row, "td");
                }

                self.out.push_str("</tbody></table>");
            }
            Block::Rule => self.out.push_str("<hr/>"),
            Block::Html(html) => {
                let html = html.trim_end();

                if !html.is_empty() {
                    self.out.push_str(&format!("<p>{}</p>", escape_text(html)));
                }
            }
        }
    }

    fn code(&mut self, info: &str, text: &str) {
        let word = info.split_whitespace().next().unwrap_or("");
        let text = text.strip_suffix('\n').unwrap_or(text);

        if word.starts_with(LOCKED) {
            if let Some(storage) = self.locked(word) {
                let storage = storage.to_string();
                self.out.push_str(&storage);

                return;
            }

            // Not a locked element of this page: what it holds is written as code, never as markup.
            self.code_macro("", text);
        } else {
            self.code_macro(&language_name(word), text);
        }
    }

    fn code_macro(&mut self, language: &str, text: &str) {
        self.out.push_str("<ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\">");

        if !language.is_empty() {
            self.out.push_str(&format!("<ac:parameter ac:name=\"language\">{}</ac:parameter>", escape_text(language)));
        }

        self.out.push_str(&format!("<ac:plain-text-body>{}</ac:plain-text-body></ac:structured-macro>", cdata(text)));
    }

    fn list(&mut self, start: Option<u64>, items: &[Item]) {
        if !items.is_empty() && items.iter().all(|item| item.task.is_some()) {
            self.out.push_str("<ac:task-list>");

            for item in items {
                self.tasks = self.tasks.saturating_add(1);
                let status = if item.task == Some(true) { "complete" } else { "incomplete" };

                self.out.push_str(&format!("<ac:task><ac:task-id>{}</ac:task-id><ac:task-status>{status}</ac:task-status><ac:task-body>", self.tasks));
                self.blocks(&item.blocks);
                self.out.push_str("</ac:task-body></ac:task>");
            }

            self.out.push_str("</ac:task-list>");

            return;
        }

        let tag = match start {
            Some(1) => {
                self.out.push_str("<ol>");
                "ol"
            }
            Some(start) => {
                self.out.push_str(&format!("<ol start=\"{start}\">"));
                "ol"
            }
            None => {
                self.out.push_str("<ul>");
                "ul"
            }
        };

        for item in items {
            self.out.push_str("<li>");

            // A task in a list that is not all tasks keeps its box as text.
            match item.task {
                Some(true) => self.out.push_str("[x] "),
                Some(false) => self.out.push_str("[ ] "),
                None => {}
            }

            self.blocks(&item.blocks);
            self.out.push_str("</li>");
        }

        self.out.push_str(&format!("</{tag}>"));
    }

    fn row(&mut self, cells: &[Vec<Inline>], tag: &str) {
        self.out.push_str("<tr>");

        for cell in cells {
            self.out.push_str(&format!("<{tag}>"));
            self.inlines(cell, false);
            self.out.push_str(&format!("</{tag}>"));
        }

        self.out.push_str("</tr>");
    }

    fn inlines(&mut self, inlines: &[Inline], in_link: bool) {
        let mut index = 0;

        while index < inlines.len() {
            // Text comes in pieces; `[[...]]` may span several of them.
            if let Inline::Text(_) = inlines[index] {
                let mut chars: Vec<Char> = Vec::new();

                while let Some(Inline::Text(piece)) = inlines.get(index) {
                    chars.extend_from_slice(piece);
                    index += 1;
                }

                self.text(&chars, in_link);

                continue;
            }

            self.inline(&inlines[index], in_link);
            index += 1;
        }
    }

    fn inline(&mut self, inline: &Inline, in_link: bool) {
        match inline {
            Inline::Text(chars) => self.text(chars, in_link),
            Inline::Code(code) => self.out.push_str(&format!("<code>{}</code>", escape_text(code))),
            Inline::Strong(children) => self.marked("strong", children, in_link),
            Inline::Emphasis(children) => self.marked("em", children, in_link),
            Inline::Strike(children) => self.marked("s", children, in_link),
            Inline::Link { kind, target, children } => {
                if target.starts_with(LOCKED) {
                    if let Some(storage) = self.locked(target) {
                        let storage = storage.to_string();
                        self.out.push_str(&storage);
                    } else {
                        // Not a locked element of this page: only the text it shows is written.
                        self.inlines(children, true);
                    }

                    return;
                }

                let target = match kind {
                    LinkType::Email if !target.to_lowercase().starts_with("mailto:") => format!("mailto:{target}"),
                    _ => target.clone(),
                };

                match safe_target(&target).filter(|_| !in_link) {
                    Some(target) => {
                        self.out.push_str(&format!("<a href=\"{}\">", escape_attribute(&target)));
                        self.inlines(children, true);
                        self.out.push_str("</a>");
                    }
                    None => self.inlines(children, in_link),
                }
            }
            Inline::Image { target, alt } => {
                let alt = plain(alt);
                let target = safe_target(target).filter(|target| {
                    let lower = target.to_lowercase();

                    lower.starts_with("https://") || lower.starts_with("http://")
                });

                if let Some(target) = target {
                    self.out.push_str("<ac:image");

                    if !alt.trim().is_empty() {
                        self.out.push_str(&format!(" ac:alt=\"{}\"", escape_attribute(alt.trim())));
                    }

                    self.out.push_str(&format!("><ri:url ri:value=\"{}\"/></ac:image>", escape_attribute(&target)));
                } else {
                    self.out.push_str(&escape_text(&alt));
                }
            }
            Inline::SoftBreak => self.out.push(' '),
            Inline::HardBreak => self.out.push_str("<br/>"),
            Inline::Html(html) => {
                // The line breaks the importer writes in table cells; any other HTML is text.
                let tag = html.trim().to_lowercase().replace(' ', "");

                if matches!(tag.as_str(), "<br>" | "<br/>") {
                    self.out.push_str("<br/>");
                } else {
                    self.out.push_str(&escape_text(html));
                }
            }
        }
    }

    fn marked(&mut self, tag: &str, children: &[Inline], in_link: bool) {
        self.out.push_str(&format!("<{tag}>"));
        self.inlines(children, in_link);
        self.out.push_str(&format!("</{tag}>"));
    }

    /// Text, with `[[...]]` written as links to pages (but not inside a link).
    fn text(&mut self, chars: &[Char], in_link: bool) {
        let mut plain_run = String::new();
        let mut index = 0;

        while index < chars.len() {
            if !in_link {
                if let Some((end, link)) = wiki_link(chars, index) {
                    self.out.push_str(&escape_text(&plain_run));
                    plain_run.clear();
                    self.out.push_str(&link);
                    index = end;

                    continue;
                }
            }

            plain_run.push(chars[index].0);
            index += 1;
        }

        self.out.push_str(&escape_text(&plain_run));
    }
}

/// `[[Title]]`, `[[SPACE:Title]]` or `[[Title|text]]` starting at `start`, all four brackets
/// written as brackets: where it ends and the `ac:link` it stands for.
fn wiki_link(chars: &[Char], start: usize) -> Option<(usize, String)> {
    let opens = |at: usize, bracket: char| matches!((chars.get(at), chars.get(at + 1)), (Some(&(a, true)), Some(&(b, true))) if a == bracket && b == bracket);

    if !opens(start, '[') {
        return None;
    }

    let mut end = start + 2;

    while end + 1 < chars.len() {
        if opens(end, ']') {
            break;
        }

        if chars[end].0 == '\n' || opens(end, '[') {
            return None;
        }

        end += 1;
    }

    if !opens(end, ']') {
        return None;
    }

    let inner: String = chars[start + 2..end].iter().map(|(character, _)| character).collect();
    let (whole, label) = match inner.split_once('|') {
        Some((whole, label)) => (whole.trim(), Some(label.trim()).filter(|label| !label.is_empty())),
        None => (inner.trim(), None),
    };

    if whole.is_empty() {
        return None;
    }

    let (space, title) = convert::wiki_link_target(whole);
    let mut link = format!("<ac:link><ri:page ri:content-title=\"{}\"", escape_attribute(title));

    if let Some(space) = space {
        link.push_str(&format!(" ri:space-key=\"{}\"", escape_attribute(space)));
    }

    link.push_str("/>");

    if let Some(label) = label {
        link.push_str(&format!("<ac:plain-text-link-body>{}</ac:plain-text-link-body>", cdata(label)));
    }

    link.push_str("</ac:link>");

    Some((end + 2, link))
}

/// Converts Markdown written in the wiki to Confluence storage format. `locked` is the storage
/// of the page's locked elements by hash, as `convert::convert_storage` kept it when the page
/// was imported: the only place a locked element is written back from.
pub fn markdown_to_storage(markdown: &str, locked: &BTreeMap<String, String>) -> Exported {
    let blocks = Reader::new(markdown).read();
    // Tasks inside locked elements go back with the ids they have; new ids start above them,
    // since two tasks of a page with the same id are checked and unchecked together.
    let tasks = locked.values().flat_map(|storage| storage.split("<ac:task-id>").skip(1)).filter_map(|rest| rest.split('<').next()?.trim().parse::<u64>().ok()).max().unwrap_or(0);
    let mut writer = Writer { locked, used: BTreeSet::new(), rejected: Vec::new(), out: String::new(), tasks };
    writer.blocks(&blocks);

    let missing = locked.keys().filter(|id| !writer.used.contains(*id)).cloned().collect();

    Exported { storage: writer.out, rejected: writer.rejected, missing }
}

/// What writing the page back from its Markdown would lose. Empty when the page, imported and
/// written back unchanged, comes out as it went in, apart from what the Markdown never carried
/// (such as the ids of tasks and macros, and how its storage was spelled).
pub fn write_back_losses(storage: &str) -> Vec<WriteBackLoss> {
    let converted = convert::convert_storage(storage);
    let mut losses = converted.losses.clone();
    let exported = markdown_to_storage(&converted.markdown, &converted.locked);
    let again = convert::convert_storage(&exported.storage);

    if again.markdown != converted.markdown || again.locked != converted.locked || !exported.rejected.is_empty() || !exported.missing.is_empty() {
        losses.insert(WriteBackLoss::Inexact);
    }

    losses.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::{convert_storage, locked_id};

    fn storage(markdown: &str) -> String {
        let exported = markdown_to_storage(markdown, &BTreeMap::new());
        assert!(exported.rejected.is_empty() && exported.missing.is_empty(), "{exported:?}");

        exported.storage
    }

    /// Imported, written back and imported again, a page reads the same, its locked elements
    /// are the same, and writing it back again gives the same storage.
    fn assert_round_trip(original: &str) -> Exported {
        let first = convert_storage(original);
        let exported = markdown_to_storage(&first.markdown, &first.locked);
        assert!(exported.rejected.is_empty() && exported.missing.is_empty(), "{original}\n{exported:?}");

        let second = convert_storage(&exported.storage);
        assert_eq!(second.markdown, first.markdown, "{original}\n{}", exported.storage);
        assert_eq!(second.locked, first.locked, "{original}");
        assert_eq!(markdown_to_storage(&second.markdown, &second.locked).storage, exported.storage, "{original}");
        assert_well_formed(&exported.storage);

        exported
    }

    /// Every tag closes in order, attributes are quoted, and text holds no `<` and only the
    /// entities the writer uses.
    fn assert_well_formed(xml: &str) {
        let mut open: Vec<String> = Vec::new();
        let mut rest = xml;

        while let Some(start) = rest.find(['<', '&']) {
            let text = &rest[..start];
            assert!(!text.contains('>'), "{xml}");
            rest = &rest[start..];

            if rest.starts_with('&') {
                assert!(["&amp;", "&lt;", "&gt;", "&quot;"].iter().any(|entity| rest.starts_with(entity)), "bare & in {xml}");
                rest = &rest[1..];
            } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
                let end = after.find("]]>").unwrap_or_else(|| panic!("open CDATA in {xml}"));
                rest = &after[end + 3..];
            } else if let Some(after) = rest.strip_prefix("</") {
                let end = after.find('>').unwrap_or_else(|| panic!("open tag in {xml}"));
                assert_eq!(open.pop().as_deref(), Some(&after[..end]), "{xml}");
                rest = &after[end + 1..];
            } else {
                let end = rest.find('>').unwrap_or_else(|| panic!("open tag in {xml}"));
                let tag = &rest[1..end];
                assert!(!tag.contains('<'), "{xml}");
                assert_eq!(tag.matches('"').count() % 2, 0, "{xml}");
                let name = tag.trim_end_matches('/').split_whitespace().next().unwrap_or("").to_string();
                assert!(!name.is_empty() && name.chars().all(|character| character.is_ascii_alphanumeric() || character == ':' || character == '-'), "{xml}");

                if !tag.ends_with('/') {
                    open.push(name);
                }

                rest = &rest[end + 1..];
            }
        }

        assert!(open.is_empty(), "unclosed {open:?} in {xml}");
    }

    #[test]
    fn text_blocks_and_marks() {
        assert_eq!(
            storage("# Title\n\nFirst line\\\nsecond **bold** *it* ~~gone~~ `a < b`\nsoft"),
            "<h1>Title</h1><p>First line<br/>second <strong>bold</strong> <em>it</em> <s>gone</s> <code>a &lt; b</code> soft</p>"
        );
        assert_eq!(storage("a\n\n---\n\n### b"), "<p>a</p><hr/><h3>b</h3>");
        assert_eq!(storage("> plain\n>\n> quote"), "<blockquote><p>plain</p><p>quote</p></blockquote>");
        assert_eq!(storage(""), "");
    }

    #[test]
    fn links_and_images() {
        assert_eq!(
            storage("[the **docs**](https://example.com/a%20b?%28x%29) <https://x.org> <me@example.com> [up](/wiki/x)"),
            "<p><a href=\"https://example.com/a%20b?%28x%29\">the <strong>docs</strong></a> <a href=\"https://x.org\">https://x.org</a> <a href=\"mailto:me@example.com\">me@example.com</a> <a href=\"/wiki/x\">up</a></p>"
        );
        assert_eq!(
            storage("![A diagram](https://example.com/a.png) ![](http://example.com/b.png)"),
            "<p><ac:image ac:alt=\"A diagram\"><ri:url ri:value=\"https://example.com/a.png\"/></ac:image> <ac:image><ri:url ri:value=\"http://example.com/b.png\"/></ac:image></p>"
        );
        assert_eq!(storage("![local](shot.png)"), "<p>local</p>");
    }

    #[test]
    fn wiki_links_become_page_links() {
        assert_eq!(
            storage("See [[Release plan]], [[OPS:Release plan|the plan]] and [[A: b]]."),
            "<p>See <ac:link><ri:page ri:content-title=\"Release plan\"/></ac:link>, <ac:link><ri:page ri:content-title=\"Release plan\" ri:space-key=\"OPS\"/><ac:plain-text-link-body><![CDATA[the plan]]></ac:plain-text-link-body></ac:link> and <ac:link><ri:page ri:content-title=\"A: b\"/></ac:link>.</p>"
        );
        // Escaped brackets are brackets, an empty link is text, and a link holds no link.
        assert_eq!(storage("\\[\\[not a link\\]\\] [[ ]] [[x\ny]]"), "<p>[[not a link]] [[ ]] [[x y]]</p>");
        assert_eq!(storage("[see [[Page]]](https://x.org)"), "<p><a href=\"https://x.org\">see [[Page]]</a></p>");
        assert_eq!(storage("`[[code]]`"), "<p><code>[[code]]</code></p>");
    }

    #[test]
    fn lists_and_task_lists() {
        assert_eq!(
            storage("- one\n- two\n  1. first\n  2. second\n- three"),
            "<ul><li>one</li><li>two<ol><li>first</li><li>second</li></ol></li><li>three</li></ul>"
        );
        assert_eq!(storage("3. c\n4. d\n\n   more d"), "<ol start=\"3\"><li><p>c</p></li><li><p>d</p><p>more d</p></li></ol>");
        assert_eq!(
            storage("- [ ] Order **keys**\n- [x] Book\n  - [ ] Tell"),
            "<ac:task-list><ac:task><ac:task-id>1</ac:task-id><ac:task-status>incomplete</ac:task-status><ac:task-body>Order <strong>keys</strong></ac:task-body></ac:task><ac:task><ac:task-id>2</ac:task-id><ac:task-status>complete</ac:task-status><ac:task-body>Book<ac:task-list><ac:task><ac:task-id>3</ac:task-id><ac:task-status>incomplete</ac:task-status><ac:task-body>Tell</ac:task-body></ac:task></ac:task-list></ac:task-body></ac:task></ac:task-list>"
        );
        assert_eq!(storage("- [x] done\n- plain"), "<ul><li>[x] done</li><li>plain</li></ul>");
    }

    #[test]
    fn new_task_ids_start_above_those_of_tasks_in_locked_elements() {
        let task = |id: &str, body: &str| format!("<ac:task-list><ac:task><ac:task-id>{id}</ac:task-id><ac:task-status>incomplete</ac:task-status><ac:task-body>{body}</ac:task-body></ac:task></ac:task-list>");
        let layout = format!("<ac:layout><ac:layout-section ac:type=\"single\"><ac:layout-cell>{}</ac:layout-cell></ac:layout-section></ac:layout>", task(" 1 ", "A"));
        let exported = assert_round_trip(&format!("{layout}{}", task("1", "B")));
        let ids: Vec<&str> = exported.storage.split("<ac:task-id>").skip(1).map(|rest| rest.split('<').next().unwrap()).collect();
        assert_eq!(ids, [" 1 ", "2"], "{}", exported.storage);

        // An id past what a number holds is ignored, and one at the edge does not overflow.
        let huge = BTreeMap::from([("0123456789abcdef".to_string(), task("99999999999999999999", "x")), ("fedcba9876543210".to_string(), task(&u64::MAX.to_string(), "y"))]);
        assert!(markdown_to_storage("- [ ] z", &huge).storage.contains(&format!("<ac:task-id>{}</ac:task-id>", u64::MAX)));
    }

    #[test]
    fn tables() {
        assert_eq!(
            storage("| Name | Value |\n| --- | --- |\n| a\\|b | one<br>two |\n| wide | |"),
            "<table><tbody><tr><th>Name</th><th>Value</th></tr><tr><td>a|b</td><td>one<br/>two</td></tr><tr><td>wide</td><td></td></tr></tbody></table>"
        );
        assert_eq!(storage("| | |\n| --- | --- |\n| no | header |"), "<table><tbody><tr><td>no</td><td>header</td></tr></tbody></table>");
        assert_eq!(storage("| |\n| --- |"), "<table><tbody><tr><th></th></tr></tbody></table>");
    }

    #[test]
    fn code_and_panels() {
        assert_eq!(
            storage("```python\ndef f():\n    return 1 ]]> x\n```"),
            "<ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\"><ac:parameter ac:name=\"language\">python</ac:parameter><ac:plain-text-body><![CDATA[def f():\n    return 1 ]]]]><![CDATA[> x]]></ac:plain-text-body></ac:structured-macro>"
        );
        assert_eq!(
            storage("    indented\n\n```c#\nx\n```"),
            "<ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\"><ac:plain-text-body><![CDATA[indented]]></ac:plain-text-body></ac:structured-macro><ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\"><ac:parameter ac:name=\"language\">csharp</ac:parameter><ac:plain-text-body><![CDATA[x]]></ac:plain-text-body></ac:structured-macro>"
        );
        assert_eq!(
            storage("> **Warning:** Careful\n>\n> One\n>\n> - two"),
            "<ac:structured-macro ac:name=\"warning\" ac:schema-version=\"1\"><ac:parameter ac:name=\"title\">Careful</ac:parameter><ac:rich-text-body><p>One</p><ul><li>two</li></ul></ac:rich-text-body></ac:structured-macro>"
        );
        assert_eq!(storage("> **Info**"), "<ac:structured-macro ac:name=\"info\" ac:schema-version=\"1\"><ac:rich-text-body></ac:rich-text-body></ac:structured-macro>");
        // Not a panel: another word, more than the label, or a label with no title.
        assert_eq!(storage("> **Notes**"), "<blockquote><p><strong>Notes</strong></p></blockquote>");
        assert_eq!(storage("> **Tip** more"), "<blockquote><p><strong>Tip</strong> more</p></blockquote>");
        assert_eq!(storage("> **Tip:**"), "<blockquote><p><strong>Tip:</strong></p></blockquote>");
    }

    #[test]
    fn markup_in_the_markdown_is_text() {
        assert_eq!(
            storage("<script>alert(1)</script>\n\nText <b onclick=x>bold</b> &amp; AT&T 5 < 6 \"q\""),
            "<p>&lt;script&gt;alert(1)&lt;/script&gt;</p><p>Text &lt;b onclick=x&gt;bold&lt;/b&gt; &amp; AT&amp;T 5 &lt; 6 \"q\"</p>"
        );
        assert_eq!(storage("[x](https://e.com/\"onmouseover=\"a)"), "<p><a href=\"https://e.com/&quot;onmouseover=&quot;a\">x</a></p>");
        assert_eq!(storage("[click](javascript:alert(1)) [d](DATA:text/html,x) ![i](javascript:x) [v](VBScript:msgbox(1))"), "<p>click d i v</p>");
        // A browser drops tabs and line breaks from a URL and controls from its ends, and XML
        // drops the controls it does not allow: the scheme is checked on what is left.
        assert_eq!(
            storage("[a](&#1;javascript:alert(1)) [b](java&#9;script:alert(1)) [c](&#10;javascript:alert(1)) [d](<\u{1}javascript:x>) ![e](&#1;javascript:x)"),
            "<p>a b c d e</p>"
        );
        assert_eq!(storage("[x](&#1;https://e.com/a&#9;b)"), "<p><a href=\"https://e.com/ab\">x</a></p>");
        assert_eq!(storage("[[Q&A \"x\" <b>]]"), "<p>[[Q&amp;A \"x\" &lt;b&gt;]]</p>");
        assert_eq!(storage("[[Q&A \"x\"]]"), "<p><ac:link><ri:page ri:content-title=\"Q&amp;A &quot;x&quot;\"/></ac:link></p>");
        assert_eq!(
            storage("```py\"><x\nbody\n```"),
            "<ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\"><ac:parameter ac:name=\"language\">pyx</ac:parameter><ac:plain-text-body><![CDATA[body]]></ac:plain-text-body></ac:structured-macro>"
        );
        assert_eq!(storage("a\u{1}b\u{b}c\u{ffff}d"), "<p>abcd</p>");
        assert_eq!(storage("[[T|a ]]> b]]"), "<p><ac:link><ri:page ri:content-title=\"T\"/><ac:plain-text-link-body><![CDATA[a]]></ac:plain-text-link-body></ac:link>&gt; b]]</p>");
    }

    #[test]
    fn locked_elements_go_back_byte_for_byte() {
        let jira = r#"<ac:structured-macro ac:name="jira" ac:macro-id="7f3c"><ac:parameter ac:name="server">Jira</ac:parameter><ac:parameter ac:name="serverId">a-b-c</ac:parameter><ac:parameter ac:name="key">WEB-12</ac:parameter></ac:structured-macro>"#;
        let status = r#"<ac:structured-macro ac:name="status"><ac:parameter ac:name="colour">Green</ac:parameter><ac:parameter ac:name="title">DONE</ac:parameter></ac:structured-macro>"#;
        let mention = r#"<ac:link><ri:user ri:account-id="5b10ac8d82e05b22cc7d4ef5"/></ac:link>"#;
        let toc = "<ac:structured-macro ac:name=\"toc\">\n  <ac:parameter ac:name=\"maxLevel\">2</ac:parameter>\n</ac:structured-macro>";
        let page = format!("<p>Tracked in {jira} {status} by {mention}.</p>{toc}");

        // Written in the form the writer uses, the page comes back exactly as it was.
        assert_eq!(assert_round_trip(&page).storage, page);

        let layout = "<ac:layout><ac:layout-section ac:type=\"two_equal\"><ac:layout-cell><p>left</p></ac:layout-cell><ac:layout-cell><p>right &amp; more</p></ac:layout-cell></ac:layout-section></ac:layout>";
        let attachment = "<ac:image ac:align=\"center\" ac:width=\"250\"><ri:attachment ri:filename=\"flow.png\" ri:version-at-save=\"1\"/></ac:image>";
        let expand = "<ac:structured-macro ac:name=\"expand\"><ac:parameter ac:name=\"title\">Details</ac:parameter><ac:rich-text-body><p>Hidden <ac:structured-macro ac:name=\"jira\"><ac:parameter ac:name=\"key\">WEB-13</ac:parameter></ac:structured-macro></p></ac:rich-text-body></ac:structured-macro>";
        let code = "<ac:structured-macro ac:name=\"code\"><ac:parameter ac:name=\"title\">a.py</ac:parameter><ac:plain-text-body><![CDATA[x = ']]]]><![CDATA[>']]></ac:plain-text-body></ac:structured-macro>";
        let cell = "<ac:structured-macro ac:name=\"toc\"/>";
        let page = format!("<h1>Plan</h1>{layout}<p>{attachment}</p>{expand}{code}<table><tbody><tr><th>A</th></tr><tr><td>{cell}</td></tr></tbody></table>");
        let exported = assert_round_trip(&page);

        for locked in [layout, attachment, expand, code, cell] {
            assert!(exported.storage.contains(locked), "{locked}\n{}", exported.storage);
        }

        assert_eq!(exported.storage, page);
    }

    #[test]
    fn a_locked_block_is_written_from_what_was_kept_not_from_the_markdown() {
        let toc = "<ac:structured-macro ac:name=\"toc\"/>";
        let expand = "<ac:structured-macro ac:name=\"expand\"><ac:rich-text-body><p>secret</p></ac:rich-text-body></ac:structured-macro>";
        let converted = convert_storage(&format!("{toc}<p>a</p>{expand}"));

        // Edited inside the block, or with its name changed, the block still goes back as it was.
        let edited = converted.markdown.replace("secret", "<script>changed</script>").replace(":expand:", ":html:");
        let exported = markdown_to_storage(&edited, &converted.locked);
        assert_eq!(exported.storage, format!("{toc}<p>a</p>{expand}"));

        // Deleted in the wiki, it is not written, and is reported.
        let without = converted.markdown.replacen(&format!("```confluence-locked:toc:{}\n```\n\n", locked_id(toc)), "", 1);
        let exported = markdown_to_storage(&without, &converted.locked);
        assert!(!exported.storage.contains("toc"));
        assert_eq!(exported.missing, [locked_id(toc)]);
        assert!(exported.rejected.is_empty());
    }

    #[test]
    fn a_forged_marker_is_written_as_text() {
        let markdown = "```confluence-locked:html:0123456789abcdef\n<ac:structured-macro ac:name=\"html\"><ac:plain-text-body><![CDATA[<script>x</script>]]></ac:plain-text-body></ac:structured-macro>\n```\n\nSee [click **me**](confluence-locked:jira:fedcba9876543210) [x](confluence-locked)";
        let exported = markdown_to_storage(markdown, &BTreeMap::new());

        assert_eq!(
            exported.storage,
            "<ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\"><ac:plain-text-body><![CDATA[<ac:structured-macro ac:name=\"html\"><ac:plain-text-body><![CDATA[<script>x</script>]]]]><![CDATA[></ac:plain-text-body></ac:structured-macro>]]></ac:plain-text-body></ac:structured-macro><p>See click <strong>me</strong> x</p>"
        );
        assert_eq!(exported.rejected, ["0123456789abcdef", "fedcba9876543210"]);
        assert_well_formed(&exported.storage);

        // A real marker copied from another page is foreign to this one.
        let other = convert_storage("<p>Status <ac:structured-macro ac:name=\"status\"><ac:parameter ac:name=\"title\">OK</ac:parameter></ac:structured-macro></p>");
        let this = convert_storage("<p>Status <ac:structured-macro ac:name=\"status\"><ac:parameter ac:name=\"title\">NO</ac:parameter></ac:structured-macro></p>");
        let exported = markdown_to_storage(&other.markdown, &this.locked);
        assert_eq!(exported.storage, "<p>Status OK</p>");
        assert_eq!(exported.rejected, other.locked.keys().cloned().collect::<Vec<_>>());
        assert_eq!(exported.missing, this.locked.keys().cloned().collect::<Vec<_>>());
    }

    #[test]
    fn imported_pages_round_trip() {
        for page in [
            "<h1>Title</h1><p>First   line<br/>second\n line</p><h3> Sub <strong>bold</strong></h3>",
            "<p>A <strong>bold</strong>, <em>italic</em>, <b>b</b>, <i>i</i>, <s>gone</s> and <code>let x = 1;</code>.</p>",
            "<p><code>a `tick` b</code> <code>a ``two`` b</code><code>next</code></p>",
            "<p>2 * 3 * 4, snake_case, _private, [1], a &lt;b&gt; c\\d, `tick`, [[not a link]]</p>",
            "<p># not a heading</p><p>- not a list</p><p>1. not numbered</p><p>&gt; not a quote</p><p>---</p>",
            "<p>AT&amp;T, &amp;amp; and R&amp;D, Zaż&oacute;łć &mdash; &#261; 5 &lt; 6</p>",
            "<p>See <a href=\"https://example.com/a b?(x)\">the <strong>docs</strong></a>. <a href=\"https://example.com\"></a> <a href=\"mailto:a@b.pl\">mail</a></p>",
            "<ul><li>one</li><li><p>two</p><ol><li>first</li><li>second<ul><li>deep</li></ul></li></ol></li><li>three<br/>continued</li></ul>",
            "<ol start=\"3\"><li>c</li><li><p>d</p><p>more d</p></li></ol>",
            "<blockquote><p>Quoted</p><p>twice</p><ul><li>x</li></ul></blockquote><hr/><p>after</p>",
            "<pre>line 1\n  indented &lt;tag&gt;\n</pre>",
            "<table><tbody><tr><th>Name</th><th><p>Value</p></th></tr><tr><td>a|b</td><td>one<br/>three</td></tr><tr><td>short</td></tr></tbody></table>",
            "<table><tr><td>no</td><td>header</td></tr></table>",
            "<p><img src=\"https://example.com/a.png\" alt=\"A diagram\"/> <ac:image><ri:url ri:value=\"https://example.com/x.png\"/></ac:image></p>",
            "<ac:structured-macro ac:name=\"code\" ac:schema-version=\"1\"><ac:parameter ac:name=\"language\">Python</ac:parameter><ac:plain-text-body><![CDATA[def f(x):\n    return x * 2  # <not> &amp; ]]]]><![CDATA[> escaped\n]]></ac:plain-text-body></ac:structured-macro>",
            "<ac:structured-macro ac:name=\"code\"><ac:plain-text-body><![CDATA[a ``` b]]></ac:plain-text-body></ac:structured-macro><ac:structured-macro ac:name=\"noformat\"><ac:plain-text-body><![CDATA[plain]]></ac:plain-text-body></ac:structured-macro>",
            "<ul><li>Run:<ac:structured-macro ac:name=\"code\"><ac:parameter ac:name=\"language\">bash</ac:parameter><ac:plain-text-body><![CDATA[make\n\nmake install]]></ac:plain-text-body></ac:structured-macro></li></ul>",
            "<ac:structured-macro ac:name=\"warning\"><ac:parameter ac:name=\"title\">Careful</ac:parameter><ac:rich-text-body><p>One</p><ul><li>two</li></ul></ac:rich-text-body></ac:structured-macro><ac:structured-macro ac:name=\"info\"><ac:rich-text-body><p>Read this.</p></ac:rich-text-body></ac:structured-macro>",
            "<p>See <ac:link><ri:page ri:content-title=\"Release plan\"/></ac:link>. <ac:link><ri:page ri:content-title=\"Release plan\" ri:space-key=\"OPS\"/><ac:plain-text-link-body><![CDATA[the plan]]></ac:plain-text-link-body></ac:link></p>",
            "<ac:task-list>\n<ac:task><ac:task-id>1</ac:task-id><ac:task-status>incomplete</ac:task-status><ac:task-body><span class=\"placeholder-inline-tasks\">Order <strong>keys</strong></span></ac:task-body></ac:task>\n<ac:task><ac:task-id>2</ac:task-id><ac:task-status>complete</ac:task-status><ac:task-body>Book the window<ac:task-list><ac:task><ac:task-status>incomplete</ac:task-status><ac:task-body>Tell support</ac:task-body></ac:task></ac:task-list></ac:task-body></ac:task>\n</ac:task-list>",
            "<p>Żółta kartka</p><p><strong>ąę</strong>ść</p>€<br/>→ koniec",
            "<h2>Issue #</h2><h3>C#</h3><h4>##</h4>",
            "<ul><li>a</li></ul><ul><li>b<ul><li>c</li></ul></li></ul><ac:task-list><ac:task><ac:task-status>complete</ac:task-status><ac:task-body>t</ac:task-body></ac:task></ac:task-list><ol><li>a</li></ol><ol start=\"7\"><li>b</li></ol>",
            "<p>Hi!<ac:structured-macro ac:name=\"status\"><ac:parameter ac:name=\"title\">OK</ac:parameter></ac:structured-macro> Yes!<a href=\"https://x.org\">x</a></p>",
            // The pages of the import tests.
            "<h2>Steps</h2><ol><li>Read <ac:link><ri:page ri:content-title=\"Install\"/></ac:link></li><li>Run it</li></ol>",
            "<p>Zobacz <ac:link><ri:page ri:content-title=\"Guide\"/></ac:link> i WEB-1.</p><ac:task-list><ac:task><ac:task-status>incomplete</ac:task-status><ac:task-body>Zamówić klucze</ac:task-body></ac:task></ac:task-list>",
            r#"<h1>Wdrożenie</h1>
<p>Opis procesu dla <ac:link><ri:page ri:content-title="Architektura sklepu" /></ac:link>, zob. WEB-13.</p>
<ac:structured-macro ac:name="warning" ac:schema-version="1"><ac:rich-text-body><p>Tylko w oknie serwisowym.</p></ac:rich-text-body></ac:structured-macro>
<ol>
  <li>Oznacz wydanie</li>
  <li>Zatwierdź w potoku</li>
</ol>
<ac:task-list><ac:task><ac:task-status>incomplete</ac:task-status><ac:task-body>Zapowiedź na kanale</ac:task-body></ac:task></ac:task-list>
<table><tbody><tr><th>Krok</th><th>Kto</th></tr><tr><td>Tag</td><td>Dyżurny</td></tr></tbody></table>"#,
        ] {
            assert_round_trip(page);
        }
    }

    #[test]
    fn a_page_title_that_reads_as_space_and_title_goes_back_as_it_was() {
        // `[[FAQ:Billing]]` reads back as the page "Billing" in the space FAQ, so a link to the
        // page "FAQ:Billing" in no space is locked and goes back byte for byte.
        for title in ["FAQ:Billing", "Q3: Plan"] {
            let page = format!("<p>See <ac:link><ri:page ri:content-title=\"{title}\"/></ac:link>.</p>");

            assert_eq!(assert_round_trip(&page).storage, page);
            assert_eq!(write_back_losses(&page), []);
        }

        // In a space, or after a prefix that is no space key, the title reads back whole.
        for page in [
            "<p><ac:link><ri:page ri:content-title=\"FAQ:Billing\" ri:space-key=\"OPS\"/></ac:link></p>",
            "<p><ac:link><ri:page ri:content-title=\"A: b\"/></ac:link></p>",
        ] {
            assert!(convert_storage(page).locked.is_empty(), "{page}");
            assert_eq!(assert_round_trip(page).storage, page);
        }
    }

    #[test]
    fn write_back_losses_name_what_would_be_lost() {
        assert_eq!(write_back_losses("<h1>T</h1><p>x <ac:link><ri:page ri:content-title=\"P\"/></ac:link></p><ac:structured-macro ac:name=\"toc\"/>"), []);
        assert_eq!(write_back_losses("<p><u>under</u></p>"), [WriteBackLoss::Formatting]);
        // The Markdown keeps the text an inline comment marks, not the comment.
        assert_eq!(
            write_back_losses("<p>Ship <ac:inline-comment-marker ac:ref=\"6f1c\">on Friday</ac:inline-comment-marker>.</p>"),
            [WriteBackLoss::InlineComments]
        );
        // Bold glued to the next word after punctuation does not read back as bold: it would
        // go back as literal asterisks, so the page is not written back exactly.
        assert_eq!(write_back_losses("<p><strong>Note:</strong>text</p>"), [WriteBackLoss::Inexact]);
        assert_eq!(
            write_back_losses("<table><tr><td><ul><li>x</li><li>y</li></ul></td></tr></table>"),
            [WriteBackLoss::CellStructure, WriteBackLoss::Inexact]
        );
    }

    fn next(state: &mut u64) -> usize {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;

        *state as usize
    }

    /// Markdown glued together at random: the writer always answers with well-formed storage.
    #[test]
    fn random_markdown_gives_well_formed_storage() {
        let pieces = [
            "# ", "\n", "\n\n", "- ", "1. ", "- [ ] ", "- [x] ", "> ", "**", "*", "~~", "`", "```", "```py\n", "    ", "[", "]", "(", ")",
            "[[", "]]", "|", "| --- |", "<", ">", "&", "&amp;", "\"", "\\", "<br>", "<b>", "</b>", "<!--", "-->", "![", "https://x.org",
            "javascript:", "]]>", "<![CDATA[", "confluence-locked:toc:", "0123456789abcdef", "text ", "żółć ", "---", "\u{1}", "OPS:", "WEB-1 ",
            "> **Info**", "> **Note:** t",
        ];
        let toc = "<ac:structured-macro ac:name=\"toc\"/>";
        let locked: BTreeMap<String, String> = [(locked_id(toc), toc.to_string())].into_iter().collect();
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;

        for round in 0..3000 {
            let mut markdown = String::new();

            for _ in 0..30 {
                markdown.push_str(pieces[next(&mut state) % pieces.len()]);
            }

            if round % 7 == 0 {
                markdown.push_str(&format!("\n\n```confluence-locked:toc:{}\n```\n", locked_id(toc)));
            }

            let exported = markdown_to_storage(&markdown, &locked);
            assert_well_formed(&exported.storage);
        }

        let deep = format!("{}deep", "> ".repeat(500));
        assert_well_formed(&markdown_to_storage(&deep, &locked).storage);
        let deep = format!("{}deep", "- ".repeat(500));
        assert_well_formed(&markdown_to_storage(&deep, &locked).storage);
        let deep = format!("{}deep{}", "*".repeat(300), "*".repeat(300));
        assert_well_formed(&markdown_to_storage(&deep, &locked).storage);
    }

    const STRUCTURE: [&str; 36] = [
        "<p>", "</p>", "<ul>", "<li>", "</li>", "</ul>", "<ol>", "</ol>", "<table>", "<tr>", "<td>", "<th>", "</table>", "<br/>",
        "<a href=\"https://x.org\">", "</a>", "<h2>", "</h2>", "<blockquote>", "</blockquote>",
        "<ac:structured-macro ac:name=\"code\"><ac:plain-text-body><![CDATA[c]]></ac:plain-text-body></ac:structured-macro>",
        "<ac:structured-macro ac:name=\"toc\"/>", "<ac:structured-macro ac:name=\"info\"><ac:rich-text-body>", "</ac:rich-text-body></ac:structured-macro>",
        "<ac:task-list><ac:task><ac:task-status>complete</ac:task-status><ac:task-body>t</ac:task-body></ac:task></ac:task-list>",
        "<ac:link><ri:page ri:content-title=\"Page\"/></ac:link>", "text ", "żółć ", "[[", "]]", "|", "# ", "- ", "&amp;", "&lt;", "\n",
    ];
    const EMPHASIS: [&str; 6] = ["<strong>", "</strong>", "<em>", "</em>", "*", "_"];

    fn random_storage(pieces: &[&str], state: &mut u64) -> String {
        (0..25).map(|_| pieces[next(state) % pieces.len()]).collect()
    }

    /// Storage glued together at random, emphasis and all: what is written back is well-formed,
    /// and every locked element is written back.
    #[test]
    fn random_storage_writes_back_well_formed() {
        let pieces: Vec<&str> = STRUCTURE.iter().chain(EMPHASIS.iter()).copied().collect();
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;

        for _ in 0..3000 {
            let original = random_storage(&pieces, &mut state);
            let converted = convert_storage(&original);
            let exported = markdown_to_storage(&converted.markdown, &converted.locked);

            assert_well_formed(&exported.storage);
            assert!(exported.rejected.is_empty() && exported.missing.is_empty(), "{original}\n{}\n{exported:?}", converted.markdown);
        }
    }

    /// Storage glued together at random: a page in which the converter finds nothing it drops
    /// comes back from one trip through Markdown reading exactly the same, with the same locked
    /// elements. (Emphasis is left out: nested at random around stray `*` and `_`, it can read
    /// back differently from how the importer meant it; such a page is reported `Inexact` by
    /// `write_back_losses`.)
    #[test]
    fn random_storage_with_nothing_dropped_round_trips() {
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut checked = 0;

        for _ in 0..3000 {
            let original = random_storage(&STRUCTURE, &mut state);
            let first = convert_storage(&original);

            if !first.losses.is_empty() {
                continue;
            }

            checked += 1;
            let exported = markdown_to_storage(&first.markdown, &first.locked);
            let second = convert_storage(&exported.storage);

            assert!(exported.rejected.is_empty() && exported.missing.is_empty(), "{original}\n{exported:?}");
            assert_eq!(second.markdown, first.markdown, "{original}\n{}", exported.storage);
            assert_eq!(second.locked, first.locked, "{original}");
        }

        assert!(checked > 300, "only {checked} pages without losses");
    }
}
