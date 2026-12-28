use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::Cursor;

// Re-encode a single raster frame so markup, metadata and trailing bytes do
// not reach either the sign-in page or external recipients.
pub(super) fn normalize(encoded: &str) -> anyhow::Result<String> {
    let data = STANDARD.decode(encoded)?;
    ensure!(data.len() <= 65_536);
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_limits(png::Limits {
        bytes: 4 * 1024 * 1024,
    });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let info = reader.info();
    ensure!(info.animation_control.is_none() && info.width <= 512 && info.height <= 512);
    let mut pixels = vec![0; reader.output_buffer_size().context("logo dimensions")?];
    let frame = reader.next_frame(&mut pixels)?;
    let mut result = Vec::new();
    let mut encoder = png::Encoder::new(&mut result, frame.width, frame.height);
    encoder.set_color(frame.color_type);
    encoder.set_depth(frame.bit_depth);
    encoder
        .write_header()?
        .write_image_data(&pixels[..frame.buffer_size()])?;
    ensure!(result.len() <= 65_536);
    Ok(STANDARD.encode(result))
}
