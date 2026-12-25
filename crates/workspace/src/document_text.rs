//! The text in a file that people send: plain text, PDF, Word, PowerPoint and spreadsheets.

use std::io::{Cursor, Read as _};
use std::sync::LazyLock;

use calamine::{Data, DataType as _, Reader as _};
use regex::Regex;

use crate::sandbox::validate_utf8_text;

/// A part of an office file is never unpacked beyond this, whatever its header says.
const MAX_PART_BYTES: u64 = 32 * 1024 * 1024;

type Archive<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

/// The text of `bytes`, or why there is none, in words for the assistant.
pub fn text_of(bytes: &[u8]) -> Result<String, String> {
    if bytes.starts_with(b"%PDF-") {
        return pdf(bytes);
    }
    let old_office = bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]);
    if !old_office && !bytes.starts_with(b"PK\x03\x04") {
        return validate_utf8_text(bytes)
            .map(ToOwned::to_owned)
            .map_err(|e| e.to_string());
    }
    if let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) {
        if let Some(document) = part(&mut archive, "word/document.xml") {
            return Ok(words_of(&document));
        }
        let slides = numbered(&archive, "ppt/slides/slide");
        if !slides.is_empty() {
            return Ok(sections(
                "slide",
                slides
                    .iter()
                    .filter_map(|name| part(&mut archive, name).map(|xml| words_of(&xml))),
            ));
        }
    }
    spreadsheet(bytes).ok_or_else(|| {
        "this kind of file has no text that can be read here; put it in the workspace and open it with a program".to_owned()
    })
}

fn sections(kind: &str, texts: impl Iterator<Item = String>) -> String {
    let numbered = texts
        .enumerate()
        .map(|(i, text)| format!("--- {kind} {} ---\n{text}", i + 1));
    numbered.collect::<Vec<_>>().join("\n")
}

fn pdf(bytes: &[u8]) -> Result<String, String> {
    let pages = crate::pdf_rag::extract_pdf_pages(bytes)?;
    if pages.iter().all(|page| page.trim().is_empty()) {
        return Err(
            "this PDF holds only pictures of pages, without text. Ask the person for a photo of the page or what it says".to_owned(),
        );
    }
    Ok(sections("page", pages.into_iter()))
}

/// The parts `<prefix>1.xml`, `<prefix>2.xml` and so on, in that order.
fn numbered(archive: &Archive<'_>, prefix: &str) -> Vec<String> {
    let number = |name: &str| -> Option<u32> {
        name.strip_prefix(prefix)?
            .strip_suffix(".xml")?
            .parse()
            .ok()
    };
    let mut names: Vec<String> = archive
        .file_names()
        .filter_map(|name| name.ok().map(|name| name.into_owned()))
        .filter(|name| number(name).is_some())
        .collect();
    names.sort_by_key(|name| number(name));
    names
}

fn part(archive: &mut Archive<'_>, name: &str) -> Option<String> {
    let mut xml = String::new();
    let file = archive.by_name(name).ok()?;
    file.take(MAX_PART_BYTES).read_to_string(&mut xml).ok()?;
    Some(xml)
}

/// The words in the XML of Word and PowerPoint: a line for each paragraph, `|` between cells.
fn words_of(xml: &str) -> String {
    static BREAK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"</w:p>|</a:p>|<w:br[^>]*>|<a:br[^>]*>").expect("regex"));
    static CELL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:</w:p>|</a:p>\s*</a:txBody>)\s*(?:</w:tc>|<a:tcPr[^>]*>|</a:tc>)")
            .expect("regex")
    });
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("regex"));
    let text = CELL.replace_all(xml, " | ");
    let text = BREAK.replace_all(&text, "\n");
    let text = TAG.replace_all(&text, "");
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines.collect::<Vec<_>>().join("\n")
}

fn spreadsheet(bytes: &[u8]) -> Option<String> {
    let mut book = calamine::open_workbook_auto_from_rs(Cursor::new(bytes)).ok()?;
    let mut out = String::new();
    for name in book.sheet_names() {
        let Ok(sheet) = book.worksheet_range(&name) else {
            continue;
        };
        out.push_str(&format!("--- sheet {name} ---\n"));
        for row in sheet.rows() {
            let cells: Vec<String> = row.iter().map(cell).collect();
            if cells.iter().any(|cell| !cell.is_empty()) {
                out.push_str(cells.join(" | ").trim_end_matches([' ', '|']));
                out.push('\n');
            }
        }
    }
    Some(out)
}

/// A date is stored as a number of days; people mean the date.
fn cell(data: &Data) -> String {
    let date = data.is_datetime().then(|| data.as_datetime()).flatten();
    date.map_or_else(
        || data.to_string(),
        |at| at.to_string().trim_end_matches(" 00:00:00").to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn office_file(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut file = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, xml) in parts {
            file.start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("start");
            file.write_all(xml.as_bytes()).expect("write");
        }
        file.finish().expect("finish").into_inner()
    }

    #[test]
    fn word_and_powerpoint_give_lines_and_cells() {
        let word = office_file(&[(
            "word/document.xml",
            "<w:p><w:r><w:t>Iuran &amp; kas</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:t>Wati</w:t></w:p></w:tc><w:tc><w:p><w:t>20.000</w:t></w:p></w:tc></w:tr></w:tbl><w:p><w:t>Selesai</w:t></w:p>",
        )]);
        let text = text_of(&word).expect("word");
        assert!(text.starts_with("Iuran & kas\nWati | 20.000 |"), "{text}");
        assert!(text.ends_with("Selesai"), "{text}");
        let slides = office_file(&[
            ("ppt/slides/slide10.xml", "<a:p><a:t>Sepuluh</a:t></a:p>"),
            ("ppt/slides/slide2.xml", "<a:p><a:t>Dua</a:t></a:p>"),
        ]);
        let text = text_of(&slides).expect("slides");
        assert_eq!(text, "--- slide 1 ---\nDua\n--- slide 2 ---\nSepuluh");
    }

    #[test]
    fn a_spreadsheet_gives_rows_and_real_dates() {
        let book = office_file(&[
            (
                "[Content_Types].xml",
                "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>",
            ),
            (
                "_rels/.rels",
                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>",
            ),
            (
                "xl/workbook.xml",
                "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets><sheet name=\"Kas\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>",
            ),
            (
                "xl/_rels/workbook.xml.rels",
                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>",
            ),
            (
                "xl/styles.xml",
                "<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><cellXfs count=\"2\"><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/></cellXfs></styleSheet>",
            ),
            (
                "xl/worksheets/sheet1.xml",
                "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>Setor</t></is></c><c r=\"B1\" s=\"1\"><v>46380</v></c><c r=\"C1\"><v>50000</v></c></row></sheetData></worksheet>",
            ),
        ]);
        let text = text_of(&book).expect("spreadsheet");
        assert_eq!(text, "--- sheet Kas ---\nSetor | 2026-12-24 | 50000\n");
    }

    #[test]
    fn a_file_without_text_says_what_to_do() {
        assert_eq!(text_of(b"halo").as_deref(), Ok("halo"));
        let photos = office_file(&[("liburan.jpg", "x")]);
        assert!(text_of(&photos).expect_err("no text").contains("workspace"));
    }
}
