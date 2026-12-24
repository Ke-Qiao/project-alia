//! Admit a passive PDF subset. Check stream lengths and expansion before
//! Poppler sees the file. Reject indirect or chained filters and object streams
//! so that hidden dictionaries cannot bypass the limits.
use super::process::{SLOTS, command, filter};
use anyhow::{Context, Result, bail, ensure};
use flate2::{Decompress, FlushDecompress, Status};
use serde_json::{Value, json};

const MAX_PAGES: usize = 64;
const MAX_DEPTH: usize = 32;
const MAX_EXPANSION: usize = 16 * 1024 * 1024;

fn delimiter(b: u8) -> bool {
    b.is_ascii_whitespace() || b"()<>[]{}/%\0".contains(&b)
}

fn token<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    loop {
        *input = input.trim_ascii_start();
        if !input.starts_with(b"%") {
            break;
        }
        let end = input
            .iter()
            .position(|b| matches!(b, b'\n' | b'\r'))
            .unwrap_or(input.len());
        *input = &input[end..];
    }
    let start = *input;
    let len = match start.first() {
        None => return Ok(&[]),
        Some(b'(') => {
            let (mut depth, mut offset) = (1, 1);
            while depth > 0 {
                match start.get(offset).context("unterminated PDF string")? {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    b'\\' => offset += 1,
                    _ => (),
                }
                ensure!(depth <= MAX_DEPTH, "nested PDF string");
                offset += 1;
            }
            offset
        }
        Some(b'<') if !start.starts_with(b"<<") => {
            let end = start
                .iter()
                .position(|&b| b == b'>')
                .context("open PDF hex string")?;
            ensure!(
                start[1..end]
                    .iter()
                    .all(|b| b.is_ascii_hexdigit() || b.is_ascii_whitespace()),
                "bad PDF hex string"
            );
            end + 1
        }
        _ if start.starts_with(b"<<") || start.starts_with(b">>") => 2,
        Some(b'[' | b']') => 1,
        _ => {
            ensure!(
                start[0] == b'/' || !delimiter(start[0]),
                "invalid PDF token"
            );
            1 + start[1..].iter().take_while(|&&b| !delimiter(b)).count()
        }
    };
    let (word, rest) = start.split_at(len);
    *input = rest;
    ensure!(
        !word.starts_with(b"/") || !word.contains(&b'#'),
        "encoded PDF name"
    );
    Ok(word)
}

// An inline image can specify its own decompressor inside a content stream.
// Do not admit these nested filters. Preserve two bytes across inflate blocks.
fn check_stream(bytes: &[u8]) -> Result<()> {
    ensure!(
        !bytes
            .windows(3)
            .any(|window| &window[..2] == b"BI" && delimiter(window[2])),
        "unsupported inline PDF image"
    );
    Ok(())
}

fn expanded_len(bytes: &[u8], limit: usize) -> Result<usize> {
    let mut zlib = Decompress::new(true);
    let mut buffer = [0u8; 16384];
    loop {
        let offset = zlib.total_in() as usize;
        let before = zlib.total_out();
        let status = zlib.decompress(&bytes[offset..], &mut buffer[2..], FlushDecompress::None)?;
        let produced = (zlib.total_out() - before) as usize;
        check_stream(&buffer[..2 + produced])?;
        buffer.copy_within(produced..2 + produced, 0);
        ensure!(
            zlib.total_out() <= limit as u64,
            "PDF expansion exceeds budget"
        );
        if status == Status::StreamEnd {
            ensure!(
                zlib.total_in() == bytes.len() as u64,
                "PDF data after compressed stream"
            );
            return Ok(zlib.total_out() as usize);
        }
        ensure!(
            zlib.total_in() as usize > offset || zlib.total_out() > before,
            "invalid compressed stream"
        );
    }
}

#[derive(Default)]
struct Dictionary {
    length: Option<usize>,
    compressed: bool,
}

impl Dictionary {
    fn stream(&self, input: &mut &[u8], limit: usize) -> Result<usize> {
        let len = self.length.context("missing PDF stream length")?;
        let raw = input
            .strip_prefix(b"\r\n")
            .or_else(|| input.strip_prefix(b"\n"))
            .context("missing PDF stream separator")?;
        ensure!(len <= raw.len(), "truncated PDF stream");
        let (bytes, rest) = raw.split_at(len);
        *input = rest;
        ensure!(token(input)? == b"endstream", "ambiguous PDF stream");
        if self.compressed {
            expanded_len(bytes, limit)
        } else {
            ensure!(len <= limit, "PDF expansion exceeds budget");
            check_stream(bytes)?;
            Ok(len)
        }
    }
}

fn preflight(mut input: &[u8]) -> Result<(usize, usize)> {
    ensure!(
        input.starts_with(b"%PDF-") && input.trim_ascii_end().ends_with(b"%%EOF"),
        "invalid PDF header or trailer"
    );
    let (mut pages, mut expanded, mut count) = (0, 0, 0);
    let mut groups = Vec::<Option<Dictionary>>::new();
    let mut closed = None;
    loop {
        let word = token(&mut input)?;
        if word.is_empty() {
            break;
        }
        count += 1;
        ensure!(count <= 262_144, "too many PDF tokens");
        let previous = closed.take();
        match word {
            b"<<" => groups.push(Some(Dictionary::default())),
            b"[" => groups.push(None),
            b"]" => ensure!(matches!(groups.pop(), Some(None)), "unmatched PDF array"),
            b">>" => closed = Some(groups.pop().flatten().context("unmatched PDF dictionary")?),
            b"/Length" | b"/Filter" | b"/Width" | b"/Height" => {
                let dict = groups
                    .last_mut()
                    .and_then(Option::as_mut)
                    .context("invalid PDF stream field")?;
                let value = token(&mut input)?;
                if word == b"/Filter" {
                    ensure!(
                        !dict.compressed && value == b"/FlateDecode",
                        "unsupported PDF filter"
                    );
                    dict.compressed = true;
                } else if word == b"/Length" {
                    ensure!(dict.length.is_none(), "duplicate PDF length");
                    dict.length = Some(std::str::from_utf8(value)?.parse()?);
                } else {
                    let dimension = std::str::from_utf8(value)?.parse::<usize>()?;
                    ensure!((1..=4096).contains(&dimension), "PDF image too large");
                }
                let mut lookahead = input;
                let next = token(&mut lookahead)?;
                ensure!(
                    next == b">>" || next.starts_with(b"/"),
                    "indirect PDF stream field"
                );
            }
            b"stream" => {
                ensure!(groups.is_empty(), "nested PDF stream");
                expanded += previous
                    .context("missing stream dictionary")?
                    .stream(&mut input, MAX_EXPANSION - expanded)?;
            }
            b"/Page" => {
                pages += 1;
                ensure!(pages <= MAX_PAGES, "too many PDF pages");
            }
            b"/Encrypt" | b"/EmbeddedFiles" | b"/EmbeddedFile" | b"/EF" | b"/JavaScript"
            | b"/JS" | b"/AA" | b"/OpenAction" | b"/Launch" | b"/URI" | b"/GoToR"
            | b"/SubmitForm" | b"/ImportData" | b"/XFA" | b"/AcroForm" | b"/Filespec" | b"/F"
            | b"/FS" | b"/RichMedia" | b"/Sound" | b"/Movie" | b"/ObjStm" | b"/XRef" | b"/Prev"
            | b"/XRefStm" | b"/DecodeParms" | b"/FFilter" | b"/Form" | b"/Pattern" | b"/Type3"
            | b"/Annots" => bail!("unsupported active, external, or nested PDF feature"),
            _ => (),
        }
        ensure!(groups.len() <= MAX_DEPTH, "nested PDF object");
    }
    ensure!(groups.is_empty() && pages > 0, "invalid PDF page tree");
    Ok((pages, expanded))
}

pub(super) async fn inspect(bytes: &[u8]) -> Result<Value> {
    let permit = SLOTS.acquire().await?;
    let owned = bytes.to_vec();
    let (pages, expanded) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        preflight(&owned)
    })
    .await??;
    let mut info = command("pdfinfo")?;
    info.args(["-f", "1", "-l"])
        .arg(MAX_PAGES.to_string())
        .arg("-");
    let stats = filter(info, bytes, 32 * 1024).await?;
    let stats = std::str::from_utf8(&stats)?;
    for (field, expected) in [
        ("Pages:", pages.to_string()),
        ("JavaScript:", "no".into()),
        ("Encrypted:", "no".into()),
        ("Form:", "none".into()),
    ] {
        let mut fields = stats
            .lines()
            .filter_map(|line| line.strip_prefix(field))
            .map(str::trim);
        ensure!(
            fields.next() == Some(expected.as_str()) && fields.next().is_none(),
            "invalid PDF properties"
        );
    }
    let mut sizes = 0;
    for line in stats
        .lines()
        .filter(|s| s.starts_with("Page ") && s.contains(" size:"))
    {
        let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
        ensure!(
            fields.len() >= 7
                && fields[1].parse::<usize>()? == sizes + 1
                && fields[4] == "x"
                && fields[6] == "pts",
            "invalid PDF dimensions"
        );
        for side in [fields[3], fields[5]] {
            let pts = side.parse::<f64>()?;
            ensure!(pts > 0.0 && pts <= 4096.0, "PDF page too large");
        }
        sizes += 1;
    }
    ensure!(sizes == pages, "invalid PDF dimensions");
    // Parse every page's operators as well as the document catalogue. This
    // validation copy never replaces the original uploaded document.
    let mut validate = command("pdftocairo")?;
    validate.args(["-pdf", "-origpagesizes", "-", "-"]);
    filter(validate, bytes, MAX_EXPANSION).await?;
    Ok(json!({"container":"pdf","pages":pages,"expanded_bytes":expanded}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{NativePart, ranges::select_ranges};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;
    use std::sync::Arc;

    fn document(pages: usize, width: usize) -> Vec<u8> {
        let kids = (0..pages)
            .map(|i| format!("{} 0 R ", 4 + i))
            .collect::<String>();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!(
                "<< /Type /Pages /Count {pages} /Kids [{kids}] /MediaBox [0 0 {width} 100] /Resources << /Font << /F1 3 0 R >> >> >>"
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        for i in 0..pages {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /Contents {} 0 R >>",
                4 + pages + i
            ));
        }
        for i in 0..pages {
            let stream = format!("BT /F1 12 Tf 10 30 Td (MARKER{:02}) Tj ET\n", i + 1);
            objects.push(format!(
                "<< /Length {} >>\nstream\n{stream}endstream",
                stream.len()
            ));
        }
        objects.push("<< /Title (INDEXPRIVATE) >>".into());
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for obj in objects {
            offsets.push(pdf.len());
            writeln!(pdf, "{} 0 obj\n{obj}\nendobj", offsets.len()).unwrap();
        }
        let xref = pdf.len();
        let count = offsets.len() + 1;
        writeln!(pdf, "xref\n0 {count}\n0000000000 65535 f ").unwrap();
        for offset in offsets {
            writeln!(pdf, "{offset:010} 00000 n ").unwrap();
        }
        writeln!(
            pdf,
            "trailer\n<< /Size {count} /Root 1 0 R /Info {} 0 R >>\nstartxref\n{xref}\n%%EOF",
            count - 1
        )
        .unwrap();
        pdf
    }

    #[tokio::test]
    async fn p2_04_06_page_bounds_and_native_pdf_omit_siblings_and_metadata() {
        let source = document(MAX_PAGES, 200);
        assert_eq!(inspect(&source).await.unwrap()["pages"], MAX_PAGES);
        assert!(inspect(&document(MAX_PAGES + 1, 200)).await.is_err());
        assert!(inspect(&document(1, 4096)).await.is_ok());
        assert!(
            inspect(&document(1, 4097))
                .await
                .unwrap_err()
                .to_string()
                .contains("PDF page too large")
        );
        let select = |first, last| {
            Arc::from([NativePart::Document {
                data: STANDARD.encode(&source),
                start_page: Some(first),
                end_page: Some(last),
            }])
        };
        for (a, b) in [(0, 1), (3, 2), (64, 65)] {
            assert!(select_ranges(select(a, b)).await.is_err());
        }
        let result = select_ranges(select(2, 3)).await.unwrap();
        let NativePart::Document {
            start_page: None,
            end_page: None,
            data,
        } = &result[0]
        else {
            panic!("expected native PDF")
        };
        let selected = STANDARD.decode(data).unwrap();
        assert!(selected.starts_with(b"%PDF-"));
        assert!(!selected.windows(12).any(|w| w == b"INDEXPRIVATE"));
        let mut reader = command("pdftotext").unwrap();
        reader.args(["-", "-"]);
        let extracted = filter(reader, &selected, 1024).await.unwrap();
        let words = std::str::from_utf8(&extracted)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>();
        assert!(words == ["MARKER02", "MARKER03"]);
    }

    #[test]
    fn p2_04_pdf_expansion_depth_and_passive_feature_limits() {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&vec![b' '; MAX_EXPANSION]).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut source = format!(
            "%PDF-1.4\n<< /Type /Page >>\n<< /Filter /FlateDecode /Length {} >>\nstream\n",
            compressed.len()
        )
        .into_bytes();
        source.extend_from_slice(&compressed);
        source.extend_from_slice(b"\nendstream\n%%EOF");
        assert_eq!(preflight(&source).unwrap(), (1, MAX_EXPANSION));
        source.truncate(source.len() - 5);
        source.extend_from_slice(b"<< /Length 1 >>\nstream\nx\nendstream\n%%EOF");
        assert!(preflight(&source).is_err());
        let nested = |levels| {
            format!(
                "%PDF-1.4\n/Page {}0{}\n%%EOF",
                "[".repeat(levels),
                "]".repeat(levels)
            )
        };
        assert!(preflight(nested(MAX_DEPTH).as_bytes()).is_ok());
        assert!(preflight(nested(MAX_DEPTH + 1).as_bytes()).is_err());
        for name in [
            "JavaScript",
            "J#53",
            "OpenAction",
            "URI",
            "ObjStm",
            "Encrypt",
            "Filespec",
            "EmbeddedFile",
            "Filter /LZWDecode",
            "Length 3 0 R",
        ] {
            let source = format!("%PDF-1.4\n<< /Type /Page /{name} >>\n%%EOF");
            assert!(preflight(source.as_bytes()).is_err());
        }
    }
}
