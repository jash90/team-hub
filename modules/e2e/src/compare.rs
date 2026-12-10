//! The expected result of a scenario (TEAM-89, `docs/e2e-jobs.md` → "Expected result"): the file
//! the app offered for download in a scenario's run, compared by content with the expected file the
//! scenario names. Pure: bytes in, an outcome and what differs out.
//!
//! The type is told by the first bytes of each file (`%PDF-`, `PK\x03\x04`, an image's signature),
//! never by its name, and files of two types differ by that alone:
//!
//! - PDF: the number of pages, the text of each page, whitespace collapsed, and the images and form
//!   XObjects each page's resources name (what it can draw with `Do`), by the digests of their
//!   decoded content, whatever their names;
//!   metadata (dates, producer, ids) is ignored. Not compared: what a page draws with its own
//!   operators besides text (lines, shapes, inline images). An encrypted PDF that does not open with
//!   an empty password, or one that does not parse, cannot be compared.
//! - image (PNG, JPEG, GIF, WebP): the size, and then each pixel: one differs when any of its RGBA
//!   channels differs by more than `PIXEL_TOLERANCE`, so a re-encoded image still matches.
//! - ZIP: the names of its files, and the content of each file both have, compared by its own type.
//!   In an Office document (OOXML, with `[Content_Types].xml`; ODF, with `mimetype`) the part that
//!   holds its metadata (`docProps/core.xml` and `docProps/app.xml`; `meta.xml`) is left out: it
//!   carries the time the file was saved.
//! - anything else: byte for byte.
//!
//! Readings are bounded (`MAX_PDF_PAGES`, `MAX_PDF_STREAM_BYTES`, `MAX_DECODED_PDF_BYTES`,
//! `MAX_DECODED_XOBJECT_BYTES`, `MAX_PDF_NAMED`, `MAX_PDF_FONT_ENTRIES`, `MAX_IMAGE_PIXELS`, `MAX_ZIP_ENTRIES`, `MAX_ZIP_DEPTH`,
//! `MAX_UNPACKED_BYTES`), so what is read past them makes the comparison `Unreadable`. Not all of a
//! PDF's reading is bounded here: as it loads, lopdf decodes its object streams and cross-reference
//! streams, each up to `MAX_PDF_STREAM_BYTES`, and their number is bounded only by the file's size, so
//! a PDF built for it can use up memory while it loads. The server therefore never calls this itself:
//! it runs it in a child process with a memory and a time limit (`compare_process`). At most
//! `MAX_DIFFERENCES` differences are kept.
//!
//! The texts are English, as everything the server says; the interface puts them into Polish
//! (`web/src/i18n/server.pl.ts`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Cursor, Read};

use image::ImageFormat;
use lopdf::{Dictionary, Document, Object, ObjectId};
use sha2::{Digest, Sha256};

/// The most pages of a PDF that are compared.
pub const MAX_PDF_PAGES: usize = 2000;
/// The most bytes one stream of a PDF, or the content of one of its pages, is decoded to.
pub const MAX_PDF_STREAM_BYTES: usize = 16 * 1024 * 1024;
/// How deep forms inside forms are opened to find what they draw.
const MAX_FORM_DEPTH: usize = 32;
/// The most bytes decoded from the pages of all the PDFs of one comparison together: their content,
/// once for each page.
pub const MAX_DECODED_PDF_BYTES: u64 = 500 * 1024 * 1024;
/// The most bytes decoded from the images and forms the pages of all the PDFs of one comparison
/// name, each once.
pub const MAX_DECODED_XOBJECT_BYTES: u64 = 500 * 1024 * 1024;
/// The most images and forms the pages of all the PDFs of one comparison name together, counted
/// again for each page and each form that names them, so resources many pages share are counted
/// for each.
pub const MAX_PDF_NAMED: u64 = 1_000_000;
/// The most entries of the fonts the pages of all the PDFs of one comparison name together: each
/// font and each entry of its `/Differences`, counted again for each page that names it.
pub const MAX_PDF_FONT_ENTRIES: u64 = 20_000_000;
/// The largest image compared, in pixels (width times height).
pub const MAX_IMAGE_PIXELS: u64 = 50_000_000;
/// How far a channel of a pixel (0 to 255) may be off before the pixel counts as different.
pub const PIXEL_TOLERANCE: u8 = 8;
/// The most files in one ZIP.
pub const MAX_ZIP_ENTRIES: usize = 2000;
/// How deep ZIPs inside ZIPs are opened: the outermost is depth 1.
pub const MAX_ZIP_DEPTH: usize = 3;
/// The most bytes unpacked from all the ZIPs of one comparison together, both files' and nested ones.
pub const MAX_UNPACKED_BYTES: u64 = 500 * 1024 * 1024;
/// The most differences kept; the rest are counted.
pub const MAX_DIFFERENCES: usize = 20;
/// The longest excerpt of a page's text shown where it first differs.
const EXCERPT_CHARS: usize = 80;
/// How much of the text before the first difference an excerpt starts with.
const EXCERPT_LEAD: usize = 20;
/// The extensions of the downloads e2e scans for secrets (`docs/reference/security.mdx` → "Downloads").
const SCANNED_EXTENSIONS: [&str; 5] = ["txt", "csv", "json", "html", "htm"];
/// What e2e writes in place of a secret it masks in a download.
const MASK_MARK: &[u8] = b"<secret:";

const PDF_ENCRYPTED: &str = "the PDF is encrypted";
const ANOTHER_FORMAT: &str = "another format";
const MAYBE_MASKED: &str = "e2e may have masked secrets in the downloaded text file";
const ZIP_TOO_LARGE: &str = "the ZIP files unpack to more than 500 MB";
const ZIP_TOO_DEEP: &str = "ZIP files are nested more than 3 deep";
const PDF_TOO_LARGE: &str = "the pages of the PDF files decode to more than 500 MB";
const XOBJECTS_TOO_LARGE: &str = "the images and forms of the PDF files decode to more than 500 MB";
const PDF_NAMES_TOO_MANY: &str = "the pages of the PDF files name more than a million images and forms";
const FONT_ENTRIES_TOO_MANY: &str = "the fonts the pages of the PDF files name have more than 20 million entries";
/// The parts of an OOXML package (`[Content_Types].xml`) that hold its metadata.
const OOXML_METADATA: [&str; 2] = ["docProps/core.xml", "docProps/app.xml"];
/// The part of an ODF package (`mimetype`) that holds its metadata.
const ODF_METADATA: &str = "meta.xml";

/// How a downloaded file compares with the expected one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Matches,
    Differs,
    /// One of the files cannot be read as its type says, or is past a limit: `differences` says why.
    Unreadable,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Matches => "matches",
            Self::Differs => "differs",
            Self::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    pub outcome: Outcome,
    pub differences: Vec<String>,
}

impl Comparison {
    pub fn unreadable(reason: impl Into<String>) -> Self {
        Self { outcome: Outcome::Unreadable, differences: vec![reason.into()] }
    }
}

/// What a file is, by its first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Pdf,
    Zip,
    Image(ImageFormat),
    Bytes,
}

impl Kind {
    fn of(bytes: &[u8]) -> Self {
        if bytes.starts_with(b"%PDF-") {
            return Self::Pdf;
        }

        // A ZIP starts with its first file's header, or, empty, with the end of its directory.
        if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
            return Self::Zip;
        }

        match image::guess_format(bytes) {
            Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP)) => Self::Image(format),
            _ => Self::Bytes,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Zip => "ZIP",
            Self::Image(ImageFormat::Png) => "PNG",
            Self::Image(ImageFormat::Jpeg) => "JPEG",
            Self::Image(ImageFormat::Gif) => "GIF",
            Self::Image(ImageFormat::WebP) => "WebP",
            Self::Image(_) | Self::Bytes => ANOTHER_FORMAT,
        }
    }

    /// Two files of these kinds are compared as one type: any two images by their pixels.
    fn same_type(self, other: Self) -> bool {
        matches!((self, other), (Self::Image(_), Self::Image(_))) || self == other
    }
}

/// What a comparison may still unpack from ZIPs, decode from the pages of PDFs, decode from the
/// images and forms those pages name, how many more images and forms they may name, and how many
/// more entries the fonts they name may have.
struct Budget {
    unpacked_left: u64,
    decoded_left: u64,
    xobjects_left: u64,
    named_left: u64,
    font_entries_left: u64,
}

impl Budget {
    fn new() -> Self {
        Self { unpacked_left: MAX_UNPACKED_BYTES, decoded_left: MAX_DECODED_PDF_BYTES, xobjects_left: MAX_DECODED_XOBJECT_BYTES, named_left: MAX_PDF_NAMED, font_entries_left: MAX_PDF_FONT_ENTRIES }
    }

    /// Takes an image or form a page names off what is left.
    fn named(&mut self) -> Result<(), String> {
        self.named_left = self.named_left.checked_sub(1).ok_or_else(|| PDF_NAMES_TOO_MANY.to_string())?;
        Ok(())
    }

    /// Takes `count` entries of the fonts a page names off what is left.
    fn font_entries(&mut self, count: usize) -> Result<(), String> {
        self.font_entries_left = self.font_entries_left.checked_sub(count as u64).ok_or_else(|| FONT_ENTRIES_TOO_MANY.to_string())?;
        Ok(())
    }

    /// The most bytes the next PDF stream may decode to: what is left, at most `MAX_PDF_STREAM_BYTES`.
    fn stream_limit(&self) -> usize {
        usize::try_from(self.decoded_left).unwrap_or(usize::MAX).min(MAX_PDF_STREAM_BYTES)
    }

    /// Takes `bytes` decoded from a PDF off what is left.
    fn decoded(&mut self, bytes: usize) {
        self.decoded_left = self.decoded_left.saturating_sub(bytes as u64);
    }
}

/// The downloaded file `actual` (the app named it `actual_name`, the last part of its path in the
/// report) compared with the `expected` file. `masked` says e2e scanned the download for secrets
/// (the report's `redaction: "complete"`): a text file that then differs may differ by the masks.
pub fn compare_download(expected: &[u8], actual: &[u8], actual_name: &str, masked: bool) -> Comparison {
    let mut comparison = compare(expected, actual);
    let extension = actual_name.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default();
    let scanned = SCANNED_EXTENSIONS.contains(&extension.as_str());

    if comparison.outcome == Outcome::Differs && scanned && (masked || contains(actual, MASK_MARK)) {
        comparison.differences.push(MAYBE_MASKED.to_string());
    }

    comparison
}

/// `actual` compared with `expected` by content, by the type of each (see the module's notes).
pub fn compare(expected: &[u8], actual: &[u8]) -> Comparison {
    let mut budget = Budget::new();

    match compare_at(expected, actual, 1, &mut budget) {
        Ok(differences) if differences.is_empty() => Comparison { outcome: Outcome::Matches, differences },
        Ok(differences) => Comparison { outcome: Outcome::Differs, differences: capped(differences) },
        Err(reason) => Comparison::unreadable(reason),
    }
}

/// At most `MAX_DIFFERENCES`, the last of them saying how many more there are.
fn capped(mut differences: Vec<String>) -> Vec<String> {
    if differences.len() > MAX_DIFFERENCES {
        let more = differences.len() - (MAX_DIFFERENCES - 1);
        differences.truncate(MAX_DIFFERENCES - 1);
        differences.push(format!("…and {more} more"));
    }

    differences
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// The differences between two files (none: they match), or why they cannot be compared. `depth`
/// counts the ZIPs these files are inside, plus one.
fn compare_at(expected: &[u8], actual: &[u8], depth: usize, budget: &mut Budget) -> Result<Vec<String>, String> {
    let (expected_kind, actual_kind) = (Kind::of(expected), Kind::of(actual));

    if !expected_kind.same_type(actual_kind) {
        return Ok(vec![format!("file type: {} instead of {}", actual_kind.name(), expected_kind.name())]);
    }

    // The same bytes are the same file, whatever its type.
    if expected == actual {
        return Ok(Vec::new());
    }

    match expected_kind {
        Kind::Pdf => compare_pdfs(expected, actual, budget),
        Kind::Image(_) => compare_images(expected, actual),
        Kind::Zip => compare_zips(expected, actual, depth, budget),
        Kind::Bytes => Ok(vec![format!("the content differs ({} bytes instead of {})", actual.len(), expected.len())]),
    }
}

// ---------- PDF ----------

/// Runs of whitespace as one space, and none at the ends: line breaks and spacing are layout, not text.
fn collapsed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What is compared of a page of a PDF: its text, whitespace collapsed, and the digests of the
/// images and forms its resources name (what it can draw with `Do`), sorted, so their names do not
/// count.
#[derive(Debug, PartialEq, Eq)]
struct Page {
    text: String,
    drawn: Vec<[u8; 32]>,
}

/// Whether a lopdf error says a stream would decode past its limit.
fn past_limit(error: &lopdf::Error) -> bool {
    matches!(error, lopdf::Error::Decompress(lopdf::DecompressError::MemoryLimitExceeded { .. }))
}

/// The pages of a PDF, in order. Each page's content is decoded once to be charged to the budget
/// and once more as its text is read, so a content stream many pages share is charged for each.
fn pdf_pages(bytes: &[u8], budget: &mut Budget) -> Result<Vec<Page>, String> {
    let options = lopdf::LoadOptions::with_max_decompressed_size(MAX_PDF_STREAM_BYTES);
    let mut document = Document::load_mem_with_options(bytes, options).map_err(|error| format!("the PDF cannot be read: {error}"))?;

    // A PDF that is only "protected" (an owner password) opens with an empty user password.
    if document.is_encrypted() && document.decrypt("").is_err() {
        return Err(PDF_ENCRYPTED.to_string());
    }

    let pages = document.get_pages();

    if pages.len() > MAX_PDF_PAGES {
        return Err(format!("the PDF has more than {MAX_PDF_PAGES} pages"));
    }

    let mut digests: HashMap<ObjectId, [u8; 32]> = HashMap::new();
    let mut failed_cmaps = BTreeSet::new();
    let mut read = Vec::with_capacity(pages.len());

    for (number, page_id) in pages {
        let unreadable = |error: lopdf::Error| format!("page {number} of the PDF cannot be read: {error}");
        let limit = budget.stream_limit();
        let content = match document.get_page_content_with_limit(page_id, limit) {
            Ok(content) => content,
            Err(error) if past_limit(&error) && limit < MAX_PDF_STREAM_BYTES => return Err(PDF_TOO_LARGE.to_string()),
            Err(error) => return Err(unreadable(error)),
        };
        budget.decoded(content.len());
        drop(content);

        let hidden = charge_fonts(&document, page_id, &page_resources(&document, page_id), unreadable, &mut failed_cmaps, budget)?;
        // lopdf reads a font whose CMap failed to decode by its `/Encoding`, as it does when the font
        // has none: hidden, the CMap is not decoded again for each page (`charge_fonts`). Only those
        // this page's fonts name are hidden, so the work is bounded by the fonts charged for it.
        let text = with_hidden(&mut document, &hidden, |document| document.extract_text_with_limit(&[number], MAX_PDF_STREAM_BYTES)).map_err(unreadable)?;
        let mut drawn = Vec::new();
        let mut seen = BTreeSet::new();

        for resources in page_resources(&document, page_id) {
            drawn_by(&document, resources, 1, &mut seen, &mut digests, &mut drawn, budget)?;
        }

        drawn.sort_unstable();
        read.push(Page { text: collapsed(&text), drawn });
    }

    Ok(read)
}

/// What `read` returns from `document` with the objects `hidden` names taken out (`Null` in their
/// place); they are put back before it returns, whatever `read` returned.
fn with_hidden<T>(document: &mut Document, hidden: &BTreeSet<ObjectId>, read: impl FnOnce(&Document) -> T) -> T {
    let taken: Vec<(ObjectId, Object)> = hidden.iter().filter_map(|id| document.objects.get_mut(id).map(|object| (*id, std::mem::replace(object, Object::Null)))).collect();
    let result = read(document);

    for (id, object) in taken {
        document.objects.insert(id, object);
    }

    result
}

/// The resource dictionaries of a page, its own or inherited, nearest first.
fn page_resources(document: &Document, page_id: ObjectId) -> Vec<&Dictionary> {
    let Ok((inline, ids)) = document.get_page_resources(page_id) else { return Vec::new() };

    inline.into_iter().chain(ids.into_iter().filter_map(|id| document.get_dictionary(id).ok())).collect()
}

/// Charges what lopdf does to read the text of a page, before it does it: each font the page's
/// resources name, and each entry of a font's `/Differences`, to the entries its fonts may have;
/// and each font's `ToUnicode` CMap, decoded here to be measured, to what its pages may decode.
/// lopdf reads the fonts again for each page, as it reads the page's text, so a font many pages
/// share is charged for each. A CMap that fails to decode may have been decoded up to the limit
/// first: it is charged that limit, once for the file, and added to `failed`, so it is not decoded
/// here again. Returned are the failed CMaps this page's fonts name, which `pdf_pages` hides from
/// lopdf as it reads the page's text, so lopdf does not decode them either (it then reads the font
/// by its `/Encoding`, as it would after the failure). A CMap the font does not name by reference
/// cannot be hidden, and is charged the limit for each page. A CMap that decodes past
/// `MAX_PDF_STREAM_BYTES` fails the page, as it does in lopdf (`unreadable`).
fn charge_fonts(document: &Document, page_id: ObjectId, resources: &[&Dictionary], unreadable: impl Fn(lopdf::Error) -> String, failed: &mut BTreeSet<ObjectId>, budget: &mut Budget) -> Result<BTreeSet<ObjectId>, String> {
    let mut hidden = BTreeSet::new();

    for resources in resources {
        if let Ok(fonts) = resources.get(b"Font").and_then(|object| document.dereference(object)).and_then(|(_, object)| object.as_dict()) {
            budget.font_entries(fonts.len())?;
        }
    }

    let Ok(fonts) = document.get_page_fonts(page_id) else { return Ok(hidden) };

    for font in fonts.values() {
        let differences = font.get_deref(b"Encoding", document).and_then(Object::as_dict).and_then(|encoding| encoding.get(b"Differences")).and_then(Object::as_array).map_or(0, Vec::len);
        budget.font_entries(differences)?;

        let Ok(cmap) = font.get_deref(b"ToUnicode", document).and_then(Object::as_stream) else { continue };
        let id = font.get(b"ToUnicode").and_then(Object::as_reference).ok();

        if let Some(id) = id.filter(|id| failed.contains(id)) {
            hidden.insert(id);
            continue;
        }

        let limit = budget.stream_limit();

        match cmap.get_plain_content_with_limit(limit) {
            Ok(content) => budget.decoded(content.len()),
            Err(error) if past_limit(&error) && limit < MAX_PDF_STREAM_BYTES => return Err(PDF_TOO_LARGE.to_string()),
            Err(error) if past_limit(&error) => return Err(unreadable(error)),
            // lopdf then reads the font by its `/Encoding`. It fails the same way past this limit:
            // each layer is refused at the limit before anything else can fail in it.
            Err(_) => {
                budget.decoded(limit);
                failed.extend(id);
                hidden.extend(id);
            }
        }
    }

    Ok(hidden)
}

/// Adds the digests of the XObjects `resources` names, and of those the forms among them name in
/// turn, to `drawn`; `seen` keeps a form that names itself from being opened again. Each name is
/// charged to what a comparison may name, once for each page and form that names it. A stream is
/// decoded once for the file (`digests`), up to `MAX_PDF_STREAM_BYTES`, its decoded bytes charged
/// to the budget. One that does not decode here (a JPEG's `DCTDecode`, or past that size) is taken
/// as it is stored: either way the digest depends on the stream alone, never on what is left.
fn drawn_by(document: &Document, resources: &Dictionary, depth: usize, seen: &mut BTreeSet<ObjectId>, digests: &mut HashMap<ObjectId, [u8; 32]>, drawn: &mut Vec<[u8; 32]>, budget: &mut Budget) -> Result<(), String> {
    let Ok(xobjects) = resources.get(b"XObject").and_then(|object| document.dereference(object)).and_then(|(_, object)| object.as_dict()) else {
        return Ok(());
    };

    for (_, value) in xobjects.iter() {
        budget.named()?;

        let Ok(id) = value.as_reference() else { continue };

        if !seen.insert(id) {
            continue;
        }

        let Ok(stream) = document.get_object(id).and_then(Object::as_stream) else { continue };
        let digest = match digests.get(&id) {
            Some(digest) => *digest,
            None => {
                let digest: [u8; 32] = match stream.decompressed_content_with_limit(MAX_PDF_STREAM_BYTES) {
                    Ok(content) => {
                        budget.xobjects_left = budget.xobjects_left.checked_sub(content.len() as u64).ok_or_else(|| XOBJECTS_TOO_LARGE.to_string())?;
                        Sha256::digest(&content).into()
                    }
                    Err(_) => Sha256::digest(&stream.content).into(),
                };
                digests.insert(id, digest);
                digest
            }
        };

        drawn.push(digest);

        // A form draws with resources of its own; forms nested deeper are taken by their own content.
        if depth >= MAX_FORM_DEPTH {
            continue;
        }

        if let Ok(inner) = stream.dict.get(b"Resources").and_then(|object| document.dereference(object)).and_then(|(_, object)| object.as_dict()) {
            drawn_by(document, inner, depth + 1, seen, digests, drawn, budget)?;
        }
    }

    Ok(())
}

/// Where two texts first differ: up to `EXCERPT_CHARS` characters of each from a little before it.
fn excerpts(expected: &str, actual: &str) -> (String, String) {
    let (expected, actual): (Vec<char>, Vec<char>) = (expected.chars().collect(), actual.chars().collect());
    let first = expected.iter().zip(&actual).position(|(a, b)| a != b).unwrap_or(expected.len().min(actual.len()));
    let start = first.saturating_sub(EXCERPT_LEAD);
    let excerpt = |text: &[char]| {
        let end = (start + EXCERPT_CHARS).min(text.len());
        let mut out: String = text.get(start..end).unwrap_or_default().iter().collect();

        if start > 0 {
            out.insert(0, '…');
        }

        if end < text.len() {
            out.push('…');
        }

        out
    };

    (excerpt(&expected), excerpt(&actual))
}

fn compare_pdfs(expected: &[u8], actual: &[u8], budget: &mut Budget) -> Result<Vec<String>, String> {
    let (expected, actual) = (pdf_pages(expected, budget)?, pdf_pages(actual, budget)?);
    let mut differences = Vec::new();

    if expected.len() != actual.len() {
        differences.push(format!("pages: {} instead of {}", actual.len(), expected.len()));
    }

    // The pages both have are compared still, so a page added at the end shows as only that.
    for (index, (expected_page, actual_page)) in expected.iter().zip(&actual).enumerate() {
        if expected_page.text != actual_page.text {
            let (was, is) = excerpts(&expected_page.text, &actual_page.text);

            differences.push(format!("page {}: the text differs (expected “{was}”, got “{is}”)", index + 1));
        }

        if expected_page.drawn != actual_page.drawn {
            differences.push(format!("page {}: the images or forms it draws differ", index + 1));
        }
    }

    Ok(differences)
}

// ---------- images ----------

/// The pixels of an image as RGBA, refused past `MAX_IMAGE_PIXELS` before it is decoded.
fn rgba(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    let unreadable = |error: image::ImageError| format!("the image cannot be read: {error}");
    let (width, height) = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|error| format!("the image cannot be read: {error}"))?.into_dimensions().map_err(unreadable)?;

    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(format!("the image has more than {} megapixels", MAX_IMAGE_PIXELS / 1_000_000));
    }

    Ok(image::load_from_memory(bytes).map_err(unreadable)?.to_rgba8())
}

fn compare_images(expected: &[u8], actual: &[u8]) -> Result<Vec<String>, String> {
    let (expected, actual) = (rgba(expected)?, rgba(actual)?);

    if expected.dimensions() != actual.dimensions() {
        let ((ew, eh), (aw, ah)) = (expected.dimensions(), actual.dimensions());

        return Ok(vec![format!("size {aw}x{ah} instead of {ew}x{eh}")]);
    }

    let differing = expected
        .pixels()
        .zip(actual.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0.iter()).any(|(x, y)| x.abs_diff(*y) > PIXEL_TOLERANCE))
        .count();

    if differing == 0 {
        return Ok(Vec::new());
    }

    let total = u64::from(expected.width()) * u64::from(expected.height());
    let percent = differing as f64 * 100.0 / total.max(1) as f64;

    Ok(vec![format!("{differing} pixels differ ({percent:.2}%)")])
}

// ---------- ZIP ----------

/// The files of a ZIP by name, folders left out, each read whole within what the budget has left.
fn zip_files(bytes: &[u8], budget: &mut Budget) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let unreadable = |error: zip::result::ZipError| format!("the ZIP cannot be read: {error}");
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(unreadable)?;

    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(format!("the ZIP holds more than {MAX_ZIP_ENTRIES} files"));
    }

    let mut files = BTreeMap::new();

    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(unreadable)?;

        if entry.is_dir() {
            continue;
        }

        let name = entry.name().map_err(unreadable)?.to_string();
        let mut content = Vec::new();
        // One byte past what is left tells a file that would go past it, whatever its header says.
        entry.take(budget.unpacked_left.saturating_add(1)).read_to_end(&mut content).map_err(|error| format!("the ZIP cannot be read: {error}"))?;

        if content.len() as u64 > budget.unpacked_left {
            return Err(ZIP_TOO_LARGE.to_string());
        }

        budget.unpacked_left -= content.len() as u64;
        files.insert(name, content);
    }

    Ok(files)
}

/// The parts of `files` that hold an Office document's metadata, when the ZIP is one.
fn metadata_parts(files: &BTreeMap<String, Vec<u8>>) -> Vec<&'static str> {
    let mut parts = Vec::new();

    if files.contains_key("[Content_Types].xml") {
        parts.extend(OOXML_METADATA);
    }

    if files.contains_key("mimetype") {
        parts.push(ODF_METADATA);
    }

    parts
}

fn compare_zips(expected: &[u8], actual: &[u8], depth: usize, budget: &mut Budget) -> Result<Vec<String>, String> {
    if depth > MAX_ZIP_DEPTH {
        return Err(ZIP_TOO_DEEP.to_string());
    }

    let (mut expected, mut actual) = (zip_files(expected, budget)?, zip_files(actual, budget)?);
    let mut differences: Vec<String> = Vec::new();

    for name in metadata_parts(&expected).into_iter().chain(metadata_parts(&actual)) {
        expected.remove(name);
        actual.remove(name);
    }

    differences.extend(expected.keys().filter(|name| !actual.contains_key(*name)).map(|name| format!("missing from the ZIP: {name}")));
    differences.extend(actual.keys().filter(|name| !expected.contains_key(*name)).map(|name| format!("not expected in the ZIP: {name}")));

    for (name, expected_content) in &expected {
        let Some(actual_content) = actual.get(name) else { continue };

        match compare_at(expected_content, actual_content, depth + 1, budget) {
            Ok(inner) => differences.extend(inner.into_iter().map(|difference| format!("file {name}: {difference}"))),
            Err(reason) if [ZIP_TOO_LARGE, ZIP_TOO_DEEP, PDF_TOO_LARGE, XOBJECTS_TOO_LARGE].contains(&reason.as_str()) => return Err(reason),
            Err(reason) => return Err(format!("file {name}: {reason}")),
        }
    }

    Ok(differences)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use image::{Rgba, RgbaImage};
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, EncryptionState, EncryptionVersion, Permissions, Stream};
    use zip::write::SimpleFileOptions;

    use super::*;

    /// `super::compare` made in this process, and through the child process the server makes it in
    /// (`compare_process`), which must give the same: every test of the comparison is one of the
    /// child too.
    fn compare(expected: &[u8], actual: &[u8]) -> Comparison {
        let here = super::compare(expected, actual);
        assert_eq!(crate::compare_process::compare_bytes(expected, actual, "file", false), here, "in a child process");

        here
    }

    /// `super::compare_download`, here and through the child process, as `compare`.
    fn compare_download(expected: &[u8], actual: &[u8], actual_name: &str, masked: bool) -> Comparison {
        let here = super::compare_download(expected, actual, actual_name, masked);
        assert_eq!(crate::compare_process::compare_bytes(expected, actual, actual_name, masked), here, "in a child process");

        here
    }

    /// A PDF with one page per text, each page showing its text, and `title` in its metadata.
    fn pdf(pages: &[&str], title: &str) -> Vec<u8> {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" });
        let resources_id = document.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id } });
        let mut kids: Vec<Object> = Vec::new();

        for text in pages {
            let content = Content {
                operations: vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 12.into()]),
                    Operation::new("Td", vec![72.into(), 720.into()]),
                    Operation::new("Tj", vec![Object::string_literal(*text)]),
                    Operation::new("ET", vec![]),
                ],
            };
            let content_id = document.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            let page_id = document.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "Contents" => content_id });
            kids.push(page_id.into());
        }

        let count = kids.len() as i64;
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count, "Resources" => resources_id, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()] }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        let info_id = document.add_object(dictionary! { "Title" => Object::string_literal(title) });
        document.trailer.set("Root", catalog_id);
        document.trailer.set("Info", info_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// A one-page PDF showing `text` and drawing, by name, each XObject `drawn` adds to the document.
    fn pdf_drawing(text: &str, drawn: impl FnOnce(&mut Document) -> Vec<(&'static str, ObjectId)>) -> Vec<u8> {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" });
        let mut operations = vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new("Tj", vec![Object::string_literal(text)]),
            Operation::new("ET", vec![]),
        ];
        let mut xobjects = Dictionary::new();

        for (name, id) in drawn(&mut document) {
            xobjects.set(name, id);
            operations.push(Operation::new("Do", vec![Object::Name(name.as_bytes().to_vec())]));
        }

        let resources_id = document.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id }, "XObject" => xobjects });
        let content_id = document.add_object(Stream::new(dictionary! {}, Content { operations }.encode().unwrap()));
        let page_id = document.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "Contents" => content_id, "Resources" => resources_id });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()] }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// A PDF of `pages` pages that all inherit one `/Resources`: `fonts` fonts, each with three
    /// `/Differences` entries and `cmap` as its `ToUnicode` CMap, and two images.
    fn pdf_sharing(pages: usize, fonts: usize, cmap: Stream) -> Vec<u8> {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let cmap_id = document.add_object(cmap);
        let mut font_names = Dictionary::new();

        for index in 1..=fonts {
            let differences = vec![1.into(), Object::Name(b"a".to_vec()), Object::Name(b"b".to_vec())];
            let font_id = document.add_object(dictionary! {
                "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier", "ToUnicode" => cmap_id,
                "Encoding" => dictionary! { "Type" => "Encoding", "Differences" => differences },
            });
            font_names.set(format!("F{index}"), font_id);
        }

        let (first, second) = (image(&mut document, 10), image(&mut document, 200));
        let resources_id = document.add_object(dictionary! { "Font" => font_names, "XObject" => dictionary! { "Im1" => first, "Im2" => second } });
        let content = Content { operations: vec![Operation::new("BT", vec![]), Operation::new("Tf", vec!["F1".into(), 12.into()]), Operation::new("Tj", vec![Object::string_literal("Total")]), Operation::new("ET", vec![])] };
        let content_id = document.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let kids: Vec<Object> = (0..pages).map(|_| document.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "Contents" => content_id }).into()).collect();
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => pages as i64, "Resources" => resources_id, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()] }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// A `ToUnicode` CMap of `length` bytes, stored as they are (a comment: lopdf cannot parse it,
    /// and reads the font by its `/Encoding`).
    fn cmap(length: usize) -> Stream {
        Stream::new(dictionary! {}, (0..length).map(|index| if index == 0 { b'%' } else { b'x' }).collect())
    }

    /// A `ToUnicode` CMap that fails to decode after its first filter inflated it: its second
    /// filter is one lopdf does not know.
    fn failing_cmap() -> Stream {
        let mut failing = cmap(1000);
        failing.compress().unwrap();
        failing.dict.set("Filter", vec![Object::Name(b"FlateDecode".to_vec()), Object::Name(b"Unknown".to_vec())]);
        failing
    }

    /// An image XObject of one grey pixel.
    fn image(document: &mut Document, grey: u8) -> ObjectId {
        document.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 },
            vec![grey],
        ))
    }

    /// A form XObject that shows `text`, and draws the XObjects `inner` names.
    fn form(document: &mut Document, text: &str, inner: Dictionary) -> ObjectId {
        let content = Content { operations: vec![Operation::new("BT", vec![]), Operation::new("Tj", vec![Object::string_literal(text)]), Operation::new("ET", vec![])] };

        document.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()], "Resources" => dictionary! { "XObject" => inner } },
            content.encode().unwrap(),
        ))
    }

    fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let image = RgbaImage::from_fn(width, height, |x, y| Rgba(pixel(x, y)));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));

        for (name, content) in files {
            writer.start_file(*name, SimpleFileOptions::default()).unwrap();
            writer.write_all(content).unwrap();
        }

        writer.finish().unwrap().into_inner()
    }

    fn differs(differences: &[&str]) -> Comparison {
        Comparison { outcome: Outcome::Differs, differences: differences.iter().map(|text| text.to_string()).collect() }
    }

    #[test]
    fn the_same_pdf_matches_whatever_its_metadata_says() {
        let invoice = pdf(&["Invoice 2026/12/001", "Total 120.00 PLN"], "Generated at 10:00");
        let again = pdf(&["Invoice   2026/12/001", "Total 120.00 PLN"], "Generated at 10:05");

        assert_ne!(invoice, again);
        assert_eq!(compare(&invoice, &again), Comparison { outcome: Outcome::Matches, differences: Vec::new() });
    }

    /// PDFs as a browser prints them (Chromium's "Print to PDF" of one invoice page, twice, and once
    /// with another total): subset fonts, as real exports have, not the plain font `pdf` writes.
    const PRINTED: &[u8] = include_bytes!("../tests/fixtures/expected-result/invoice-printed.pdf");
    const PRINTED_AGAIN: &[u8] = include_bytes!("../tests/fixtures/expected-result/invoice-printed-again.pdf");
    const PRINTED_OTHER_TOTAL: &[u8] = include_bytes!("../tests/fixtures/expected-result/invoice-printed-other-total.pdf");

    #[test]
    fn a_pdf_a_browser_printed_is_read_by_its_text_so_a_reprint_matches_and_another_total_differs() {
        let pages = pdf_pages(PRINTED, &mut Budget::new()).unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].text.contains("Faktura 2026/12/001") && pages[0].text.contains("120,00"), "{pages:?}");

        assert_ne!(PRINTED, PRINTED_AGAIN, "printed twice, the bytes differ (the dates in it)");
        assert_eq!(compare(PRINTED, PRINTED_AGAIN).outcome, Outcome::Matches);
        let other = compare(PRINTED, PRINTED_OTHER_TOTAL);
        assert_eq!(other.outcome, Outcome::Differs);
        assert!(other.differences[0].starts_with("page 1: the text differs (expected “") && other.differences[0].contains("120,00") && other.differences[0].contains("130,00"), "{:?}", other.differences);
    }

    #[test]
    fn a_pdf_with_another_number_of_pages_differs_and_its_common_pages_are_still_compared() {
        let expected = pdf(&["Invoice", "Lines", "Total 120.00 PLN"], "x");
        let actual = pdf(&["Invoice", "Total 99.00 PLN"], "x");

        assert_eq!(compare(&expected, &actual), differs(&["pages: 2 instead of 3", "page 2: the text differs (expected “Lines”, got “Total 99.00 PLN”)"]));
    }

    #[test]
    fn a_page_whose_text_differs_is_named_with_an_excerpt_from_a_little_before_the_difference() {
        let lead = "Seller: Example Sp. z o.o., ul. Dluga 1, 00-001 Warszawa; Buyer: Acme";
        let expected = pdf(&[&format!("{lead} total 120.00")], "x");
        let actual = pdf(&[&format!("{lead} total 130.00")], "x");
        let comparison = compare(&expected, &actual);

        assert_eq!(comparison.outcome, Outcome::Differs);
        let difference = &comparison.differences[0];
        assert!(difference.starts_with("page 1: the text differs (expected “…"), "{difference}");
        assert!(difference.contains("total 120.00”, got “…") && difference.ends_with("total 130.00”)"), "{difference}");
    }

    #[test]
    fn what_a_page_draws_besides_its_text_is_compared_by_content_whatever_its_name() {
        let logo = |grey: u8, name: &'static str| pdf_drawing("Invoice 1", move |document| vec![(name, image(document, grey))]);

        // The same image under another name matches; another image on the same text differs.
        assert_eq!(compare(&logo(10, "Im1"), &logo(10, "X7")).outcome, Outcome::Matches);
        assert_eq!(compare(&logo(10, "Im1"), &logo(200, "Im1")), differs(&["page 1: the images or forms it draws differ"]));

        // A form is compared by what it shows, and by what the forms and images inside it draw.
        let stamped = |text: &'static str| pdf_drawing("Invoice 1", move |document| vec![("Fm1", form(document, text, Dictionary::new()))]);
        assert_eq!(compare(&stamped("PAID"), &stamped("PAID")).outcome, Outcome::Matches);
        assert_eq!(compare(&stamped("PAID"), &stamped("DUE")), differs(&["page 1: the images or forms it draws differ"]));
        let nested = |grey: u8| {
            pdf_drawing("Invoice 1", move |document| {
                let inner = image(document, grey);
                vec![("Fm1", form(document, "Logo", dictionary! { "Im1" => inner }))]
            })
        };
        assert_eq!(compare(&nested(10), &nested(10)).outcome, Outcome::Matches);
        assert_eq!(compare(&nested(10), &nested(200)), differs(&["page 1: the images or forms it draws differ"]));

        // An image is compared decoded: the same pixels stored compressed still match.
        let square = |compressed: bool| {
            pdf_drawing("Invoice 1", move |document| {
                let mut stream = Stream::new(
                    dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 32, "Height" => 32, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 },
                    vec![10; 32 * 32],
                );

                if compressed {
                    stream.compress().unwrap();
                    assert_eq!(stream.dict.get(b"Filter").and_then(Object::as_name).ok(), Some(&b"FlateDecode"[..]));
                }

                vec![("Im1", document.add_object(stream))]
            })
        };
        assert_eq!(compare(&square(false), &square(true)).outcome, Outcome::Matches);
    }

    #[test]
    fn the_images_and_forms_of_pdfs_decode_within_their_own_budget_not_the_pages() {
        let logo = |grey: u8| pdf_drawing("Invoice 1", move |document| vec![("Im1", image(document, grey))]);

        // One byte each: two bytes are enough, and the pages' budget is not touched.
        let mut enough = Budget { xobjects_left: 2, ..Budget::new() };
        assert_eq!(compare_at(&logo(10), &logo(11), 1, &mut enough), Ok(vec!["page 1: the images or forms it draws differ".to_string()]));
        assert_eq!((enough.xobjects_left, enough.decoded_left < MAX_DECODED_PDF_BYTES), (0, true));
        let mut short = Budget { xobjects_left: 1, ..Budget::new() };
        assert_eq!(compare_at(&logo(10), &logo(11), 1, &mut short), Err(XOBJECTS_TOO_LARGE.to_string()));
    }

    #[test]
    fn the_pages_of_pdfs_decode_within_one_budget_for_the_comparison_a_shared_content_charged_for_each_page() {
        let three = pdf(&["Total 120.00 PLN"; 3], "x");
        let page = {
            let mut budget = Budget::new();
            pdf_pages(&pdf(&["Total 120.00 PLN"], "x"), &mut budget).unwrap();
            MAX_DECODED_PDF_BYTES - budget.decoded_left
        };

        let mut enough = Budget { decoded_left: 3 * page, ..Budget::new() };
        assert_eq!(pdf_pages(&three, &mut enough).map(|pages| pages.len()), Ok(3));
        assert_eq!(enough.decoded_left, 0);
        let mut short = Budget { decoded_left: 2 * page + page / 2, ..Budget::new() };
        assert_eq!(pdf_pages(&three, &mut short), Err(PDF_TOO_LARGE.to_string()));

        // Inside a ZIP the reason is said as it is, not as a file of the ZIP's.
        let mut budget = Budget { decoded_left: page, ..Budget::new() };
        let zipped = |text: &str| zip_of(&[("invoice.pdf", &pdf(&[text], "x"))]);
        assert_eq!(compare_at(&zipped("Total 120.00 PLN"), &zipped("Total 130.00 PLN"), 1, &mut budget), Err(PDF_TOO_LARGE.to_string()));
    }

    #[test]
    fn what_the_pages_of_pdfs_name_is_counted_for_each_page_within_one_budget_for_the_comparison() {
        // Each page names the two images, and the font with its three `/Differences` entries: again
        // for each of the three pages that share them.
        let shared = pdf_sharing(3, 1, cmap(10));
        let mut enough = Budget { named_left: 6, font_entries_left: 12, ..Budget::new() };
        assert_eq!(pdf_pages(&shared, &mut enough).map(|pages| pages.len()), Ok(3));
        assert_eq!((enough.named_left, enough.font_entries_left), (0, 0));
        let mut short = Budget { named_left: 5, ..Budget::new() };
        assert_eq!(pdf_pages(&shared, &mut short), Err(PDF_NAMES_TOO_MANY.to_string()));
        let mut short = Budget { font_entries_left: 11, ..Budget::new() };
        assert_eq!(pdf_pages(&shared, &mut short), Err(FONT_ENTRIES_TOO_MANY.to_string()));
        // One budget for both files: 6 and 8 images.
        assert_eq!(compare_at(&shared, &pdf_sharing(4, 1, cmap(10)), 1, &mut Budget { named_left: 13, ..Budget::new() }), Err(PDF_NAMES_TOO_MANY.to_string()));
    }

    #[test]
    fn the_cmap_of_a_font_is_charged_to_the_pages_budget_for_each_page_that_names_it() {
        let used = |cmap: Stream| {
            let mut budget = Budget::new();
            pdf_pages(&pdf_sharing(3, 1, cmap), &mut budget).unwrap();
            MAX_DECODED_PDF_BYTES - budget.decoded_left
        };
        assert_eq!(used(cmap(1000)) - used(cmap(0)), 3 * 1000);
        let mut short = Budget { decoded_left: used(cmap(1000)) - 1, ..Budget::new() };
        assert_eq!(pdf_pages(&pdf_sharing(3, 1, cmap(1000)), &mut short), Err(PDF_TOO_LARGE.to_string()));

        // A CMap that fails to decode after it was inflated is charged the limit, once for the file
        // however many pages and fonts name it (TEAM-102).
        assert_eq!(used(failing_cmap()) - used(cmap(0)), MAX_PDF_STREAM_BYTES as u64);
        let mut budget = Budget::new();
        pdf_pages(&pdf_sharing(3, 2, failing_cmap()), &mut budget).unwrap();
        assert_eq!(MAX_DECODED_PDF_BYTES - budget.decoded_left, used(failing_cmap()));

        // One that decodes past the limit fails the page, before a second font shares it.
        let mut bomb = Stream::new(dictionary! {}, vec![0; MAX_PDF_STREAM_BYTES + 1]);
        bomb.compress().unwrap();
        let mut budget = Budget::new();
        let failed = pdf_pages(&pdf_sharing(1, 2, bomb), &mut budget).unwrap_err();
        assert!(failed.starts_with("page 1 of the PDF cannot be read: "), "{failed}");
        assert_eq!(MAX_PDF_FONT_ENTRIES - budget.font_entries_left, 2 + 3, "the fonts, and the first font's /Differences only");
    }

    #[test]
    fn a_pdf_whose_font_cmap_fails_to_decode_is_read_by_the_font_encoding_on_every_page_within_the_budget() {
        // Charged the limit for each page, 40 pages of both files were past the 500 MB (TEAM-102).
        // The second file is saved again with an object no page names: other bytes, so both are read.
        let forty = pdf_sharing(40, 1, failing_cmap());
        let resaved = {
            let mut document = Document::load_mem(&forty).unwrap();
            document.add_object(Object::Null);
            let mut bytes = Vec::new();
            document.save_to(&mut bytes).unwrap();
            bytes
        };
        assert_ne!(forty, resaved);
        let mut budget = Budget::new();
        assert_eq!(compare_at(&forty, &resaved, 1, &mut budget), Ok(Vec::new()));
        assert!(MAX_DECODED_PDF_BYTES - budget.decoded_left >= 2 * MAX_PDF_STREAM_BYTES as u64, "both files were read");

        // Hidden from lopdf, the font is read as lopdf reads it with the CMap in place: by `/Encoding`.
        let pages = pdf_pages(&forty, &mut Budget::new()).unwrap();
        let in_place = Document::load_mem(&forty).unwrap();
        for (number, page) in (1..).zip(&pages) {
            assert_eq!(page.text, collapsed(&in_place.extract_text(&[number]).unwrap()), "page {number}");
        }
        assert_eq!(pages[0].text, "Total");

        // A failed CMap the pages also draw as an XObject is drawn by its digest on every page.
        let mut drawing = Document::load_mem(&pdf_sharing(3, 1, failing_cmap())).unwrap();
        let font = drawing.objects.values().find_map(|object| object.as_dict().ok().filter(|dict| dict.has(b"ToUnicode"))).unwrap();
        let cmap_id = font.get(b"ToUnicode").and_then(Object::as_reference).unwrap();
        let resources = drawing.objects.values_mut().find_map(|object| object.as_dict_mut().ok().filter(|dict| dict.has(b"XObject"))).unwrap();
        resources.get_mut(b"XObject").and_then(Object::as_dict_mut).unwrap().set("Cm", cmap_id);
        let mut bytes = Vec::new();
        drawing.save_to(&mut bytes).unwrap();
        let pages = pdf_pages(&bytes, &mut Budget::new()).unwrap();
        assert!(pages.iter().all(|page| page.drawn.len() == 3), "{:?}", pages.iter().map(|page| page.drawn.len()).collect::<Vec<_>>());
    }

    #[test]
    fn only_the_failed_cmaps_a_page_names_are_hidden_as_its_text_is_read() {
        let document = Document::load_mem(&pdf_sharing(1, 2, failing_cmap())).unwrap();
        let page_id = document.get_pages()[&1];
        let font = document.objects.values().find_map(|object| object.as_dict().ok().filter(|dict| dict.has(b"ToUnicode"))).unwrap();
        let cmap_id = font.get(b"ToUnicode").and_then(Object::as_reference).unwrap();
        // A CMap that failed for the fonts of an earlier page this one does not name: hidden for
        // every page, it cost each page as many steps as the file had failed CMaps.
        let elsewhere = (999_999, 0);
        let mut failed = BTreeSet::from([elsewhere]);
        let mut budget = Budget::new();

        let charge = |failed: &mut BTreeSet<ObjectId>, budget: &mut Budget| charge_fonts(&document, page_id, &page_resources(&document, page_id), |error| error.to_string(), failed, budget);
        assert_eq!(charge(&mut failed, &mut budget), Ok(BTreeSet::from([cmap_id])));
        assert_eq!(failed, BTreeSet::from([elsewhere, cmap_id]));
        assert_eq!(MAX_DECODED_PDF_BYTES - budget.decoded_left, MAX_PDF_STREAM_BYTES as u64, "decoded once for the two fonts");

        // Already failed: hidden again for the next page that names it, not decoded again.
        let left = budget.decoded_left;
        assert_eq!(charge(&mut failed, &mut budget), Ok(BTreeSet::from([cmap_id])));
        assert_eq!(budget.decoded_left, left);
    }

    #[test]
    fn objects_hidden_for_a_reading_are_put_back_after_it_whatever_it_returned() {
        let mut document = Document::load_mem(&pdf(&["Total"], "x")).unwrap();
        let font_id = document.objects.iter().find(|(_, object)| object.as_dict().is_ok_and(|dict| dict.has_type(b"Font"))).map(|(id, _)| *id).unwrap();
        let before = document.objects.clone();
        let hidden = BTreeSet::from([font_id, (999_999, 0)]);

        let failed: Result<(), &str> = with_hidden(&mut document, &hidden, |document| {
            assert_eq!(document.get_object(font_id).ok(), Some(&Object::Null));
            assert!(document.get_object((999_999, 0)).is_err(), "an object the file does not have is not made");
            Err("failed")
        });
        assert_eq!(failed, Err("failed"));
        assert_eq!(document.objects, before);
    }

    #[test]
    fn an_office_document_is_compared_without_the_part_that_holds_the_time_it_was_saved() {
        let core = |at: &str| format!("<cp:coreProperties><dcterms:modified>{at}</dcterms:modified></cp:coreProperties>");
        let xlsx = |at: &str, cell: &[u8]| {
            zip_of(&[("[Content_Types].xml", b"<Types/>"), ("docProps/core.xml", core(at).as_bytes()), ("docProps/app.xml", format!("<TotalTime>{}</TotalTime>", at.len()).as_bytes()), ("xl/worksheets/sheet1.xml", cell)])
        };
        assert_eq!(compare(&xlsx("2026-12-09T10:00:00Z", b"<v>120</v>"), &xlsx("2026-12-09T10:05:00Z!", b"<v>120</v>")).outcome, Outcome::Matches);
        assert_eq!(compare(&xlsx("2026-12-09T10:00:00Z", b"<v>120</v>"), &xlsx("2026-12-09T10:05:00Z", b"<v>130</v>")), differs(&["file xl/worksheets/sheet1.xml: the content differs (10 bytes instead of 10)"]));

        let ods = |at: &str| zip_of(&[("mimetype", b"application/vnd.oasis.opendocument.spreadsheet"), ("meta.xml", format!("<meta:creation-date>{at}</meta:creation-date>").as_bytes()), ("content.xml", b"<table/>")]);
        assert_eq!(compare(&ods("2026-12-09T10:00:00"), &ods("2026-12-09T10:05:00")).outcome, Outcome::Matches);

        // In a ZIP that is no Office document, those names are files like any other.
        let plain = |at: &str| zip_of(&[("meta.xml", at.as_bytes()), ("docProps/core.xml", at.as_bytes())]);
        assert_eq!(
            compare(&plain("10:00"), &plain("10:05")),
            differs(&["file docProps/core.xml: the content differs (5 bytes instead of 5)", "file meta.xml: the content differs (5 bytes instead of 5)"])
        );
    }

    #[test]
    fn images_of_another_size_differ_by_their_size() {
        assert_eq!(compare(&png(4, 3, |_, _| [0, 0, 0, 255]), &png(3, 4, |_, _| [0, 0, 0, 255])), differs(&["size 3x4 instead of 4x3"]));
    }

    #[test]
    fn a_pixel_differs_only_past_the_tolerance_of_a_channel() {
        let expected = png(10, 10, |_, _| [100, 100, 100, 255]);
        // Within the tolerance everywhere: a re-encoded image still matches.
        let near = png(10, 10, |_, _| [100 + PIXEL_TOLERANCE, 100 - PIXEL_TOLERANCE, 100, 255]);
        // Two pixels with one channel one step past it.
        let off = png(10, 10, |x, y| if y == 0 && x < 2 { [100, 100, 100 + PIXEL_TOLERANCE + 1, 255] } else { [100, 100, 100, 255] });

        assert_eq!(compare(&expected, &near).outcome, Outcome::Matches);
        assert_eq!(compare(&expected, &off), differs(&["2 pixels differ (2.00%)"]));
    }

    #[test]
    fn a_zip_names_its_missing_and_extra_files_and_compares_a_pdf_inside_it_as_a_pdf() {
        let expected = zip_of(&[("invoice.pdf", &pdf(&["Total 120.00"], "a")), ("lines.csv", b"a;b\n"), ("readme.txt", b"hello")]);
        let actual = zip_of(&[("invoice.pdf", &pdf(&["Total 130.00"], "b")), ("readme.txt", b"hello"), ("extra.txt", b"x")]);

        assert_eq!(
            compare(&expected, &actual),
            differs(&["missing from the ZIP: lines.csv", "not expected in the ZIP: extra.txt", "file invoice.pdf: page 1: the text differs (expected “Total 120.00”, got “Total 130.00”)"])
        );
        // A ZIP inside a ZIP is opened too.
        let nested = |text: &[u8]| zip_of(&[("inner.zip", &zip_of(&[("a/b.txt", text)]))]);
        assert_eq!(compare(&nested(b"one"), &nested(b"two")), differs(&["file inner.zip: file a/b.txt: the content differs (3 bytes instead of 3)"]));
        assert_eq!(compare(&nested(b"one"), &nested(b"one")).outcome, Outcome::Matches);
    }

    #[test]
    fn other_files_are_compared_byte_for_byte_and_a_masked_text_download_says_so() {
        assert_eq!(compare(b"a;b\n1;2\n", b"a;b\n1;2\n").outcome, Outcome::Matches);
        assert_eq!(compare(b"a;b\n1;2\n", b"a;b\n1;3\n"), differs(&["the content differs (8 bytes instead of 8)"]));

        // e2e scanned the download for secrets, or left its mark in it: the masks may be the difference.
        let masked = compare_download(b"token=abcdef123456\n", b"token=<secret:TOKEN>\n", "001-export.csv", false);
        assert_eq!(masked.differences, ["the content differs (21 bytes instead of 19)", MAYBE_MASKED]);
        assert_eq!(compare_download(b"one", b"two", "002-export.txt", true).differences.last().map(String::as_str), Some(MAYBE_MASKED));
        // Not for a file e2e does not scan, nor for one it did not scan.
        assert_eq!(compare_download(b"one", b"two", "export.bin", true).differences.len(), 1);
        assert_eq!(compare_download(b"one", b"two", "export.txt", false).differences.len(), 1);
    }

    #[test]
    fn files_of_two_types_differ_by_their_type() {
        let invoice = pdf(&["Total"], "x");

        assert_eq!(compare(&invoice, &zip_of(&[("a.txt", b"a")])), differs(&["file type: ZIP instead of PDF"]));
        assert_eq!(compare(&invoice, b"plain text"), differs(&["file type: another format instead of PDF"]));
        assert_eq!(compare(b"plain text", &png(1, 1, |_, _| [0, 0, 0, 255])), differs(&["file type: PNG instead of another format"]));
    }

    #[test]
    fn what_cannot_be_read_or_is_past_a_limit_is_unreadable() {
        // Not a PDF after all.
        let broken = compare(b"%PDF-1.7 and nothing else", b"%PDF-1.7 nor here");
        assert_eq!(broken.outcome, Outcome::Unreadable);
        assert!(broken.differences[0].starts_with("the PDF cannot be read: "), "{:?}", broken.differences);

        // More files in a ZIP than are read.
        let many: Vec<(String, Vec<u8>)> = (0..=MAX_ZIP_ENTRIES).map(|index| (format!("{index}.txt"), Vec::new())).collect();
        let many: Vec<(&str, &[u8])> = many.iter().map(|(name, content)| (name.as_str(), content.as_slice())).collect();
        let too_many = zip_of(&many);
        assert_eq!(compare(&too_many, &zip_of(&[("a.txt", b"a")])), Comparison::unreadable("the ZIP holds more than 2000 files"));

        // ZIPs nested deeper than are opened.
        let deep = |text: &[u8]| (0..MAX_ZIP_DEPTH).fold(zip_of(&[("a.txt", text)]), |inner, _| zip_of(&[("inner.zip", &inner)]));
        assert_eq!(compare(&deep(b"one"), &deep(b"two")), Comparison::unreadable(ZIP_TOO_DEEP));

        // A ZIP that unpacks past what a comparison unpacks, read only that far.
        let mut budget = Budget { unpacked_left: 1000, ..Budget::new() };
        assert_eq!(zip_files(&zip_of(&[("big.txt", &[b'x'; 1001])]), &mut budget), Err(ZIP_TOO_LARGE.to_string()));
        let mut budget = Budget { unpacked_left: 1001, ..Budget::new() };
        assert_eq!(zip_files(&zip_of(&[("big.txt", &[b'x'; 1001])]), &mut budget).map(|files| files.len()), Ok(1));
        assert_eq!(budget.unpacked_left, 0);

        // An image larger than is decoded, told by its header alone: a PNG that says it is 10000x6000.
        let mut large = png(1, 1, |_, _| [0, 0, 0, 255]);
        large[16..20].copy_from_slice(&10_000u32.to_be_bytes());
        large[20..24].copy_from_slice(&6_000u32.to_be_bytes());
        let crc = crc32(&large[12..29]);
        large[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(compare(&large, &png(1, 1, |_, _| [0, 0, 0, 255])), Comparison::unreadable("the image has more than 50 megapixels"));

        // A PDF with more pages than are read.
        let pages = vec![""; MAX_PDF_PAGES + 1];
        assert_eq!(compare(&pdf(&pages, "x"), &pdf(&["a"], "x")), Comparison::unreadable("the PDF has more than 2000 pages"));

        // A PDF that opens only with a password.
        let mut document = Document::load_mem(&pdf(&["Total"], "x")).unwrap();
        document.trailer.set("ID", Object::Array(vec![Object::string_literal(b"0123456789abcdef".to_vec()), Object::string_literal(b"fedcba9876543210".to_vec())]));
        let version = EncryptionVersion::V2 { document: &document, owner_password: "owner", user_password: "user", key_length: 128, permissions: Permissions::all() };
        let state = EncryptionState::try_from(version).unwrap();
        document.encrypt(&state).unwrap();
        let mut encrypted = Vec::new();
        document.save_to(&mut encrypted).unwrap();
        assert_eq!(compare(&encrypted, &pdf(&["Total"], "x")), Comparison::unreadable(PDF_ENCRYPTED));
    }

    /// The CRC-32 of a PNG chunk (ISO 3309), over its type and data.
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;

        for byte in bytes {
            crc ^= u32::from(*byte);

            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }

        !crc
    }

    #[test]
    fn at_most_twenty_differences_are_kept_and_the_rest_counted() {
        let expected: Vec<(String, Vec<u8>)> = (0..25).map(|index| (format!("{index:02}.txt"), b"a".to_vec())).collect();
        let actual: Vec<(String, Vec<u8>)> = (0..25).map(|index| (format!("{index:02}.txt"), b"b".to_vec())).collect();
        let as_files = |files: &[(String, Vec<u8>)]| zip_of(&files.iter().map(|(name, content)| (name.as_str(), content.as_slice())).collect::<Vec<_>>());
        let comparison = compare(&as_files(&expected), &as_files(&actual));

        assert_eq!(comparison.differences.len(), MAX_DIFFERENCES);
        assert_eq!(comparison.differences[0], "file 00.txt: the content differs (1 bytes instead of 1)");
        assert_eq!(comparison.differences.last().map(String::as_str), Some("…and 6 more"));
    }
}
