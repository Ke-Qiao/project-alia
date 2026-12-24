//! Re-encode only decoded frames and samples in the grant. Packet copying can
//! include a previous keyframe or AAC priming from outside the grant.
use crate::media::inspect::{
    av::{Movie, input, video},
    process::{command, filter},
};
use anyhow::{Result, ensure};

struct Cut {
    first_frame: u64,
    last_frame: u64,
    first_sample: u64,
    last_sample: u64,
}

fn bounds(source: &Movie, start: Option<u32>, end: Option<u32>) -> Result<Cut> {
    ensure!(
        source.constant_rate
            && source.start == 0
            && source.audio_start == 0
            && source.ticks * source.rate == source.samples * source.time_scale,
        "clip requires aligned tracks and a constant frame rate"
    );
    // Resolve each endpoint against both clocks. Rounding either one
    // independently could leak a frame or shift the sound relative to it.
    let endpoint = |ms: u32| -> Result<(u64, u64)> {
        let ms = u64::from(ms);
        ensure!(
            ms * source.time_scale <= source.ticks * 1000,
            "interval exceeds video"
        );
        let frame = ms * source.time_scale * source.frames;
        let sample = ms * source.rate;
        ensure!(
            frame.is_multiple_of(1000 * source.ticks) && sample.is_multiple_of(1000),
            "interval must align with frames and samples"
        );
        Ok((frame / (1000 * source.ticks), sample / 1000))
    };
    let (first_frame, first_sample) = endpoint(start.unwrap_or(0))?;
    let (last_frame, last_sample) = end
        .map(endpoint)
        .transpose()?
        .unwrap_or((source.frames, source.samples));
    ensure!(
        first_frame < last_frame && first_sample < last_sample,
        "empty interval"
    );
    Ok(Cut {
        first_frame,
        last_frame,
        first_sample,
        last_sample,
    })
}

pub(super) async fn interval(
    bytes: &[u8],
    start: Option<u32>,
    end: Option<u32>,
    limit: usize,
) -> Result<Vec<u8>> {
    let source = video(bytes).await?;
    let Cut {
        first_frame,
        last_frame,
        first_sample,
        last_sample,
    } = bounds(&source, start, end)?;
    let mut cmd = command("ffmpeg")?;
    cmd.args(["-nostdin", "-xerror", "-filter_threads", "1"]);
    input(&mut cmd, "mov", "h264,aac,alac");
    cmd.args([
        "-map",
        "0:v:0",
        "-map",
        "0:a:0",
        "-map_metadata",
        "-1",
        "-map_metadata:s",
        "-1",
        "-map_chapters",
        "-1",
        "-vf",
    ])
    .arg(format!(
        "trim=start_frame={first_frame}:end_frame={last_frame},setpts=PTS-STARTPTS"
    ))
    .arg("-af")
    .arg(format!(
        "atrim=start_sample={first_sample}:end_sample={last_sample},asetpts=PTS-STARTPTS"
    ))
    .args([
        "-fps_mode",
        "passthrough",
        "-threads",
        "1",
        "-c:v",
        "libx264",
        "-qp",
        "0",
        "-preset",
        "ultrafast",
        "-bsf:v",
        "filter_units=remove_types=6",
        "-c:a",
        "alac",
        "-sample_fmt",
        "s32p",
        "-f",
        "mp4",
        "fd:",
    ]);
    let bytes = filter(cmd, bytes, limit).await?;
    let clip = video(&bytes).await?;
    ensure!(
        clip.width == source.width
            && clip.height == source.height
            && clip.constant_rate
            && clip.frames == last_frame - first_frame
            && clip.samples == last_sample - first_sample
            && clip.rate == source.rate
            && clip.channels == source.channels
            && clip.start == 0
            && clip.audio_start == 0
            && clip.ticks * clip.rate == clip.samples * clip.time_scale,
        "clip failed timing or track validation"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{MAX_RAW_BYTES, NativePart, ranges::select_ranges};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::sync::Arc;

    async fn decode(bytes: &[u8], track: &str, format: &str) -> Vec<u8> {
        let mut cmd = command("ffmpeg").unwrap();
        input(&mut cmd, "mov", "h264,aac,alac");
        cmd.args(["-map", track, "-f", format, "pipe:1"]);
        filter(cmd, bytes, MAX_RAW_BYTES).await.unwrap()
    }

    #[tokio::test]
    async fn p2_06_approved_frame_and_sample_bounds_keep_sync_drop_both_sentinels() {
        // Four quarter seconds. The first and last are identical sentinels.
        // The middle frames and amplitudes change together at 500 ms.
        let mut generate = command("ffmpeg").unwrap();
        generate.args(["-v","error","-f","lavfi","-i",
            "color=c=red:s=16x16:r=4:d=1,drawbox=color=blue:t=fill:enable='eq(n,1)',drawbox=color=lime:t=fill:enable='eq(n,2)'",
            "-f","lavfi","-i","aevalsrc='if(between(n,2000,5999),if(lt(n,4000),0.125,0.25),0.75)':s=8000:d=1",
            "-threads","1","-c:v","libx264","-qp","0","-preset","ultrafast","-c:a","alac","-sample_fmt","s32p","-f","mp4","fd:"]);
        let original = filter(generate, &[], MAX_RAW_BYTES).await.unwrap();
        let parts = Arc::from([NativePart::Video {
            data: STANDARD.encode(&original),
            start_ms: Some(250),
            end_ms: Some(750),
        }]);
        let selected = select_ranges(parts).await.unwrap();
        let NativePart::Video {
            data,
            start_ms: None,
            end_ms: None,
        } = &selected[0]
        else {
            panic!("missing selected video")
        };
        let clip = STANDARD.decode(data).unwrap();
        let before = video(&original).await.unwrap();
        let after = video(&clip).await.unwrap();
        assert_eq!((before.frames, before.samples), (4, 8000));
        assert_eq!(
            (after.frames, after.samples, after.start, after.audio_start),
            (2, 4000, 0, 0)
        );
        assert_eq!(after.ticks * 2, after.time_scale);
        let raw = decode(&original, "0:v:0", "rawvideo").await;
        let picture = decode(&clip, "0:v:0", "rawvideo").await;
        const FRAME: usize = 16 * 16 * 3 / 2;
        assert_eq!(raw.len(), 4 * FRAME);
        assert!(raw[..FRAME] == raw[3 * FRAME..]);
        assert!(raw[..FRAME] != raw[FRAME..2 * FRAME] && raw[..FRAME] != raw[2 * FRAME..3 * FRAME]);
        assert!(raw[FRAME..2 * FRAME] != raw[2 * FRAME..3 * FRAME]);
        assert!(picture == raw[FRAME..3 * FRAME]);
        let raw = decode(&original, "0:a:0", "s16le").await;
        let sound = decode(&clip, "0:a:0", "s16le").await;
        assert!(raw[..4000] == 24576_i16.to_le_bytes().repeat(2000));
        assert!(raw[12000..] == raw[..4000]);
        assert!(sound == raw[4000..12000]);
        assert!(sound[..4000] == 4096_i16.to_le_bytes().repeat(2000));
        assert!(sound[4000..] == 8192_i16.to_le_bytes().repeat(2000));
    }

    #[tokio::test]
    async fn p2_06_aac_clip_refuses_non_aligned_empty_or_out_of_bounds_ranges() {
        let original = include_bytes!("../../../tests/fixtures/av-probe.mp4");
        let source = video(original).await.unwrap();
        for (first, last) in [
            (125, 875),
            (250, 750 + 1),
            (250, 250),
            (0, 1001),
            (1000, 1250),
            (0, u32::MAX),
        ] {
            assert!(bounds(&source, Some(first), Some(last)).is_err());
        }
        let clip = interval(original, Some(250), Some(750), MAX_RAW_BYTES)
            .await
            .unwrap();
        let audio = decode(original, "0:a:0", "s16le").await;
        let sound = decode(&clip, "0:a:0", "s16le").await;
        assert_eq!(sound.len(), 8000);
        assert!(
            sound
                .chunks_exact(2)
                .zip(audio[4000..12000].chunks_exact(2))
                .all(|(x, y)| i16::from_le_bytes(x.try_into().unwrap())
                    .abs_diff(i16::from_le_bytes(y.try_into().unwrap()))
                    <= 1)
        );
        assert!(interval(original, Some(250), None, 100).await.is_err());
    }
}
