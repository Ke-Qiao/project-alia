//! Evidence for scheduling a snapshot. Device VAD still owns speech onset.
//! No acoustic threshold here is permission to pause, resume or execute.

use super::SAMPLE_RATE_HZ;

const BLOCK_BYTES: usize = SAMPLE_RATE_HZ as usize / 100 * 2; // 10 ms, mono s16le
const FLOOR_BLOCKS: usize = 16;
const QUIET_BLOCKS: usize = 70;
const KEEP_HEAD: usize = 15;
const KEEP_TAIL: usize = 30;
const BRIEF_BLOCKS: usize = 100; // one second

fn power(block: &[u8]) -> u64 {
    block
        .chunks_exact(2)
        .map(|b| {
            let sample = i64::from(i16::from_le_bytes([b[0], b[1]]));
            (sample * sample) as u64
        })
        .sum::<u64>()
        / (BLOCK_BYTES / 2) as u64
}

/// Use already-observed quiet inside the VAD hangover instead of imposing a
/// second full wait. With a loud floor, flat input or an uncertain endpoint
/// retain the conservative cadence. Never synthesize missing silence.
pub(super) fn snapshot(
    audio: &[u8],
    waited: bool,
    review: bool,
) -> Option<(std::ops::Range<usize>, bool)> {
    let fallback = waited.then_some((0..audio.len(), false));
    if audio.len() < QUIET_BLOCKS * BLOCK_BYTES {
        return fallback;
    }
    let floor = audio
        .rchunks_exact(BLOCK_BYTES)
        .take(FLOOR_BLOCKS)
        .map(power)
        .sum::<u64>()
        / FLOOR_BLOCKS as u64;
    // Treat only low-level stationary noise as silence. Cap the threshold
    // so that ordinary speech in a noisy room cannot calibrate itself away.
    if floor > 200 * 200 {
        return fallback;
    }
    let quiet = (floor * 4).max(48 * 48);
    let tail = audio
        .rchunks_exact(BLOCK_BYTES)
        .take(250)
        .take_while(|block| power(block) <= quiet)
        .count();
    if !(QUIET_BLOCKS..250).contains(&tail) {
        return fallback;
    }
    let head = audio
        .chunks_exact(BLOCK_BYTES)
        .take(100)
        .take_while(|block| power(block) <= quiet)
        .count();
    if (head + tail) * BLOCK_BYTES >= audio.len() {
        return fallback;
    }
    let brief = audio.len() - (head + tail) * BLOCK_BYTES <= BRIEF_BLOCKS * BLOCK_BYTES;
    // A very short interjection may lose its prosody in a tight crop. On
    // review use more *recorded* context, while bounding the silence ratio.
    let (lead, trail) = match (review, brief) {
        (true, true) => (30, QUIET_BLOCKS),
        (true, false) => return fallback,
        (false, _) => (KEEP_HEAD, KEEP_TAIL),
    };
    let start = head.saturating_sub(lead) * BLOCK_BYTES;
    let end = audio.len() - tail.saturating_sub(trail) * BLOCK_BYTES;
    Some((start..end, brief))
}
