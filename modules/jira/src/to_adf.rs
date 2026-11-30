//! Markdown to Atlassian Document Format (the JSON Jira Cloud stores descriptions and comments
//! in), the other way round from `adf.rs`: what that writes, this reads back, and so does
//! Markdown written in TeamHub. A pure function of the text, apart from who a `@mention` is.
//!
//! Jira refuses a document that breaks a rule of its schema, so what cannot be written where it
//! stands is written as near as it goes: a heading where no heading may be is a bold paragraph, a
//! table or a rule where none may be is its text, a quote inside a quote, a panel, a list item or a
//! cell is held there without a border of its own, and a task that holds more than its text and
//! lists of tasks is an item of a list with its marker written out. Code is never under another
//! mark but a link, and no node of text is ever empty.
//!
//! Read back from what `adf.rs` writes: a `@handle` is a mention, a quote that opens with one bold
//! word is a panel of that kind, a line ending in a backslash is a hard break, an image is a link
//! to it. Not read back, since Markdown does not tell them from plain text: a status (a code
//! span), a date, an attachment, and an expand, which is a bold paragraph over what it holds.

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::md;

/// Containers opened one inside another. Past the last of them nothing more is opened and what
/// is inside goes into it as it is: deeper than any real document, and all of it still read by
/// `adf.rs`, which follows nesting 60 deep.
const MAX_DEPTH: usize = 40;

/// Where a block is written, since Jira's schema allows different blocks in each. A document
/// holds everything; a list item all but a heading, a table, a rule and a quote; a quote
/// paragraphs, lists and code; a panel paragraphs, headings, lists, code and rules; a table cell
/// holds one paragraph, which is all Markdown puts in one.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Document,
    ListItem,
    Quote,
    Panel,
    Cell,
}

/// The names `adf.rs` writes a panel with, and the kind of panel each one is. "Note" is what it
/// writes for a kind it does not know.
const PANELS: [(&str, &str); 6] =
    [("Info", "info"), ("Note", "note"), ("Tip", "tip"), ("Warning", "warning"), ("Error", "error"), ("Success", "success")];

/// A paragraph, or a heading of level 1 to 6.
struct TextBlock {
    heading: Option<u8>,
    inline: Vec<Inline>,
}

enum Block {
    Text(TextBlock),
    Code { language: String, text: String },
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<Item> },
    Table(Vec<Row>),
    Rule,
}

struct Item {
    /// `Some` where the item is a task: done when `true`.
    checked: Option<bool>,
    blocks: Vec<Block>,
}

impl Item {
    /// Whether Jira holds the item as a task: it is one, and nothing is in it but its text and,
    /// after the text, lists of tasks, since a task holds its text and task lists of its own.
    fn task(&self) -> bool {
        self.checked.is_some() && self.text_then_tasks()
    }

    /// Whether text is all that is in the item, with lists of tasks after it.
    fn text_then_tasks(&self) -> bool {
        let mut lists = false;

        self.held().iter().all(|block| match block {
            Block::List { items, .. } => {
                lists = true;
                items.iter().all(Item::task)
            }
            Block::Text(_) => !lists,
            _ => false,
        })
    }

    /// What the item holds, a quote in it opened up: Jira has no quote in a list item, so what
    /// the quote says is the item's own, and a task with a quote in it is a task still.
    fn held(&self) -> Vec<&Block> {
        let mut held = Vec::new();

        open_up(&self.blocks, &mut held);
        held
    }
}

/// Puts `blocks` into `out`, a quote among them replaced by what it holds.
fn open_up<'a>(blocks: &'a [Block], out: &mut Vec<&'a Block>) {
    for block in blocks {
        match block {
            Block::Quote(inside) => open_up(inside, out),
            block => out.push(block),
        }
    }
}

struct Row {
    /// The row is the header of its table.
    header: bool,
    cells: Vec<Vec<Block>>,
}

#[derive(Clone)]
enum Inline {
    Text { text: String, marks: Marks },
    HardBreak,
    Mention { id: String, text: String },
}

/// The marks on a text; `link` is where it goes.
#[derive(Clone, Default, PartialEq, Eq)]
struct Marks {
    link: Option<String>,
    strong: bool,
    em: bool,
    strike: bool,
    code: bool,
}

/// A container being read, with what it holds so far.
enum Frame {
    /// The document: the first on the stack, and never taken off.
    Blocks(Vec<Block>),
    Quote(Vec<Block>),
    List {
        start: Option<u64>,
        items: Vec<Item>,
    },
    Item(Item),
    /// `rows` are read; `row` is the one being read, a cell at a time.
    Table {
        rows: Vec<Row>,
        row: Vec<Vec<Block>>,
    },
}

struct Image {
    target: Option<String>,
    alt: String,
}

/// `markdown` as the ADF document Jira Cloud takes for a description or a comment. `mention`
/// tells who is meant by a `@handle`, by the handle TeamHub folds a name into: an account id and
/// the name to show. A handle nobody knows stays the text it is.
pub fn markdown_to_adf(markdown: &str, mention: &dyn Fn(&str) -> Option<(String, String)>) -> Value {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut builder = Builder::new(mention);

    // A line end after the text, where it has none: the marker of a task is read as one only
    // where a line ends after it, and a task may be the last thing written.
    for event in Parser::new_ext(&format!("{markdown}\n"), options) {
        builder.event(event);
    }

    let blocks = builder.finish();
    let mut document = json!({ "version": 1, "type": "doc", "content": builder.write_blocks(&blocks, Place::Document) });
    let mut next = 0;

    number_ids(&mut document, &mut || {
        next += 1;
        local_id(next)
    });

    document
}

/// Gives the tasks and task lists of the finished document their ids, each by where it is in the
/// document: two lists made one are then the same document as the one list, ids and all.
fn number_ids(node: &mut Value, next: &mut dyn FnMut() -> String) {
    if matches!(kind(node), "taskList" | "taskItem") {
        node["attrs"]["localId"] = json!(next());
    }

    if let Some(content) = node.get_mut("content").and_then(Value::as_array_mut) {
        content.iter_mut().for_each(|child| number_ids(child, next));
    }
}

/// Reads the parser's events into blocks: every container on a stack of frames, never on the
/// call stack, so that no text is nested too deep to be read.
struct Builder<'a> {
    frames: Vec<Frame>,
    /// Containers open now that are past `MAX_DEPTH`, those inside them counted with them.
    skipped: usize,
    text: Option<TextBlock>,
    /// The text since the last event that was not text, with its marks.
    run: Option<(Marks, String)>,
    /// Whether the text so far ends in a word character: a mention or an address starts a word.
    after_word: bool,
    /// The marks open now, the innermost last.
    open_marks: Vec<Marks>,
    /// The links open now: where each goes, and where in the text it starts.
    links: Vec<(Option<String>, usize)>,
    images: Vec<Image>,
    /// The code block being read: its language, and its text.
    code: Option<(String, String)>,
    /// The lines of the HTML block being read.
    html: String,
    /// The row of the table being read is its header.
    header: bool,
    mention: &'a dyn Fn(&str) -> Option<(String, String)>,
}

impl<'a> Builder<'a> {
    fn new(mention: &'a dyn Fn(&str) -> Option<(String, String)>) -> Self {
        Self {
            frames: vec![Frame::Blocks(Vec::new())],
            skipped: 0,
            text: None,
            run: None,
            after_word: false,
            open_marks: Vec::new(),
            links: Vec::new(),
            images: Vec::new(),
            code: None,
            html: String::new(),
            header: false,
            mention,
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.write(&text, false),
            Event::Code(code) => self.write(&code, true),
            // Raw HTML is plain text: a tag at a time, or a line of a block.
            Event::InlineHtml(tag) => self.write(&tag, false),
            Event::Html(line) => self.html.push_str(&line),
            Event::SoftBreak => self.write(" ", false),
            Event::HardBreak => self.hard_break(),
            Event::Rule => {
                self.close_text();
                self.add(Block::Rule);
            }
            Event::TaskListMarker(checked) => {
                // An item past `MAX_DEPTH` has no frame of its own, so that the last one would
                // take its marker: there the marker is said in the text, in the item that holds it.
                if self.skipped > 0 {
                    self.write(if checked { "[x] " } else { "[ ] " }, false);
                } else if let Some(Frame::Item(item)) = self.frames.last_mut() {
                    item.checked = Some(checked);
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph | Tag::TableCell => self.open_text(None),
            Tag::Heading { level, .. } => self.open_text(Some(level as u8)),
            Tag::BlockQuote(_) => self.open(Frame::Quote(Vec::new()), 1),
            Tag::CodeBlock(kind) => {
                self.close_text();
                self.code = Some((
                    match kind {
                        CodeBlockKind::Fenced(info) => language(&info),
                        CodeBlockKind::Indented => String::new(),
                    },
                    String::new(),
                ));
            }
            Tag::HtmlBlock => self.close_text(),
            Tag::List(start) => self.open(Frame::List { start, items: Vec::new() }, 2),
            Tag::Item => self.open(Frame::Item(Item { checked: None, blocks: Vec::new() }), 1),
            Tag::Table(_) => self.open(Frame::Table { rows: Vec::new(), row: Vec::new() }, 1),
            Tag::TableHead => self.header = true,
            Tag::Emphasis => self.add_mark(|marks| marks.em = true),
            Tag::Strong => self.add_mark(|marks| marks.strong = true),
            Tag::Strikethrough => self.add_mark(|marks| marks.strike = true),
            Tag::Link { link_type, dest_url, .. } => self.start_link(link_type, &dest_url),
            Tag::Image { dest_url, .. } => self.start_image(&dest_url),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.close_text(),
            TagEnd::TableCell => self.cell(),
            // The header is a row of its own: the cells read before it ends are the header.
            TagEnd::TableHead | TagEnd::TableRow => self.row(),
            TagEnd::BlockQuote(_) => {
                if let Some(Frame::Quote(inside)) = self.close() {
                    self.add(Block::Quote(inside));
                }
            }
            TagEnd::CodeBlock => {
                if let Some((language, text)) = self.code.take() {
                    self.add(Block::Code { language, text: clean(&text).trim_matches('\n').to_string() });
                }
            }
            TagEnd::HtmlBlock => {
                self.open_text(None);

                // The lines as they read, without the indentation of the block they are in.
                for (index, line) in std::mem::take(&mut self.html).lines().map(str::trim).enumerate() {
                    if index > 0 {
                        self.push(Inline::HardBreak);
                    }

                    push_text(self.inline(), &clean(line), &Marks::default());
                }

                self.close_text();
            }
            TagEnd::List(_) => {
                if let Some(Frame::List { start, items }) = self.close() {
                    self.add(Block::List { start, items });
                }
            }
            TagEnd::Item => {
                if let (Some(Frame::Item(item)), Some(Frame::List { items, .. })) = (self.close(), self.frames.last_mut()) {
                    items.push(item);
                }
            }
            TagEnd::Table => {
                if let Some(Frame::Table { rows, .. }) = self.close() {
                    self.add(Block::Table(rows));
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.flush_run();
                self.open_marks.pop();
            }
            TagEnd::Link => self.end_link(),
            TagEnd::Image => self.end_image(),
            _ => {}
        }
    }

    /// Puts `frame` on the stack with room for what opens inside it, or counts it among the
    /// containers past `MAX_DEPTH`: those get no frame, and what is inside them goes into the
    /// last one that has.
    fn open(&mut self, frame: Frame, inside: usize) {
        self.close_text();

        if self.skipped > 0 || self.frames.len() + inside > MAX_DEPTH {
            self.skipped += 1;
            return;
        }

        self.frames.push(frame);
    }

    /// Takes the container just closed off the stack; none when it is one of those past `MAX_DEPTH`.
    fn close(&mut self) -> Option<Frame> {
        self.close_text();

        if self.skipped > 0 {
            self.skipped -= 1;
            return None;
        }

        self.frames.pop()
    }

    /// Puts a block into the innermost open container.
    fn add(&mut self, block: Block) {
        match self.frames.last_mut() {
            Some(Frame::Blocks(blocks) | Frame::Quote(blocks) | Frame::Item(Item { blocks, .. })) => blocks.push(block),
            _ => {}
        }
    }

    /// A table cell: what it says, which in Markdown is one paragraph. Where the table is one of
    /// those past `MAX_DEPTH`, the cell is a paragraph where the table stands.
    fn cell(&mut self) {
        let cell: Vec<Block> = self.finish_text().into_iter().collect();

        match self.frames.last_mut() {
            Some(Frame::Table { row, .. }) => row.push(cell),
            _ => cell.into_iter().for_each(|block| self.add(block)),
        }
    }

    fn row(&mut self) {
        let header = std::mem::take(&mut self.header);

        if let Some(Frame::Table { rows, row, .. }) = self.frames.last_mut() {
            rows.push(Row { header, cells: std::mem::take(row) });
        }
    }

    fn start_link(&mut self, kind: LinkType, dest: &str) {
        self.flush_run();
        // An address of mail is written without the way to it.
        let href = if kind == LinkType::Email { format!("mailto:{dest}") } else { dest.to_string() };
        let target = link_href(&href);
        let start = self.inline().len();

        self.links.push((target.clone(), start));
        self.open_marks.push(Marks { link: target, ..self.marks() });
    }

    /// A link in which nothing is written says where it goes.
    fn end_link(&mut self) {
        let (target, start) = self.links.pop().unwrap_or_default();
        self.flush_run();
        self.open_marks.pop();
        let outside_image = self.images.is_empty();
        let text = self.inline();

        // Inside the text of an image a link says nothing: what it says is in the text of the image.
        let blank = outside_image && text[start..].iter().all(|node| matches!(node, Inline::Text { text, .. } if text.trim().is_empty()));

        if let Some(href) = target.filter(|_| blank) {
            text.truncate(start);
            push_text(text, &href, &Marks { link: Some(href.clone()), ..Default::default() });
        }
    }

    fn start_image(&mut self, dest: &str) {
        self.flush_run();
        self.images.push(Image { target: link_href(dest), alt: String::new() });
    }

    /// An image is a link, since what it shows would have to be uploaded to Jira first: to the
    /// image, or to where the image is a link in itself. The link says what the image says, or
    /// where the image is when it says nothing.
    fn end_image(&mut self) {
        let Some(image) = self.images.pop() else { return };
        let alt = if image.alt.trim().is_empty() {
            image.target.clone().unwrap_or_default()
        } else {
            image.alt.split_whitespace().collect::<Vec<_>>().join(" ")
        };

        let marks = Marks { link: self.marks().link.or(image.target), ..self.marks() };

        push_text(self.inline(), &clean(&alt), &marks);
    }

    /// Writes text where it goes: into the code block being read, the alternative text of the
    /// image being read, or, with its marks, into the text collected so far.
    fn write(&mut self, text: &str, code: bool) {
        if let Some((_, buffer)) = self.code.as_mut() {
            buffer.push_str(text);
            return;
        }

        if let Some(image) = self.images.last_mut() {
            image.alt.push_str(text);
            return;
        }

        let marks = self.marks();
        let marks = if code { Marks { link: marks.link, code: true, ..Default::default() } } else { marks };

        match &mut self.run {
            Some((open, buffer)) if *open == marks => buffer.push_str(text),
            _ => {
                self.flush_run();
                self.run = Some((marks, text.to_string()));
            }
        }
    }

    fn hard_break(&mut self) {
        self.flush_run();

        match self.images.last_mut() {
            Some(image) => image.alt.push(' '),
            None => {
                // The spaces off the end of the line: a line that ends in a break shows none,
                // and `adf.rs` writes none, so that both ways round end the same.
                match self.inline().last_mut() {
                    Some(Inline::Text { text, .. }) if text.ends_with(char::is_whitespace) => {
                        text.truncate(text.trim_end().len());

                        if text.is_empty() {
                            self.inline().pop();
                        }
                    }
                    _ => {}
                }

                self.push(Inline::HardBreak);

                // What comes after a break starts a word.
                self.after_word = false;
            }
        }
    }

    /// Writes the text collected with its marks, and in text that is neither a link nor code
    /// finds what ADF has nodes of its own for: mentions, and addresses written bare.
    fn flush_run(&mut self) {
        let Some((marks, text)) = self.run.take() else { return };
        let characters: Vec<char> = clean(&text).chars().collect();
        let mut plain = 0;
        let mut index = 0;

        while index < characters.len() {
            let glued = if index == 0 { self.after_word } else { characters[index - 1].is_alphanumeric() };
            let bare = !glued && marks.link.is_none() && !marks.code;
            let found: Option<(Option<Inline>, usize)> = match characters[index] {
                '@' if bare => self.mention_at(&characters, index).map(|(node, end)| (Some(node), end)),
                'h' | 'H' if bare => md::url_at(&characters, index).map(|length| (None, address_end(&characters, index, index + length))),
                _ => None,
            };
            let Some((node, end)) = found else {
                index += 1;
                continue;
            };

            push_text(self.inline(), &characters[plain..index].iter().collect::<String>(), &marks);

            match node {
                Some(node) => self.push(node),
                None => {
                    let address: String = characters[index..end].iter().collect();
                    let linked = Marks { link: Some(md::link_target(&address)), ..marks.clone() };
                    push_text(self.inline(), &address, &linked);
                }
            }

            plain = end;
            index = end;
        }

        push_text(self.inline(), &characters[plain..].iter().collect::<String>(), &marks);
        self.after_word = characters.last().is_some_and(|character| character.is_alphanumeric());
    }

    /// A mention starting at `index`: its node, and where it ends. The handle is what TeamHub
    /// takes one for: up to the first character that is not part of a name, folded as it folds
    /// names, without a trailing dot or dash.
    /// A mention starting at `index`: its node, and where it ends. The handle is what TeamHub
    /// takes one for: what `handle_of` makes of a name, folded, without a trailing dot or dash.
    fn mention_at(&self, characters: &[char], index: usize) -> Option<(Inline, usize)> {
        let mut end = index + 1;

        while end < characters.len() && in_handle(characters, end) {
            end += 1;
        }

        while end > index + 1 && matches!(characters[end - 1], '.' | '-') {
            end -= 1;
        }

        let written: String = characters[index + 1..end].iter().collect();
        let handle = hub_core::text::fold(&written);
        let (id, name) = (self.mention)(&handle)?;
        Some((Inline::Mention { id, text: format!("@{}", name.trim_start_matches('@')) }, end))
    }

    fn open_text(&mut self, heading: Option<u8>) {
        self.text = Some(TextBlock { heading, inline: Vec::new() });
        self.after_word = false;
    }

    /// The paragraph or heading being written, as a block; none where nothing was written in it.
    /// A heading is one line, since Markdown has no heading over more than one: a break in it is
    /// a space.
    fn finish_text(&mut self) -> Option<Block> {
        self.flush_run();

        // The next text starts a word, where it is tight behind this one.
        self.after_word = false;

        let text = self.text.take()?;
        let inline = tidy(text.inline);
        let inline = if text.heading.is_some() { one_line(inline) } else { inline };

        (!inline.is_empty()).then(|| Block::Text(TextBlock { heading: text.heading, inline }))
    }

    fn close_text(&mut self) {
        if let Some(block) = self.finish_text() {
            self.add(block);
        }
    }

    fn add_mark(&mut self, set: impl FnOnce(&mut Marks)) {
        let mut marks = self.marks();

        set(&mut marks);
        self.flush_run();
        self.open_marks.push(marks);
    }

    fn marks(&self) -> Marks {
        self.open_marks.last().cloned().unwrap_or_default()
    }

    fn inline(&mut self) -> &mut Vec<Inline> {
        &mut self.text.get_or_insert_with(|| TextBlock { heading: None, inline: Vec::new() }).inline
    }

    fn push(&mut self, node: Inline) {
        self.inline().push(node);
    }

    /// The document once the last event is read.
    fn finish(&mut self) -> Vec<Block> {
        self.close_text();

        match self.frames.pop() {
            Some(Frame::Blocks(blocks)) => blocks,
            _ => Vec::new(),
        }
    }

    /// The blocks as ADF holds them in `place`, two lists that Markdown writes as one being one.
    fn write_blocks(&mut self, blocks: &[Block], place: Place) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();

        for block in blocks {
            match (block, place) {
                // A quote inside a quote, a panel, a list item or a table cell: what it holds is
                // held there already.
                (Block::Quote(inside), Place::Quote | Place::Panel | Place::Cell | Place::ListItem) => out.extend(self.write_blocks(inside, place)),
                (Block::List { start, items }, _) => self.list(*start, items, place).into_iter().for_each(|list| joined(&mut out, list)),
                _ => {
                    if let Some(written) = self.write_block(block, place) {
                        joined(&mut out, written);
                    }
                }
            }
        }

        out
    }

    /// A block as ADF holds it in `place`; none where it says nothing. What the place cannot
    /// hold keeps its words: a table becomes lines, a rule its dashes, a heading its bold.
    fn write_block(&mut self, block: &Block, place: Place) -> Option<Value> {
        match block {
            Block::Text(text) => self.write_text(text, place),
            Block::Code { language, text } => match place {
                Place::Document | Place::ListItem | Place::Quote | Place::Panel => code_block(language, text),
                _ => code_paragraph(text),
            },
            Block::Rule => match place {
                Place::Document => Some(node("rule", None, None)),
                _ => Some(text_paragraph("---")),
            },
            Block::Table(rows) if place != Place::Document => self.rows_text(rows),
            Block::Table(rows) => self.table(rows),
            Block::Quote(inside) => self.write_quote(inside, place),
            Block::List { .. } => None,
        }
    }

    /// A quote; in the document a panel where it is written as `adf.rs` writes one.
    fn write_quote(&mut self, inside: &[Block], place: Place) -> Option<Value> {
        if place == Place::Document {
            if let Some(panel) = self.panel(inside) {
                return Some(panel);
            }
        }

        let content = self.write_blocks(inside, Place::Quote);
        (!content.is_empty()).then(|| node("blockquote", None, Some(content)))
    }

    /// The panel a quote is: its first paragraph is one bold word, a name `adf.rs` writes a panel
    /// with, and more follows it. A quote of a bold word alone is a quote of a bold word.
    fn panel(&mut self, inside: &[Block]) -> Option<Value> {
        let [Block::Text(TextBlock { heading: None, inline }), rest @ ..] = inside else { return None };
        let [Inline::Text { text, marks }] = inline.as_slice() else { return None };
        let bold = *marks == Marks { strong: true, ..Default::default() };
        let panel_type = PANELS.iter().find(|(name, _)| bold && name == &text.as_str()).map(|(_, panel_type)| *panel_type)?;
        let content = self.write_blocks(rest, Place::Panel);

        (!content.is_empty()).then(|| node("panel", Some(json!({ "panelType": panel_type })), Some(content)))
    }

    /// A paragraph; a heading where a heading can be, in a document or a panel, elsewhere the
    /// same words in bold.
    fn write_text(&mut self, text: &TextBlock, place: Place) -> Option<Value> {
        let heading = text.heading.filter(|_| matches!(place, Place::Document | Place::Panel));
        let inline = if text.heading.is_some() && heading.is_none() { bold(&text.inline) } else { text.inline.clone() };
        let content = self.inline_content(&inline);

        (!content.is_empty()).then(|| node(heading.map_or("paragraph", |_| "heading"), heading.map(|level| json!({ "level": level })), Some(content)))
    }

    /// Inline nodes as ADF takes them.
    fn inline_content(&self, inline: &[Inline]) -> Vec<Value> {
        trim(inline.iter().map(inline_value).collect())
    }

    /// A list. In ADF tasks and other items make different lists, so a list of both is cut where
    /// one kind gives way to the other, and an ordered list goes on counting over the cut.
    fn list(&mut self, start: Option<u64>, items: &[Item], place: Place) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        let mut group: Vec<&Item> = Vec::new();
        let mut before = 0;

        for item in items {
            if group.first().is_some_and(|first| first.task() != item.task()) {
                out.extend(self.group(start.map(|start| start + before), &group, place));
                before += group.len() as u64;
                group.clear();
            }

            group.push(item);
        }

        out.extend(self.group(start.map(|start| start + before), &group, place));
        out
    }

    /// Items of one kind: a task list where the place holds one, else a bullet list or an
    /// ordered one, in which a task says its marker.
    fn group(&mut self, start: Option<u64>, group: &[&Item], place: Place) -> Vec<Value> {
        if group.first().is_some_and(|item| item.task()) && !matches!(place, Place::Quote | Place::Panel) {
            return vec![self.task_list(group)];
        }

        let content: Vec<Value> = group.iter().map(|item| self.list_item(item)).collect();

        let list = node(if start.is_some() { "orderedList" } else { "bulletList" }, start.map(|start| json!({ "order": start })), Some(content));
        vec![list]
    }

    /// An item of a list that is not a task list: one of a bullet list or an ordered list, or a
    /// task with more in it than its text and lists of tasks, which says its marker. An item that
    /// says nothing at all says a space, since Jira takes no item that holds nothing. What it
    /// opens with is left as it is, be it text, code or a list, since Jira takes each of them
    /// first.
    fn list_item(&mut self, item: &Item) -> Value {
        let mut content = self.write_blocks(&item.blocks, Place::ListItem);

        if let Some(done) = item.checked {
            marked(&mut content, if done { "[x] " } else { "[ ] " });
        }

        if content.is_empty() {
            content = vec![text_paragraph(" ")];
        }

        node("listItem", None, Some(content))
    }

    /// A task list. Nothing is in a task but its text: where it is more than one paragraph, the
    /// rest is behind hard breaks. The lists of tasks in the task are written after it, as lists
    /// of the list the task is in, where Jira shows them under it.
    fn task_list(&mut self, group: &[&Item]) -> Value {
        let mut tasks: Vec<Value> = Vec::new();

        for item in group {
            let mut inline = Vec::new();

            let held = item.held();

            for (index, block) in held.iter().enumerate() {
                let Block::Text(text) = block else { continue };

                if index > 0 {
                    inline.push(node("hardBreak", None, None));
                }

                inline.extend(self.inline_content(&if text.heading.is_some() { bold(&text.inline) } else { text.inline.clone() }));
            }

            let inline = trim(inline);
            let inline = if inline.is_empty() { vec![text_value(" ", &Marks::default())] } else { inline };
            let state = if item.checked == Some(true) { "DONE" } else { "TODO" };

            tasks.push(node("taskItem", Some(json!({ "localId": "", "state": state })), Some(inline)));

            for block in &held {
                if let Block::List { items, .. } = block {
                    tasks.push(self.task_list(&items.iter().collect::<Vec<_>>()));
                }
            }
        }

        node("taskList", Some(json!({ "localId": "" })), Some(tasks))
    }

    /// A table as wide as its widest row, the first row its header. Markdown has no table without
    /// one, so a header row in which every cell says nothing stands for none: the rows Jira then
    /// gets are all rows of the body. A cell that says nothing says a space, since an empty
    /// paragraph would not be allowed.
    fn table(&mut self, rows: &[Row]) -> Option<Value> {
        let width = rows.iter().map(|row| row.cells.len()).max()?;
        let headerless = rows.first().is_some_and(|row| row.header && row.cells.iter().all(Vec::is_empty));

        let content: Vec<Value> = rows
            .iter()
            .filter(|row| !row.cells.is_empty())
            .skip(usize::from(headerless))
            .enumerate()
            .map(|(index, row)| {
                let cells: Vec<Value> = (0..width)
                    .map(|column| {
                        let content = match row.cells.get(column) {
                            Some(cell) => self.write_blocks(cell, Place::Cell),
                            None => Vec::new(),
                        };
                        let content = if content.is_empty() { vec![text_paragraph(" ")] } else { content };

                        node(if !headerless && (row.header || index == 0) { "tableHeader" } else { "tableCell" }, None, Some(content))
                    })
                    .collect();

                node("tableRow", None, Some(cells))
            })
            .collect();

        (!content.is_empty()).then(|| node("table", None, Some(content)))
    }

    /// A table where no table can be: one paragraph with a line per row, the cells between pipes.
    fn rows_text(&self, rows: &[Row]) -> Option<Value> {
        let mut inline: Vec<Inline> = Vec::new();

        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                inline.push(Inline::HardBreak);
            }

            for (column, cell) in row.cells.iter().enumerate() {
                if column > 0 {
                    push_text(&mut inline, " | ", &Marks::default());
                }

                for block in cell {
                    if let Block::Text(text) = block {
                        inline.extend(text.inline.iter().cloned());
                    }
                }
            }
        }

        let content = self.inline_content(&tidy(inline));
        (!content.is_empty()).then(|| node("paragraph", None, Some(content)))
    }
}

/// Text without the control characters nothing shows: a tab and a line break stay, and one that
/// is whitespace, as a line of a page ends, is a space, so that the words it parts are not joined.
fn clean(text: &str) -> String {
    text.chars()
        .filter_map(|character| {
            if !character.is_control() || matches!(character, '\t' | '\n') {
                Some(character)
            } else {
                character.is_whitespace().then_some(' ')
            }
        })
        .collect()
}

/// The language of a fenced code block as Jira takes it: the first word of what follows the
/// fence, kept to what a language is named with, as `md::fence` keeps it.
fn language(info: &str) -> String {
    info.split_whitespace()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|character| character.is_alphanumeric() || matches!(character, '+' | '-' | '#' | '_'))
        .take(24)
        .collect::<String>()
        .to_lowercase()
}

/// Where a link goes, as ADF takes it; none where it must go nowhere: to nothing, or to a script,
/// read the way a browser reads it whatever hides its scheme.
fn link_href(href: &str) -> Option<String> {
    let compact: String = href.chars().filter(|character| !character.is_whitespace() && !character.is_control()).collect::<String>().to_lowercase();
    let scheme = compact.split(['/', '?', '#']).next().unwrap_or("").split(':').next().unwrap_or("");

    (!href.trim().is_empty() && !matches!(scheme, "javascript" | "data" | "vbscript")).then(|| md::link_target(href))
}

/// A code block, with its language where it has one.
fn code_block(language: &str, text: &str) -> Option<Value> {
    (!text.is_empty())
        .then(|| node("codeBlock", (!language.is_empty()).then(|| json!({ "language": language })), Some(vec![text_value(text, &Marks::default())])))
}

/// A code block where no code block can be: a paragraph with its lines as code, behind line breaks.
/// A line that says nothing says nothing, since a text node is never empty.
fn code_paragraph(text: &str) -> Option<Value> {
    let mut content: Vec<Value> = Vec::new();

    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            content.push(node("hardBreak", None, None));
        }

        if !line.is_empty() {
            content.push(text_value(line, &Marks { code: true, ..Default::default() }));
        }
    }

    (!content.is_empty()).then(|| node("paragraph", None, Some(content)))
}

/// A paragraph of plain text.
fn text_paragraph(text: &str) -> Value {
    node("paragraph", None, Some(vec![text_value(text, &Marks::default())]))
}

/// Whether the character at `index` is part of a handle as `handle_of` writes one: a letter or a
/// digit, the dot that stands for the whitespace of a name, a dash or an underscore, or an
/// apostrophe with a letter on each side of it, which joins the letters of one name, as in
/// `o'neil`. One letter after an apostrophe is the end of an English possessive, `nowak's`,
/// which belongs to the sentence.
fn in_handle(characters: &[char], index: usize) -> bool {
    let letter = |at: usize| characters.get(at).is_some_and(|next| next.is_alphanumeric());
    let character = characters[index];

    character.is_alphanumeric() || matches!(character, '.' | '_' | '-') || (character == '\'' && letter(index + 1) && letter(index + 2))
}

/// Inline nodes of one line: a line break in them is a space, and what it joined is one text.
fn one_line(inline: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::new();

    for node in inline {
        match node {
            Inline::HardBreak => push_text(&mut out, " ", &Marks::default()),
            Inline::Text { text, marks } => push_text(&mut out, &text.replace('\n', " "), &marks),
            node => out.push(node),
        }
    }

    out
}

/// A heading that is not written as one says the same in bold. Code takes no mark but a link, so
/// it stays as it is, and no mark reaches over a space.
fn bold(inline: &[Inline]) -> Vec<Inline> {
    tidy(
        inline
            .iter()
            .cloned()
            .map(|node| match node {
                Inline::Text { text, marks } if !marks.code => Inline::Text { text, marks: Marks { strong: true, ..marks } },
                node => node,
            })
            .collect(),
    )
}

/// Puts a node after the others, where two lists of a kind that Markdown writes as one are one.
fn joined(out: &mut Vec<Value>, node: Value) {
    if let Some(last) = out.last_mut() {
        if continues(last, &node) {
            if let Some(content) = node["content"].as_array() {
                last["content"].as_array_mut().map(|items| items.extend(content.iter().cloned()));
            }

            return;
        }
    }

    out.push(node);
}

/// Whether `next` is a list that in Markdown is the same list as `last`: a list of bullets
/// behind one of bullets, or a list of tasks behind one of tasks, which `adf.rs` writes with one
/// marker. Ordered lists are kept apart there by their two delimiters.
fn continues(last: &Value, next: &Value) -> bool {
    match (kind(last), kind(next)) {
        ("bulletList", "bulletList") | ("taskList", "taskList") => true,
        _ => false,
    }
}

/// `content`, which opens a list item that says its marker, with `marker` said first: joined to
/// the text the paragraph it opens with starts with, where that is plain; a paragraph of its own
/// where the item opens with anything else. Reading it back gives the same.
fn marked(content: &mut Vec<Value>, marker: &str) {
    let Some(inline) = content.first_mut().filter(|first| kind(first) == "paragraph").and_then(|first| first["content"].as_array_mut()) else {
        return content.insert(0, text_paragraph(marker.trim_end()));
    };

    match inline.first_mut() {
        Some(text) if kind(text) == "text" && text["marks"].as_array().is_none_or(Vec::is_empty) => {
            let said = text["text"].as_str().unwrap_or("");
            let joined = if said.trim().is_empty() { marker.trim_end().to_string() } else { format!("{marker}{said}") };

            text["text"] = json!(joined);
        }
        _ => inline.insert(0, text_value(marker, &Marks::default())),
    }
}

/// Where the address that starts at `start` ends. `md::url_at` leaves a closing bracket out,
/// since one may close what the sentence opened; one that closes a bracket of the address is
/// part of it, as in `https://en.wikipedia.org/wiki/Foo_(bar)`.
fn address_end(characters: &[char], start: usize, mut end: usize) -> usize {
    let mut unclosed = characters[start..end].iter().filter(|&&character| character == '(').count() as isize
        - characters[start..end].iter().filter(|&&character| character == ')').count() as isize;

    while characters.get(end) == Some(&')') && unclosed > 0 {
        end += 1;
        unclosed -= 1;
    }

    end
}

fn inline_value(from: &Inline) -> Value {
    match from {
        Inline::HardBreak => node("hardBreak", None, None),
        Inline::Mention { id, text } => node("mention", Some(json!({ "id": id, "text": text })), None),
        Inline::Text { text, marks } => text_value(text, marks),
    }
}

impl Marks {
    /// The marks as ADF takes them, outermost first, the link with where it goes; none on text
    /// made only of spaces.
    fn values(&self, text: &str) -> Vec<Value> {
        [
            self.link.as_ref().map(|href| json!({ "type": "link", "attrs": { "href": href } })),
            self.strong.then(|| json!({ "type": "strong" })),
            self.em.then(|| json!({ "type": "em" })),
            self.strike.then(|| json!({ "type": "strike" })),
            self.code.then(|| json!({ "type": "code" })),
        ]
        .into_iter()
        .flatten()
        .filter(|_| !text.trim().is_empty())
        .collect()
    }
}

/// Inline nodes as ADF takes them: no empty text, no mark on text made only of spaces, no space
/// under a mark at its ends, and nothing made only of spaces or line breaks at the ends of all.
fn tidy(inline: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::new();

    for node in inline {
        let (text, marks) = match node {
            Inline::Text { text, marks } => (text, marks),
            node => {
                out.push(node);
                continue;
            }
        };

        let plain = text.trim().is_empty();

        if plain || marks.code || marks == Marks::default() {
            let unmarked = Marks::default();

            push_text(&mut out, &text, if plain { &unmarked } else { &marks });
            continue;
        }

        let start = text.len() - text.trim_start().len();
        let end = text.trim_end().len();

        push_text(&mut out, &text[..start], &Marks::default());
        push_text(&mut out, &text[start..end], &marks);
        push_text(&mut out, &text[end..], &Marks::default());
    }

    let blank = |node: &Inline| match node {
        Inline::HardBreak => true,
        Inline::Text { text, .. } => text.trim().is_empty(),
        _ => false,
    };

    // Counted, then taken off at once: taken off one by one, each moves all that is after it.
    let leading = out.iter().take_while(|node| blank(node)).count();
    out.drain(..leading);

    while out.last().is_some_and(&blank) {
        out.pop();
    }

    // A paragraph starts and ends with what it says, not with a space left by an empty mark.
    trim_edge(out.first_mut(), false);
    trim_edge(out.last_mut(), true);

    out
}

/// The spaces off one end of the text, the start or the end, where it is plain: a mark keeps
/// what is under it, and so does code, where a space may be what was written.
fn trim_edge(node: Option<&mut Inline>, end: bool) {
    if let Some(Inline::Text { text, marks }) = node {
        if *marks == Marks::default() {
            *text = if end { text.trim_end() } else { text.trim_start() }.to_string();
        }
    }
}

/// Adds text to inline nodes, a line break in it becoming a hard break; text with the marks of
/// what precedes it joins it.
fn push_text(inline: &mut Vec<Inline>, text: &str, marks: &Marks) {
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            inline.push(Inline::HardBreak);
        }

        // Nothing is written for what says nothing: a text node is never empty.
        if line.is_empty() {
            continue;
        }

        if let Some(Inline::Text { text, marks: open }) = inline.last_mut() {
            if open == marks {
                text.push_str(line);
                continue;
            }
        }

        inline.push(Inline::Text { text: line.to_string(), marks: marks.clone() });
    }
}

/// Inline nodes without what only pads them at the ends: line breaks, and text made of spaces.
fn trim(mut content: Vec<Value>) -> Vec<Value> {
    let blank = |node: &Value| kind(node) == "hardBreak" || node["text"].as_str().is_some_and(|text| text.trim().is_empty());

    let leading = content.iter().take_while(|node| blank(node)).count();
    content.drain(..leading);

    while content.last().is_some_and(&blank) {
        content.pop();
    }

    content
}

/// An id Jira tells tasks and lists apart by: never one of another, the same for the same text
/// every time, and shaped as the ones Jira makes itself. `number` is where the task is in the
/// document.
fn local_id(number: u64) -> String {
    let digest = hex::encode(Sha256::digest(format!("team-hub to_adf localId {number}").as_bytes()));

    format!("{}-{}-4{}-a{}-{}", &digest[0..8], &digest[8..12], &digest[13..16], &digest[17..20], &digest[20..32])
}

/// A text node, with its marks unless it is made only of spaces.
fn text_value(text: &str, marks: &Marks) -> Value {
    let marks = marks.values(text);
    let mut node = json!({ "type": "text", "text": text });

    if !marks.is_empty() {
        node["marks"] = json!(marks);
    }

    node
}

fn node(node_type: &str, attrs: Option<Value>, content: Option<Vec<Value>>) -> Value {
    let mut node = json!({ "type": node_type });

    if let Some(attrs) = attrs {
        node["attrs"] = attrs;
    }

    if let Some(content) = content {
        node["content"] = json!(content);
    }

    node
}

fn kind(node: &Value) -> &str {
    node["type"].as_str().unwrap_or("")
}
