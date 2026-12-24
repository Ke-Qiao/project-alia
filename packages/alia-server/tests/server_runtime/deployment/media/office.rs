//! Synthesize each Office package in memory and vary one parser limit at a time.
use super::*;

const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const ODT: &str = "application/vnd.oasis.opendocument.text";

fn package(mime: &str, depth: usize, entries: usize, expanded: Option<usize>) -> Vec<u8> {
    use std::io::{Cursor, Write};
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut size = 0usize;
    let mut add = |name: &str, data: &[u8]| {
        archive
            .start_file(name, if name == "mimetype" { stored } else { deflated })
            .unwrap();
        archive.write_all(data).unwrap();
        size += data.len();
    };
    let (main, open, close, node, leaf, end_leaf) = if mime == DOCX {
        add("[Content_Types].xml", br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#);
        add("_rels/.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#);
        (
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p>"#,
            "</w:p></w:body></w:document>",
            "w:customXml",
            "<w:r><w:t>",
            "</w:t></w:r>",
        )
    } else {
        add("mimetype", ODT.as_bytes());
        add("META-INF/manifest.xml", br#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#);
        (
            "content.xml",
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text><text:p>"#,
            "</text:p></office:text></office:body></office:document-content>",
            "text:span",
            "<text:span>",
            "</text:span>",
        )
    };
    for i in 3..entries {
        add(&format!("extra/{i}.xml"), b"<x/>");
    }
    // Both document types have five fixed elements on the deepest path.
    let prefix = format!("{open}{}{leaf}", format!("<{node}>").repeat(depth - 5));
    let suffix = format!(
        "{end_leaf}{}{close}",
        format!("</{node}>").repeat(depth - 5)
    );
    let overhead = size + prefix.len() + suffix.len();
    let payload = expanded.unwrap_or(overhead + 1) - overhead;
    archive.start_file(main, deflated).unwrap();
    archive.write_all(prefix.as_bytes()).unwrap();
    archive.write_all(&vec![b'x'; payload]).unwrap();
    archive.write_all(suffix.as_bytes()).unwrap();
    let bytes = archive.finish().unwrap().into_inner();
    assert!(bytes.len() < 2_359_296);
    let mut check = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    assert_eq!(check.len(), entries);
    let actual: usize = (0..entries)
        .map(|i| check.by_index(i).unwrap().size() as usize)
        .sum();
    assert_eq!(actual, overhead + payload);
    bytes
}

#[tokio::test]
async fn p2_04_office_upload_limits_exact_and_one_over() {
    with_fixture(check_limits).await;
}

async fn check_limits(mut f: Fixture) {
    let (url, probe, peer) = endpoint().await;
    configure_native(&mut f, &url);
    let path = &f.config.config_path;
    let raw = std::fs::read_to_string(path).unwrap().replace(
        r#"["text", "multimodal"]"#,
        r#"["text", "multimodal", "office_documents"]"#,
    );
    std::fs::write(path, raw).unwrap();
    f.config.deployment = ServerConfig::load(path).unwrap().deployment;
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (_, user) = delivery::account(&state, "user").await;
    let api = format!("http://{}/api/v1", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let serving = tokio::spawn(runtime.run());
    let http = client();
    let messages = thread(&api, &user).await;

    for (format, mime) in [("docx", DOCX), ("odt", ODT)] {
        for (axis, limit) in [
            ("depth", 128usize),
            ("entries", 256),
            ("expanded", 12 * 1024 * 1024),
        ] {
            let before = count(&state.db, "SELECT count(*) FROM web_media").await;
            let mut codes = [0; 2];
            for (delta, code) in codes.iter_mut().enumerate() {
                let n = limit + delta;
                let data = match axis {
                    "depth" => package(mime, n, 3, None),
                    "entries" => package(mime, 5, n, None),
                    "expanded" => package(mime, 5, 3, Some(n)),
                    _ => unreachable!(),
                };
                *code = upload_request(&http, &user, &messages, mime, &data)
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16();
            }
            let after = count(&state.db, "SELECT count(*) FROM web_media").await;
            let held = count(&state.db, "SELECT count(*) FROM media_reservations").await;
            eprintln!(
                "P2-04 office={format} axis={axis} limit={limit} exact_http={} over_http={} published_delta={} held={held}",
                codes[0],
                codes[1],
                after - before,
            );
            assert_eq!(codes, [201, 400]);
            assert_eq!((after - before, held), (1, 0));
        }
    }
    assert_eq!(count(&state.db, "SELECT count(*) FROM web_media").await, 6);
    assert_eq!(probe.0.lock().unwrap().len(), 0);
    stop.cancel();
    serving.await.unwrap().unwrap();
    peer.abort();
}
