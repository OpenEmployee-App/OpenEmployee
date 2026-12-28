use super::process::pipe;
use super::*;
use std::{collections::BTreeMap, path::Path, process::Command};

// Only fixed, operator-installed executables run in the isolated reader.
// A filename, URL, model flag or shell snippet never comes from the upload.
pub(super) fn tool(program: &str, seconds: u32) -> Command {
    let mut command = Command::new("/usr/bin/prlimit");
    command
        .env_clear()
        .args(["--core=0", "--as=2147483648", "--fsize=0", "--"])
        .args(["/usr/bin/timeout", "-k", "1s", &format!("{seconds}s")]);
    let mounted = format!("/opt/reader/usr/bin/{program}");
    if Path::new(&mounted).is_file() {
        command
            .arg(mounted)
            .env("LD_LIBRARY_PATH", "/opt/reader/usr/lib/x86_64-linux-gnu")
            .env(
                "TESSDATA_PREFIX",
                "/opt/reader/usr/share/tesseract-ocr/5/tessdata",
            );
        let backend = "/opt/reader/usr/lib/x86_64-linux-gnu/ggml/backends0/libggml-cpu-x64.so";
        if Path::new(backend).is_file() {
            command.env("GGML_BACKEND_PATH", backend);
        }
    } else {
        command.arg(format!("/usr/bin/{program}"));
    }
    command
        .env("OMP_THREAD_LIMIT", "2")
        .env("OMP_NUM_THREADS", "2");
    command
}

pub(super) fn pdf(bytes: &[u8], out: &mut Records) -> anyhow::Result<()> {
    ensure!(bytes.starts_with(b"%PDF-"));
    let mut command = tool("pdftotext", 6);
    command.args(["-q", "-enc", "UTF-8", "-f", "1", "-l", "17", "-", "-"]);
    let native = String::from_utf8(pipe(command, bytes, 2 * 1024 * 1024)?)?;
    let mut scans = 0;
    for (index, text) in native.split_terminator('\x0c').enumerate() {
        if index == 16 {
            out.warn(Warning::PageLimit);
            break;
        }
        let page = index + 1;
        if !text.trim().is_empty() {
            out.text(Method::PdfText, format!("Page {page}"), text.trim().into());
        } else if scans < 4 {
            scans += 1;
            let mut render = tool("pdftoppm", 6);
            let n = page.to_string();
            render.args([
                "-q",
                "-png",
                "-scale-to",
                "2304",
                "-f",
                &n,
                "-l",
                &n,
                "-singlefile",
                "-",
            ]);
            let before = out.result.records.len();
            let result = pipe(render, bytes, 16 * 1024 * 1024)
                .and_then(|png| ocr("png", &png, Some(page as u32), out));
            if result.is_err() || before == out.result.records.len() {
                out.warn(Warning::MissingPage)
            }
        } else {
            out.warn(Warning::PageLimit)
        }
        if out.full {
            break;
        }
    }
    Ok(())
}

pub(super) fn ocr(
    kind: &str,
    bytes: &[u8],
    page: Option<u32>,
    out: &mut Records,
) -> anyhow::Result<()> {
    ensure!(match kind {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpeg" | "jpg" => bytes.starts_with(b"\xff\xd8\xff"),
        "tiff" | "tif" => bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*"),
        _ => false,
    });
    let language = std::env::var("OPENEMPLOYEE_OCR_LANGUAGES").unwrap_or_else(|_| "eng".into());
    ensure!(
        language.len() <= 64
            && language.split('+').all(|tag| !tag.is_empty()
                && tag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    );
    let mut reader = tool("tesseract", 10);
    reader.args(["stdin", "stdout", "-l", &language, "tsv"]);
    let text = String::from_utf8(pipe(reader, bytes, 4 * 1024 * 1024)?)?;
    lines(&text, page, out)
}

struct Line {
    text: String,
    confidence: u8,
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

fn lines(tsv: &str, pdf_page: Option<u32>, out: &mut Records) -> anyhow::Result<()> {
    let mut lines: BTreeMap<(u32, u32, u32, u32), Line> = BTreeMap::new();
    for row in tsv.lines().skip(1) {
        let c: Vec<_> = row.splitn(12, '\t').collect();
        ensure!(c.len() == 12);
        if c[0] != "5" || c[11].trim().is_empty() {
            continue;
        }
        let conf = c[10].parse::<f32>()?;
        ensure!((0.0..=100.0).contains(&conf));
        let number = |i: usize| c[i].parse::<u32>();
        let page = pdf_page.unwrap_or(number(1)?);
        let key = (page, number(2)?, number(3)?, number(4)?);
        let (x, y, w, h) = (number(6)?, number(7)?, number(8)?, number(9)?);
        ensure!(w > 0 && h > 0 && page > 0);
        let (right, bottom) = (
            x.checked_add(w).context("invalid OCR box")?,
            y.checked_add(h).context("invalid OCR box")?,
        );
        let line = lines.entry(key).or_insert_with(|| Line {
            text: String::new(),
            confidence: 100,
            left: x,
            top: y,
            right,
            bottom,
        });
        line.confidence = line.confidence.min(conf.floor() as u8);
        line.left = line.left.min(x);
        line.top = line.top.min(y);
        line.right = line.right.max(right);
        line.bottom = line.bottom.max(bottom);
        if !line.text.is_empty() {
            line.text.push(' ')
        }
        line.text.push_str(c[11].trim());
        if lines.len() > 2048 {
            out.warn(Warning::RecordLimit);
            break;
        }
    }
    for ((page, block, para, index), line) in lines {
        let locator = format!("Page {page} / block {block} / paragraph {para} / line {index}");
        let mut item = Fragment::new(Method::Ocr, locator, line.text);
        item.confidence_percent = Some(line.confidence);
        item.region = Some([
            line.left,
            line.top,
            line.right - line.left,
            line.bottom - line.top,
        ]);
        if line.confidence < 80 {
            out.warn(Warning::LowConfidence)
        }
        out.push(item);
    }
    Ok(())
}

pub(super) fn audio(kind: &str, bytes: &[u8], out: &mut Records) -> anyhow::Result<()> {
    ensure!(match kind {
        "wav" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE"),
        "mp3" =>
            bytes.starts_with(b"ID3")
                || (bytes.len() > 1 && bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0),
        "flac" => bytes.starts_with(b"fLaC"),
        "ogg" => bytes.starts_with(b"OggS"),
        _ => false,
    });
    let mut reader = tool("whisper-cli", 60);
    reader.args([
        "--threads",
        "2",
        "--no-gpu",
        "--no-prints",
        "--language",
        "auto",
        "--model",
        "/opt/whisper.bin",
        "--output-json",
        "--output-file",
        "-",
        "--file",
        "-",
    ]);
    let stream = pipe(reader, bytes, 4 * 1024 * 1024)?;
    segments(&serde_json::from_slice(&stream)?, out)
}

fn segments(result: &serde_json::Value, out: &mut Records) -> anyhow::Result<()> {
    let segments = result["transcription"]
        .as_array()
        .context("missing transcript")?;
    out.warn(Warning::MachineTranscript);
    let mut last = 0;
    for segment in segments {
        let t = |field: &str| {
            segment["offsets"][field]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .context("invalid offset")
        };
        let (from, to) = (t("from")?, t("to")?);
        ensure!(to > from && from >= last);
        last = from;
        let text = segment["text"]
            .as_str()
            .context("no text")?
            .trim()
            .to_owned();
        let mut part = Fragment::new(
            Method::Transcription,
            format!("Recording / {from}-{to} ms"),
            text,
        );
        part.time_ms = Some([from, to]);
        out.push(part);
        if out.full {
            break;
        }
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
    use serde_json::json;

    #[test]
    fn ocr_preserves_the_page_and_lowest_confidence_in_a_line() {
        let mut out = Records::default();
        let sample = concat!(
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
            "5\t1\t2\t1\t1\t1\t10\t30\t40\t15\t96.1\tLoan\n",
            "5\t1\t2\t1\t1\t2\t60\t28\t65\t18\t59.7\tform\n",
            "5\t1\t2\t1\t2\t1\t10\t60\t45\t15\t90\tsigned\n"
        );
        lines(sample, Some(6), &mut out).unwrap();
        let first = &out.result.records[0];
        assert_eq!(first.text, "Loan form");
        assert_eq!(first.confidence_percent, Some(59));
        assert_eq!(first.region, Some([10, 28, 115, 18]));
        assert!(first.locator.starts_with("Page 6 /"));
        assert_eq!(out.result.records.len(), 2);
        assert_eq!(out.result.warnings, [Warning::LowConfidence]);
        assert!(
            lines(
                &sample.replace("59.7", "NaN"),
                None,
                &mut Records::default()
            )
            .is_err()
        );
    }

    #[test]
    fn transcripts_are_timed_machine_evidence_not_speaker_authority() {
        let mut out = Records::default();
        let mut response = json!({"transcription":[
            {"offsets":{"from":12,"to":530},"text":" Signed. ","speaker":"CEO"},
            {"offsets":{"from":540,"to":950},"text":"Delivery on Wednesday."}]});
        segments(&response, &mut out).unwrap();
        assert_eq!(out.result.records[0].time_ms, Some([12, 530]));
        assert_eq!(out.result.records[1].locator, "Recording / 540-950 ms");
        assert_eq!(out.result.warnings, [Warning::MachineTranscript]);
        assert!(!serde_json::to_string(&out.result).unwrap().contains("CEO"));
        response["transcription"][1]["offsets"]["to"] = json!(533);
        assert!(segments(&response, &mut Records::default()).is_err());
        assert!(audio("wav", b"not a recording", &mut Records::default()).is_err());
    }
}
