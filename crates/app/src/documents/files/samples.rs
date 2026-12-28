//! The source reader is the only process that decodes uploaded media.
//! Return normalized samples and their locators, never the original container.
use super::{
    media::tool,
    process::{exchange, pipe, pipe_prefix},
    *,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::media::Locator;
use serde::{Deserialize, Serialize};

pub(crate) const FORMATS: &[&str] = &[
    "jpg", "jpeg", "png", "pdf", "wav", "flac", "mp3", "ogg", "mp4", "webm",
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sample {
    pub locator: Locator,
    pub data: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Projection {
    pub samples: Vec<Sample>,
    pub truncated: bool,
}

pub(crate) async fn read(format: &str, bytes: Vec<u8>) -> anyhow::Result<Projection> {
    ensure!(FORMATS.contains(&format));
    let out = exchange(format!("mm:{format}"), bytes).await?;
    let result: Projection = serde_json::from_slice(&out)?;
    ensure!((1..=20).contains(&result.samples.len()));
    for (i, sample) in result.samples.iter().enumerate() {
        ensure!(sample.locator.valid());
        let normalized = STANDARD.decode(&sample.data)?;
        ensure!(normalized.len() <= 512 * 1024);
        match (&sample.locator, format) {
            (Locator::Image { page, .. }, "pdf" | "png" | "jpg" | "jpeg") => {
                ensure!(
                    page.is_some() == (format == "pdf")
                        && normalized.starts_with(b"\x89PNG\r\n\x1a\n")
                );
            }
            (Locator::Video { at_ms }, "mp4" | "webm") => {
                ensure!(*at_ms == i as u32 * 5000 && normalized.starts_with(b"\x89PNG\r\n\x1a\n"));
            }
            (Locator::Audio { start_ms, .. }, "mp3" | "ogg" | "wav" | "flac") => {
                ensure!(
                    *start_ms == i as u32 * 10000
                        && normalized.starts_with(b"RIFF")
                        && normalized.get(8..12) == Some(b"WAVE")
                );
            }
            _ => anyhow::bail!("invalid sample source"),
        }
    }
    Ok(result)
}

pub(super) fn project(format: &str, bytes: &[u8]) -> anyhow::Result<Projection> {
    ensure!((1..=MAX_BYTES).contains(&bytes.len()) && FORMATS.contains(&format));
    let mut projection = Projection::default();
    if format == "pdf" {
        ensure!(bytes.starts_with(b"%PDF-"));
        let mut info = tool("pdfinfo", 6);
        info.arg("-");
        let info = String::from_utf8(pipe(info, bytes, 128 * 1024)?)?;
        let count: u32 = info
            .lines()
            .find_map(|line| line.strip_prefix("Pages:"))
            .context("page count")?
            .trim()
            .parse()?;
        for page in 1..=count.min(4) {
            let mut render = tool("pdftoppm", 6);
            let n = page.to_string();
            render.args([
                "-q",
                "-scale-to",
                "320",
                "-f",
                &n,
                "-l",
                &n,
                "-singlefile",
                "-",
            ]);
            let ppm = pipe(render, bytes, 320 * 320 * 3 + 128)?;
            let mut data = ppm.as_slice();
            let image = picture(&mut data)?;
            ensure!(data.is_empty());
            image.regions(Some(page), &mut projection)?;
        }
        projection.truncated = count > 4;
    } else {
        let demuxer = match format {
            "jpg" | "jpeg" if bytes.starts_with(b"\xff\xd8\xff") => "jpeg_pipe",
            "png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => "png_pipe",
            "mp4" if bytes.get(4..8) == Some(b"ftyp") => "mov",
            "webm" if bytes.starts_with(b"\x1aE\xdf\xa3") => "matroska",
            "wav" if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") => "wav",
            "flac" if bytes.starts_with(b"fLaC") => "flac",
            "ogg" if bytes.starts_with(b"OggS") => "ogg",
            "mp3" if bytes.starts_with(b"ID3") || bytes.starts_with(b"\xff") => "mp3",
            _ => anyhow::bail!("unsupported media or signature"),
        };
        let mut command = tool("ffmpeg", 25);
        command.args([
            "-nostdin",
            "-v",
            "error",
            "-max_alloc",
            "134217728",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-protocol_whitelist",
            "pipe",
            "-f",
            demuxer,
            "-i",
            "pipe:0",
            "-map_metadata",
            "-1",
            "-sn",
            "-dn",
        ]);
        if matches!(format, "wav" | "mp3" | "ogg" | "flac") {
            command.args([
                "-map", "0:a:0", "-vn", "-t", "61", "-ac", "1", "-ar", "16000", "-f", "s16le",
                "pipe:1",
            ]);
            let (pcm, early) = pipe_prefix(command, bytes, 61 * 32000)?;
            audio(&pcm, &mut projection)?;
            projection.truncated |= early;
        } else {
            let video = matches!(format, "mp4" | "webm");
            let scale =
                "scale=320:320:force_original_aspect_ratio=decrease:flags=area,format=rgb24";
            let filter = if video {
                format!("fps=1/5:start_time=0:round=up:eof_action=pass,{scale}")
            } else {
                scale.into()
            };
            command.args([
                "-map",
                "0:v:0",
                "-an",
                "-vf",
                &filter,
                "-frames:v",
                if video { "9" } else { "1" },
                "-threads",
                "1",
                "-c:v",
                "ppm",
                "-f",
                "image2pipe",
                "pipe:1",
            ]);
            let (ppm, early) = pipe_prefix(command, bytes, 9 * (320 * 320 * 3 + 128))?;
            projection.truncated |= early;
            let mut data = ppm.as_slice();
            if video {
                while !data.is_empty() {
                    let frame = picture(&mut data)?;
                    let index = projection.samples.len();
                    if index == 8 {
                        projection.truncated = true;
                        break;
                    }
                    projection.samples.push(Sample {
                        locator: Locator::Video {
                            at_ms: index as u32 * 5000,
                        },
                        data: frame.encode(0, 0, frame.width, frame.height)?,
                    });
                }
            } else {
                picture(&mut data)?.regions(None, &mut projection)?;
                ensure!(data.is_empty());
            }
        }
    }
    ensure!(!projection.samples.is_empty(), "no usable media samples");
    Ok(projection)
}

struct Picture<'a> {
    width: usize,
    height: usize,
    rgb: &'a [u8],
}

fn picture<'a>(data: &mut &'a [u8]) -> anyhow::Result<Picture<'a>> {
    let mut header = data.splitn(4, |b| *b == b'\n');
    ensure!(header.next() == Some(b"P6".as_slice()));
    let mut size = std::str::from_utf8(header.next().context("size")?)?.split_whitespace();
    let width: usize = size.next().context("width")?.parse()?;
    let height: usize = size.next().context("height")?.parse()?;
    ensure!((1..=320).contains(&width) && (1..=320).contains(&height) && size.next().is_none());
    ensure!(header.next() == Some(b"255".as_slice()));
    let (rgb, rest) = header
        .next()
        .context("pixels")?
        .split_at_checked(width * height * 3)
        .context("truncated pixels")?;
    *data = rest;
    Ok(Picture { width, height, rgb })
}

impl Picture<'_> {
    fn encode(&self, x: usize, y: usize, w: usize, h: usize) -> anyhow::Result<String> {
        let mut rgb = Vec::with_capacity(w * h * 3);
        for row in y..y + h {
            let start = (row * self.width + x) * 3;
            rgb.extend_from_slice(&self.rgb[start..start + w * 3]);
        }
        let mut image = Vec::new();
        let mut encoder = png::Encoder::new(&mut image, w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&rgb)?;
        Ok(STANDARD.encode(image))
    }

    fn regions(&self, page: Option<u32>, out: &mut Projection) -> anyhow::Result<()> {
        let w = self.width;
        let h = self.height;
        let mut regions = vec![(0, 0, w, h)];
        if w >= 2 && h >= 2 {
            for (x, width) in [(0, w / 2), (w / 2, w - w / 2)] {
                for (y, height) in [(0, h / 2), (h / 2, h - h / 2)] {
                    regions.push((x, y, width, height));
                }
            }
        }
        for (x, y, width, height) in regions {
            out.samples.push(Sample {
                locator: Locator::Image {
                    page,
                    canvas: [w as u32, h as u32],
                    region: [x as u32, y as u32, width as u32, height as u32],
                },
                data: self.encode(x, y, width, height)?,
            });
        }
        Ok(())
    }
}

fn audio(pcm: &[u8], out: &mut Projection) -> anyhow::Result<()> {
    ensure!(!pcm.is_empty() && pcm.len().is_multiple_of(2));
    out.truncated = pcm.len() > 60 * 32000;
    for (i, chunk) in pcm.chunks(10 * 32000).take(6).enumerate() {
        let mut wav = Vec::with_capacity(chunk.len() + 44);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + chunk.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&32000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        wav.extend_from_slice(chunk);
        let start_ms = i as u32 * 10000;
        out.samples.push(Sample {
            locator: Locator::Audio {
                start_ms,
                end_ms: start_ms + (chunk.len() as u32).div_ceil(32),
            },
            data: STANDARD.encode(wav),
        });
    }
    Ok(())
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    #[test]
    fn odd_image_regions_are_disjoint_and_audio_has_real_sample_bounds() {
        let mut data = b"P6\n3 3\n255\n012345678901234567890123456".as_slice();
        let mut out = Projection::default();
        picture(&mut data)
            .unwrap()
            .regions(Some(2), &mut out)
            .unwrap();
        assert!(data.is_empty());
        assert_eq!(out.samples.len(), 5);
        assert_eq!(
            out.samples[4].locator,
            Locator::Image {
                page: Some(2),
                canvas: [3, 3],
                region: [1, 1, 2, 2]
            }
        );
        assert!(picture(&mut b"P6\n3 3\n255\n01".as_slice()).is_err());
        let mut audio_out = Projection::default();
        audio(&vec![0; 320002], &mut audio_out).unwrap();
        assert_eq!(
            audio_out.samples[1].locator,
            Locator::Audio {
                start_ms: 10000,
                end_ms: 10001
            }
        );
        assert!(audio(&[1], &mut audio_out).is_err());
        assert!(project("mp4", b"#EXTM3U").is_err());
    }
}
