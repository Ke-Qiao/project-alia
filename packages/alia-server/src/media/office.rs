//! A bounded, non-extracting parser for the two supported text packages.
//! Never expand external references or treat document text as user input.
use anyhow::{Result, ensure};
use quick_xml::{Reader, events::Event};
use std::{
    collections::HashSet,
    io::{Cursor, Read},
};

pub(crate) const DOCX: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
pub(crate) const ODT: &str = "application/vnd.oasis.opendocument.text";
pub(crate) fn supported(mime: &str) -> bool {
    matches!(mime, DOCX | ODT)
}

fn check_xml(xml: &[u8], expected: &str, child: &str) -> Result<()> {
    let mut reader = Reader::from_reader(xml);
    let (mut root, mut depth, mut found) = (false, 0u32, false);
    for _ in 0..100_000 {
        let event = reader.read_event()?;
        match &event {
            Event::Start(node) | Event::Empty(node) => {
                if depth == 0 {
                    ensure!(
                        !root && node.local_name().as_ref() == expected,
                        "invalid document root"
                    );
                    root = true;
                }
                if node.local_name().as_ref() == child {
                    found = true;
                }
                depth += u32::from(matches!(event, Event::Start(_)));
                ensure!(depth <= 128, "document nesting exceeded");
            }
            Event::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| anyhow::anyhow!("bad XML depth"))?
            }
            Event::DocType(_) => anyhow::bail!("document type declarations unsupported"),
            Event::Eof if root && found && depth == 0 => return Ok(()),
            Event::Eof => break,
            _ => (),
        }
    }
    anyhow::bail!("incomplete or oversized document XML")
}

pub(crate) fn inspect(mime: &str, bytes: &[u8]) -> Result<serde_json::Value> {
    ensure!(
        supported(mime) && bytes.starts_with(b"PK\x03\x04"),
        "not an office package"
    );
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))?;
    ensure!((2..=256).contains(&zip.len()), "document entry limit");
    let mut names = HashSet::new();
    let mut remaining = 12 * 1024 * 1024u64;
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        let name = entry.name().to_ascii_lowercase();
        ensure!(
            entry.enclosed_name().is_some()
                && !entry.is_symlink()
                && !entry.encrypted()
                && !name.contains("vbaproject")
                && !name.starts_with("scripts/")
                && !name.contains("activex/")
                && !name.starts_with("basic/")
                && names.insert(name),
            "invalid document entry"
        );
        ensure!(entry.size() <= remaining, "document expansion limit");
        let expected = entry.size();
        let mut data = Vec::new();
        entry.take(remaining + 1).read_to_end(&mut data)?;
        ensure!(data.len() as u64 == expected, "document expansion mismatch");
        remaining -= expected;
    }
    let mut read = |name: &str| -> Result<Vec<u8>> {
        let mut data = Vec::new();
        zip.by_name(name)?
            .take(12 * 1024 * 1024 + 1)
            .read_to_end(&mut data)?;
        Ok(data)
    };
    if mime == DOCX {
        let types = read("[Content_Types].xml")?;
        check_xml(&types, "Types", "Override")?;
        let types = std::str::from_utf8(&types)?;
        ensure!(types.contains("/word/document.xml") && types.contains("application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"),"wrong OOXML document type");
        check_xml(&read("word/document.xml")?, "document", "body")?;
    } else {
        ensure!(
            read("mimetype")? == ODT.as_bytes(),
            "wrong ODF document type"
        );
        check_xml(&read("content.xml")?, "document-content", "body")?;
    }
    Ok(serde_json::json!({"format":if mime==DOCX{"docx"}else{"odt"},"entries":names.len()}))
}
