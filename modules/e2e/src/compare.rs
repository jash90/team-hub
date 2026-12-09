//! The expected result of a scenario (TEAM-89, `docs/e2e-jobs.md` → "Expected result"): the file
//! the app offered for download in a scenario's run, compared by content with the expected file the
//! scenario names. Pure: bytes in, an outcome and what differs out.
//!
//! The type is told by the first bytes of each file (`%PDF-`, `PK\x03\x04`, an image's signature),
//! never by its name, and files of two types differ by that alone:
//!
//! - PDF: the number of pages, and the text of each page, whitespace collapsed; metadata (dates,
//!   producer, ids) is ignored. An encrypted PDF that does not open with an empty password, or one
//!   that does not parse, cannot be compared.
//! - image (PNG, JPEG, GIF, WebP): the size, and then each pixel: one differs when any of its RGBA
//!   channels differs by more than `PIXEL_TOLERANCE`, so a re-encoded image still matches.
//! - ZIP: the names of its files, and the content of each file both have, compared by its own type.
//! - anything else: byte for byte.
//!
//! Every reading is bounded (`MAX_PDF_PAGES`, `MAX_IMAGE_PIXELS`, `MAX_ZIP_ENTRIES`, `MAX_ZIP_DEPTH`,
//! `MAX_UNPACKED_BYTES`), so a file built to exhaust memory is `Unreadable`, never a crash. At most
//! `MAX_DIFFERENCES` differences are kept.
//!
//! The texts are English, as everything the server says; the interface puts them into Polish
//! (`web/src/i18n/server.pl.ts`).

use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use image::ImageFormat;

/// The most pages of a PDF that are compared.
pub const MAX_PDF_PAGES: usize = 2000;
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

/// What a comparison may still unpack from ZIPs.
struct Budget {
    unpacked_left: u64,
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
    let mut budget = Budget { unpacked_left: MAX_UNPACKED_BYTES };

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
        Kind::Pdf => compare_pdfs(expected, actual),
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

/// The text of each page of a PDF, in order, whitespace collapsed.
fn pdf_pages(bytes: &[u8]) -> Result<Vec<String>, String> {
    let mut document = lopdf::Document::load_mem(bytes).map_err(|error| format!("the PDF cannot be read: {error}"))?;

    // A PDF that is only "protected" (an owner password) opens with an empty user password.
    if document.is_encrypted() && document.decrypt("").is_err() {
        return Err(PDF_ENCRYPTED.to_string());
    }

    let pages = document.get_pages();

    if pages.len() > MAX_PDF_PAGES {
        return Err(format!("the PDF has more than {MAX_PDF_PAGES} pages"));
    }

    pages
        .keys()
        .map(|number| document.extract_text(&[*number]).map(|text| collapsed(&text)).map_err(|error| format!("page {number} of the PDF cannot be read: {error}")))
        .collect()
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

fn compare_pdfs(expected: &[u8], actual: &[u8]) -> Result<Vec<String>, String> {
    let (expected, actual) = (pdf_pages(expected)?, pdf_pages(actual)?);
    let mut differences = Vec::new();

    if expected.len() != actual.len() {
        differences.push(format!("pages: {} instead of {}", actual.len(), expected.len()));
    }

    // The pages both have are compared still, so a page added at the end shows as only that.
    for (index, (expected_text, actual_text)) in expected.iter().zip(&actual).enumerate() {
        if expected_text != actual_text {
            let (was, is) = excerpts(expected_text, actual_text);

            differences.push(format!("page {}: the text differs (expected “{was}”, got “{is}”)", index + 1));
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

fn compare_zips(expected: &[u8], actual: &[u8], depth: usize, budget: &mut Budget) -> Result<Vec<String>, String> {
    if depth > MAX_ZIP_DEPTH {
        return Err(ZIP_TOO_DEEP.to_string());
    }

    let (expected, actual) = (zip_files(expected, budget)?, zip_files(actual, budget)?);
    let mut differences: Vec<String> = Vec::new();

    differences.extend(expected.keys().filter(|name| !actual.contains_key(*name)).map(|name| format!("missing from the ZIP: {name}")));
    differences.extend(actual.keys().filter(|name| !expected.contains_key(*name)).map(|name| format!("not expected in the ZIP: {name}")));

    for (name, expected_content) in &expected {
        let Some(actual_content) = actual.get(name) else { continue };

        match compare_at(expected_content, actual_content, depth + 1, budget) {
            Ok(inner) => differences.extend(inner.into_iter().map(|difference| format!("file {name}: {difference}"))),
            Err(reason) if reason == ZIP_TOO_LARGE || reason == ZIP_TOO_DEEP => return Err(reason),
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
    use lopdf::{dictionary, Document, Object, Stream};
    use zip::write::SimpleFileOptions;

    use super::*;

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
        let pages = pdf_pages(PRINTED).unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].contains("Faktura 2026/12/001") && pages[0].contains("120,00"), "{pages:?}");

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
        let mut budget = Budget { unpacked_left: 1000 };
        assert_eq!(zip_files(&zip_of(&[("big.txt", &[b'x'; 1001])]), &mut budget), Err(ZIP_TOO_LARGE.to_string()));
        let mut budget = Budget { unpacked_left: 1001 };
        assert_eq!(zip_files(&zip_of(&[("big.txt", &[b'x'; 1001])]), &mut budget).map(|files| files.len()), Ok(1));
        assert_eq!(budget.unpacked_left, 0);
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
