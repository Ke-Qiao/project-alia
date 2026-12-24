//! Probe the complete decoded streams with a pinned demuxer/decoder list.
//! The container's nominal duration alone never authorizes a clip.
use super::{
    MAX_SECONDS, check_audio,
    process::{command, filter},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tokio::process::Command;

const MAX_IMAGE_PIXELS: u64 = 16_777_216;
const MAX_VIDEO_PIXELS: u64 = 300_000_000;
const MAX_VIDEO_FRAMES: u64 = 1800;
const PROBE_LIMIT: usize = 2 * 1024 * 1024;
const STREAMS: &str = "stream=index,codec_name,codec_type,width,height,pix_fmt,time_base,start_pts,duration_ts,nb_frames,sample_rate,channels:stream_disposition=attached_pic:stream_side_data=rotation";
const FRAMES: &str = "frame=stream_index,pts,width,height,pix_fmt,channels,nb_samples";

pub(in crate::media) fn input(cmd: &mut Command, format: &str, codecs: &str) {
    cmd.args(["-v", "error", "-max_alloc", "134217728", "-max_pixels"])
        .arg(if format == "mov" {
            "2073600"
        } else {
            "16777216"
        })
        .args([
            "-threads",
            "1",
            "-protocol_whitelist",
            "fd",
            "-max_streams",
            "2",
            "-err_detect",
            "crccheck+explode",
            "-codec_whitelist",
            codecs,
        ]);
    if format == "mov" {
        cmd.args(["-enable_drefs", "0", "-use_absolute_path", "0"]);
    }
    cmd.args(["-f", format, "-i", "fd:"]);
}

async fn probe(bytes: &[u8], format: &str, codecs: &str, frames: bool) -> Result<Value> {
    let mut cmd = command("ffprobe")?;
    cmd.args(["-of", "json", "-show_entries"]).arg(if frames {
        format!("{STREAMS}:{FRAMES}")
    } else {
        STREAMS.to_owned()
    });
    input(&mut cmd, format, codecs);
    let output = filter(cmd, bytes, PROBE_LIMIT).await?;
    serde_json::from_slice(&output).context("invalid media probe")
}

fn number(field: &Value) -> Result<u64> {
    field
        .as_u64()
        .or_else(|| field.as_str()?.parse().ok())
        .context("missing media field")
}

fn scale(stream: &Value) -> Result<u64> {
    let ticks = stream["time_base"]
        .as_str()
        .and_then(|s| s.strip_prefix("1/"))
        .and_then(|s| s.parse().ok())
        .context("missing track clock")?;
    ensure!((1..=1_000_000_000).contains(&ticks), "invalid track clock");
    Ok(ticks)
}

fn items(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .context("missing media records")
}

fn validate_png(bytes: &[u8]) -> Result<()> {
    let mut rest = bytes
        .strip_prefix(b"\x89PNG\r\n\x1a\n")
        .context("invalid PNG signature")?;
    let mut first = true;
    while !rest.is_empty() {
        ensure!(rest.len() >= 12, "short PNG chunk");
        let len = u32::from_be_bytes(rest[..4].try_into()?) as usize;
        ensure!(len <= rest.len() - 12, "truncated PNG chunk");
        let kind = &rest[4..8];
        ensure!(
            (kind == b"IHDR") == first && (!first || len == 13),
            "invalid PNG header"
        );
        first = false;
        ensure!(
            !matches!(
                kind,
                b"acTL" | b"fcTL" | b"fdAT" | b"zTXt" | b"iCCP" | b"iTXt"
            ),
            "unsupported PNG extension"
        );
        let mut crc = flate2::Crc::new();
        crc.update(&rest[4..8 + len]);
        ensure!(
            crc.sum().to_be_bytes() == rest[8 + len..12 + len],
            "invalid PNG CRC"
        );
        rest = &rest[12 + len..];
        if kind == b"IEND" {
            ensure!(len == 0 && rest.is_empty(), "invalid PNG trailer");
            return Ok(());
        }
    }
    anyhow::bail!("truncated PNG")
}

pub(super) async fn image(mime: &str, bytes: &[u8]) -> Result<Value> {
    let (format, codec) = match mime {
        "image/png" => {
            validate_png(bytes)?;
            ("png_pipe", "png")
        }
        "image/jpeg" => {
            ensure!(
                bytes.starts_with(&[255, 216, 255]) && bytes.ends_with(&[255, 217]),
                "invalid JPEG"
            );
            ("jpeg_pipe", "mjpeg")
        }
        "image/webp" => {
            ensure!(
                bytes.len() >= 20
                    && bytes.starts_with(b"RIFF")
                    && &bytes[8..12] == b"WEBP"
                    && u32::from_le_bytes(bytes[4..8].try_into()?) as usize == bytes.len() - 8
                    && matches!(&bytes[12..16], b"VP8 " | b"VP8L" | b"VP8X")
                    && (&bytes[12..16] != b"VP8X"
                        || bytes.get(20).is_some_and(|flag| flag & 2 == 0)),
                "invalid WebP"
            );
            ("webp_pipe", "webp")
        }
        _ => anyhow::bail!("unknown image"),
    };
    let report = probe(bytes, format, codec, true).await?;
    let frames = items(&report["frames"])?;
    ensure!(
        items(&report["streams"])?.len() == 1
            && report["streams"][0]["codec_name"] == codec
            && frames.len() == 1,
        "expected one still image"
    );
    let width = number(&frames[0]["width"])?;
    let height = number(&frames[0]["height"])?;
    ensure!(
        (1..=8192).contains(&width)
            && (1..=8192).contains(&height)
            && width * height <= MAX_IMAGE_PIXELS,
        "image pixel budget exceeded"
    );
    Ok(json!({"container": &mime[6..], "width":width, "height":height, "pixels":width*height}))
}

// Some decoders conceal a truncated final MP3 frame. Require every Layer III
// packet to fit before decoding, including padding and optional tag blocks.
fn validate_mp3(mut bytes: &[u8]) -> Result<()> {
    if bytes.starts_with(b"ID3") {
        let header = bytes.get(..10).context("short ID3 header")?;
        ensure!(
            (2..=4).contains(&header[3]) && header[6..10].iter().all(|b| *b < 128),
            "invalid ID3 header"
        );
        let size = header[6..10]
            .iter()
            .fold(0usize, |size, byte| size * 128 + usize::from(*byte));
        let footer = if header[3] == 4 && header[5] & 16 != 0 {
            10
        } else {
            0
        };
        bytes = bytes
            .get(10 + size + footer..)
            .context("truncated ID3 tag")?;
    }
    if bytes.len() >= 128 && bytes[bytes.len() - 128..].starts_with(b"TAG") {
        bytes = &bytes[..bytes.len() - 128];
    }
    ensure!(!bytes.is_empty(), "empty MP3");
    let mut first_rate = None;
    while !bytes.is_empty() {
        let header = bytes.get(..4).context("short MP3 header")?;
        let version = (header[1] >> 3) & 3;
        let bitrate = usize::from(header[2] >> 4);
        let clock = usize::from((header[2] >> 2) & 3);
        ensure!(
            header[0] == 255
                && header[1] & 0xe6 == 0xe2
                && version != 1
                && (1..=14).contains(&bitrate)
                && clock < 3,
            "invalid MP3 header"
        );
        let rate = [44_100, 48_000, 32_000][clock]
            >> (if version == 3 {
                0
            } else if version == 2 {
                1
            } else {
                2
            });
        ensure!(
            *first_rate.get_or_insert(rate) == rate,
            "changed MP3 sample rate"
        );
        let length = if version == 3 {
            144_000
                * [
                    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
                ][bitrate]
                / rate
        } else {
            72_000 * [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][bitrate] / rate
        };
        let padded = usize::from((header[2] >> 1) & 1);
        bytes = bytes
            .get(length + padded..)
            .context("truncated MP3 frame")?;
    }
    Ok(())
}

pub(super) async fn mp3(bytes: &[u8]) -> Result<Value> {
    validate_mp3(bytes)?;
    let report = probe(bytes, "mp3", "mp3float,mp3", true).await?;
    let track = &report["streams"][0];
    ensure!(
        items(&report["streams"])?.len() == 1 && track["codec_name"] == "mp3",
        "expected MP3 audio"
    );
    let rate = number(&track["sample_rate"])?;
    let channels = number(&track["channels"])?;
    let mut samples = 0;
    for frame in items(&report["frames"])? {
        ensure!(
            frame["stream_index"] == 0 && frame["channels"] == channels,
            "invalid MP3 stream"
        );
        samples += number(&frame["nb_samples"])?;
        check_audio(rate, channels, samples)?;
    }
    check_audio(rate, channels, samples)?;
    Ok(
        json!({"container":"mp3", "sample_rate":rate, "channels":channels,
        "audio_track":0, "time_base":format!("1/{}", scale(track)?), "start_pts":number(&track["start_pts"])?,
        "sample_frames":samples, "duration_ms":(samples*1000).div_ceil(rate)}),
    )
}

#[derive(Debug)]
pub(in crate::media) struct Movie {
    pub width: u64,
    pub height: u64,
    pub time_scale: u64,
    pub ticks: u64,
    pub start: u64,
    pub frames: u64,
    pub rate: u64,
    pub channels: u64,
    pub samples: u64,
    pub audio_start: u64,
    pub constant_rate: bool,
    pub video_index: u64,
    pub audio_index: u64,
    audio_codec: String,
}

impl Movie {
    pub(super) fn metadata(&self) -> Value {
        json!({"container":"mp4","width":self.width,"height":self.height,"frames":self.frames,
            "video_track":0,"video_stream_index":self.video_index,"video_codec":"h264",
            "audio_track":0,"audio_stream_index":self.audio_index,"audio_codec":self.audio_codec,
            "time_base":format!("1/{}",self.time_scale), "start_pts":self.start,
            "duration_ts":self.ticks,"duration_ms":(self.ticks*1000).div_ceil(self.time_scale),
            "sample_rate":self.rate,"channels":self.channels,"sample_frames":self.samples,
            "audio_time_base":format!("1/{}",self.rate),"audio_start_pts":self.audio_start,
            "constant_frame_rate":self.constant_rate})
    }

    fn from_streams(streams: &[Value]) -> Result<Self> {
        ensure!(streams.len() == 2, "expected one video and one audio track");
        let video = streams
            .iter()
            .find(|s| s["codec_type"] == "video")
            .context("missing video track")?;
        let audio = streams
            .iter()
            .find(|s| s["codec_type"] == "audio")
            .context("missing audio track")?;
        ensure!(
            video["codec_name"] == "h264"
                && video["pix_fmt"] == "yuv420p"
                && video["disposition"]["attached_pic"] == 0
                && video["side_data_list"]
                    .as_array()
                    .is_none_or(|entries| entries
                        .iter()
                        .all(|s| s["rotation"].is_null() || s["rotation"] == 0))
                && (audio["codec_name"] == "aac" || audio["codec_name"] == "alac"),
            "unsupported MP4 codec or orientation"
        );
        let width = number(&video["width"])?;
        let height = number(&video["height"])?;
        let frames = number(&video["nb_frames"])?;
        ensure!(
            width.min(height) > 0
                && width.min(height) <= 1080
                && width.max(height) <= 1920
                && (1..=MAX_VIDEO_FRAMES).contains(&frames)
                && width * height * frames <= MAX_VIDEO_PIXELS,
            "video pixel or frame budget exceeded"
        );
        let time_scale = scale(video)?;
        let ticks = number(&video["duration_ts"])?;
        let start = number(&video["start_pts"])?;
        ensure!(
            ticks > 0
                && ticks <= MAX_SECONDS * time_scale
                && start <= MAX_SECONDS * time_scale - ticks,
            "video duration exceeds limit"
        );
        let rate = number(&audio["sample_rate"])?;
        let channels = number(&audio["channels"])?;
        let samples = number(&audio["duration_ts"])?;
        let audio_start = number(&audio["start_pts"])?;
        check_audio(rate, channels, samples)?;
        ensure!(
            scale(audio)? == rate && audio_start <= MAX_SECONDS * rate - samples,
            "invalid audio clock"
        );
        Ok(Self {
            width,
            height,
            time_scale,
            ticks,
            start,
            frames,
            rate,
            channels,
            samples,
            audio_start,
            constant_rate: true,
            video_index: number(&video["index"])?,
            audio_index: number(&audio["index"])?,
            audio_codec: audio["codec_name"].as_str().unwrap().to_owned(),
        })
    }

    fn verify_frames(&mut self, frames: &[Value]) -> Result<()> {
        let (mut count, mut samples, mut prev) = (0, 0, None);
        for frame in frames {
            let pts = number(&frame["pts"])?;
            if frame["stream_index"] == self.video_index {
                ensure!(
                    frame["width"] == self.width
                        && frame["height"] == self.height
                        && frame["pix_fmt"] == "yuv420p"
                        && count < self.frames
                        && pts >= self.start
                        && pts < self.start + self.ticks
                        && prev.is_none_or(|last| pts > last),
                    "invalid video frame"
                );
                self.constant_rate &= (pts - self.start) * self.frames == count * self.ticks;
                prev = Some(pts);
                count += 1;
            } else {
                ensure!(
                    frame["stream_index"] == self.audio_index
                        && frame["channels"] == self.channels
                        && pts == self.audio_start + samples,
                    "discontinuous audio track"
                );
                samples += number(&frame["nb_samples"])?;
                ensure!(samples <= self.samples, "audio sample budget exceeded");
            }
        }
        ensure!(
            count == self.frames && samples == self.samples,
            "truncated media stream"
        );
        Ok(())
    }
}

// FFmpeg can infer a stream from its codec after a missing or corrupt
// handler. Require the container and the decoded streams to agree.
fn declared_tracks(movie: &[u8]) -> Result<()> {
    fn children<'a>(mut bytes: &'a [u8], kind: &[u8; 4]) -> Result<Vec<&'a [u8]>> {
        let mut found = Vec::new();
        while !bytes.is_empty() {
            ensure!(bytes.len() >= 8, "truncated MP4 child");
            let len = u32::from_be_bytes(bytes[..4].try_into()?) as usize;
            ensure!((8..=bytes.len()).contains(&len), "invalid MP4 child size");
            if &bytes[4..8] == kind {
                found.push(&bytes[8..len]);
            }
            bytes = &bytes[len..];
        }
        Ok(found)
    }
    let mut types = Vec::new();
    for track in children(movie, b"trak")? {
        let media = children(track, b"mdia")?;
        ensure!(media.len() == 1, "invalid MP4 track");
        let handlers = children(media[0], b"hdlr")?;
        ensure!(
            handlers.len() == 1 && handlers[0].len() >= 12,
            "invalid MP4 handler"
        );
        types.push(&handlers[0][8..12]);
    }
    types.sort_unstable();
    ensure!(
        types == [b"soun", b"vide"],
        "expected declared audio and video tracks"
    );
    Ok(())
}

pub(in crate::media) async fn video(bytes: &[u8]) -> Result<Movie> {
    ensure!(bytes.get(4..8) == Some(b"ftyp"), "missing MP4 file type");
    let mut boxes = bytes;
    let (mut movie, mut data, mut brands) = (0, 0, 0);
    while !boxes.is_empty() {
        ensure!(boxes.len() >= 8, "truncated MP4 box");
        let len = u32::from_be_bytes(boxes[..4].try_into()?) as usize;
        ensure!((8..=boxes.len()).contains(&len), "invalid MP4 box size");
        match &boxes[4..8] {
            b"moov" => {
                declared_tracks(&boxes[8..len])?;
                movie += 1;
            }
            b"mdat" if len > 8 => data += 1,
            b"ftyp" => {
                ensure!(
                    len >= 16
                        && matches!(
                            &boxes[8..12],
                            b"isom"
                                | b"iso2"
                                | b"iso4"
                                | b"iso5"
                                | b"iso6"
                                | b"mp41"
                                | b"mp42"
                                | b"avc1"
                                | b"M4V "
                        ),
                    "invalid MP4 brand"
                );
                brands += 1;
            }
            b"free" | b"skip" | b"wide" => (),
            _ => anyhow::bail!("unsupported MP4 structure"),
        }
        boxes = &boxes[len..];
    }
    ensure!(
        brands == 1 && movie == 1 && data == 1,
        "expected one MP4 movie"
    );
    let layout = probe(bytes, "mov", "h264,aac,alac", false).await?;
    let mut movie = Movie::from_streams(items(&layout["streams"])?)?;
    let frames = probe(bytes, "mov", "h264,aac,alac", true).await?;
    movie.verify_frames(items(&frames["frames"])?)?;
    Ok(movie)
}

#[tokio::test]
async fn p2_04_movie_track_limits_at_the_last_tick_frame_and_sample() {
    let mut generate = command("ffmpeg").unwrap();
    generate.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=s=16x16:r=30:d=60",
        "-f",
        "lavfi",
        "-i",
        "anullsrc=r=48000:cl=stereo:d=60",
        "-threads",
        "1",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-c:a",
        "alac",
        "-f",
        "mp4",
        "fd:",
    ]);
    let bytes = filter(generate, &[], super::MAX_RAW_BYTES).await.unwrap();
    let movie = video(&bytes).await.unwrap();
    assert_eq!(
        (movie.frames, movie.samples, movie.channels),
        (1800, 2_880_000, 2)
    );
    assert_eq!(movie.ticks, movie.time_scale * 60);
    // Modify one field at a time in the measured stream table. This exercises
    // the pre-decode gate independently of any codec's dimension rounding.
    let layout = probe(&bytes, "mov", "h264,aac,alac", false).await.unwrap();
    let tracks = items(&layout["streams"]).unwrap();
    for (track, field, limit) in [
        (0, "duration_ts", movie.ticks),
        (0, "nb_frames", movie.frames),
        (1, "duration_ts", movie.samples),
        (1, "channels", movie.channels),
        (0, "start_pts", 0),
        (1, "start_pts", 0),
    ] {
        let mut changed = tracks.to_vec();
        changed[track][field] = json!(limit + 1);
        assert!(Movie::from_streams(&changed).is_err(), "{track} {field}");
    }
    let mut extra = tracks.to_vec();
    extra.push(tracks[1].clone());
    assert!(Movie::from_streams(&extra).is_err());
    let fits = |width: u64, height: u64, frames: u64| {
        let mut changed = tracks.to_vec();
        changed[0]["width"] = json!(width);
        changed[0]["height"] = json!(height);
        changed[0]["nb_frames"] = json!(frames);
        Movie::from_streams(&changed).is_ok()
    };
    assert!(fits(1920, 1080, 1) && fits(1080, 1920, 1));
    assert!(!fits(1921, 1080, 1) && !fits(1920, 1081, 1));
    assert!(fits(1000, 1000, 300));
    assert!(!fits(1000, 1000, 301));
}
