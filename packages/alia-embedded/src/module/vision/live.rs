//! Fresh, single-read Live capture. No tracker, preview, cache or debug stream.
use anyhow::{Result, bail, ensure};

#[cfg(feature = "vision-opencv")]
pub(crate) fn capture(index: i32) -> Result<Vec<u8>> {
    use opencv::{core::Vector, imgcodecs, prelude::*, videoio};
    ensure!(index >= 0, "invalid camera index");
    let mut camera = videoio::VideoCapture::new(index, videoio::CAP_ANY)?;
    ensure!(camera.is_opened()?, "Live camera unavailable");
    camera.set(videoio::CAP_PROP_FRAME_WIDTH, 640.0)?;
    camera.set(videoio::CAP_PROP_FRAME_HEIGHT, 480.0)?;
    let mut frame = Mat::default();
    ensure!(
        camera.read(&mut frame)? && !frame.empty(),
        "Live camera returned no frame"
    );
    drop(camera);
    ensure!(
        frame.cols() <= 1280 && frame.rows() <= 1280,
        "Live frame too large"
    );
    let mut jpeg = Vector::<u8>::new();
    let params = Vector::from_slice(&[imgcodecs::IMWRITE_JPEG_QUALITY, 80]);
    ensure!(
        imgcodecs::imencode(".jpg", &frame, &mut jpeg, &params)?,
        "Live JPEG encoding failed"
    );
    Ok(jpeg.to_vec())
}

#[cfg(not(feature = "vision-opencv"))]
pub(crate) fn capture(_: i32) -> Result<Vec<u8>> {
    bail!("Live camera requires the vision-opencv feature or a local camera callback")
}

/// Preflight compressed size and the SOF dimensions before queue admission.
/// The server still performs full image inspection before provider delivery.
pub(crate) fn check_jpeg(jpeg: &[u8]) -> Result<()> {
    ensure!(
        (4..=512 * 1024).contains(&jpeg.len())
            && jpeg.starts_with(&[0xff, 0xd8])
            && jpeg.ends_with(&[0xff, 0xd9]),
        "invalid Live JPEG envelope"
    );
    let mut rest = &jpeg[2..];
    while let [0xff, marker, hi, lo, data @ ..] = rest {
        if *marker == 0xff {
            rest = &rest[1..];
            continue;
        }
        let length = u16::from_be_bytes([*hi, *lo]) as usize;
        ensure!(
            (2..=data.len() + 2).contains(&length),
            "invalid Live JPEG segment"
        );
        match marker {
            0xc0..=0xc2 => {
                ensure!(length >= 8, "invalid Live JPEG dimensions");
                let h = u16::from_be_bytes([data[1], data[2]]);
                let w = u16::from_be_bytes([data[3], data[4]]);
                ensure!(
                    (1..=1280).contains(&h) && (1..=1280).contains(&w),
                    "Live JPEG exceeds 1280 per side"
                );
                return Ok(());
            }
            0xda | 0xd9 => break,
            _ => rest = &data[length - 2..],
        }
    }
    bail!("Live JPEG has no supported frame header")
}
