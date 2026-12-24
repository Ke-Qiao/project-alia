//! Rebuild only the requested PDF pages. Copying a page object graph may
//! carry sibling resources, embedded files or a document-wide index with it.
use crate::media::inspect::process::{command, filter};
use anyhow::{Context, Result, ensure};

pub(super) async fn pages(
    source: &[u8],
    first: u32,
    last: Option<u32>,
    limit: usize,
) -> Result<Vec<u8>> {
    let stats = crate::media::inspect::inspect("application/pdf", source).await?;
    let count = stats["pages"].as_u64().context("missing PDF pages")? as u32;
    let last = last.unwrap_or(count);
    ensure!(
        first > 0 && last >= first && last <= count,
        "invalid PDF pages"
    );
    let mut render = command("pdftocairo")?;
    render
        .args(["-pdf", "-origpagesizes", "-f"])
        .arg(first.to_string())
        .arg("-l")
        .arg(last.to_string())
        .args(["-", "-"]);
    let selected = filter(render, source, limit).await?;
    ensure!(selected.starts_with(b"%PDF-"), "expected PDF output");
    // Poppler silently clamps -l at EOF. Verify the regenerated page count.
    let mut info = command("pdfinfo")?;
    info.arg("-");
    let stats = filter(info, &selected, 8192).await?;
    let count = std::str::from_utf8(&stats)?
        .lines()
        .find_map(|line| line.strip_prefix("Pages:"))
        .context("missing page count")?
        .trim()
        .parse::<u32>()?;
    ensure!(count == last - first + 1, "PDF interval exceeds document");
    Ok(selected)
}
