use super::{FOLLOW_UP, FRAME, INTRODUCTION, RATE};
use anyhow::{Result, ensure};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

const MAX_SAMPLES: usize = RATE as usize * 6;
const QUIET: usize = 35;

// Each local processor accepts one bounded request on its own socket.
// Never pass a URL, meeting credentials or task context to either one.
async fn exchange(path: &Path, request: &[u8], limit: usize) -> Result<Vec<u8>> {
    timeout(Duration::from_secs(2), async {
        let mut socket = UnixStream::connect(path).await?;
        socket.write_u32(request.len() as u32).await?;
        socket.write_all(request).await?;
        let len = socket.read_u32().await? as usize;
        ensure!((1..=limit).contains(&len), "invalid speech response");
        let mut bytes = vec![0; len];
        socket.read_exact(&mut bytes).await?;
        Ok(bytes)
    })
    .await?
}

pub async fn synthesize(path: &Path, promise: bool) -> Result<Vec<i16>> {
    let line = if promise { FOLLOW_UP } else { INTRODUCTION };
    let bytes = exchange(path, line.as_bytes(), MAX_SAMPLES * 2).await?;
    ensure!(
        bytes.len().is_multiple_of(FRAME * 2),
        "incomplete audio frame"
    );
    Ok(bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect())
}

pub async fn recognize(path: &Path, pcm: Vec<i16>) -> Result<String> {
    ensure!(pcm.len() <= MAX_SAMPLES, "utterance too long");
    let bytes: Vec<u8> = pcm.into_iter().flat_map(i16::to_le_bytes).collect();
    let text = String::from_utf8(exchange(path, &bytes, 2000).await?)?;
    ensure!(
        !text.trim().is_empty() && !text.chars().any(char::is_control),
        "invalid transcript"
    );
    Ok(text)
}

#[derive(Default)]
pub struct Turn {
    samples: Vec<i16>,
    quiet: usize,
    overlapped: bool,
}

impl Turn {
    pub fn recording(&self) -> bool {
        !self.samples.is_empty()
    }
    pub fn mark_overlap(&mut self) {
        self.overlapped = true;
    }
    pub fn take_overlap(&mut self) -> bool {
        std::mem::take(&mut self.overlapped)
    }

    pub fn hear(&mut self, data: &[i16], capture: bool) -> (bool, Option<Vec<i16>>) {
        let voice = data
            .iter()
            .filter(|s| s.unsigned_abs() > 550)
            .take(5)
            .count()
            >= 5;
        if voice {
            self.quiet = 0;
        } else {
            self.quiet += 1;
        }
        if capture && (voice || !self.samples.is_empty()) {
            self.samples.extend_from_slice(data);
        }
        let complete =
            !self.samples.is_empty() && (self.quiet >= QUIET || self.samples.len() >= MAX_SAMPLES);
        (voice, complete.then(|| std::mem::take(&mut self.samples)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_never_creates_a_clip_and_listening_alone_never_buffers_voice() {
        let mut turn = Turn::default();
        for _ in 0..1000 {
            assert_eq!(turn.hear(&[0; FRAME], true), (false, None));
            assert_eq!(turn.hear(&[1500; FRAME], false), (true, None));
        }
        assert!(turn.samples.is_empty());
        assert!(turn.hear(&[1000; FRAME], true).0);
        for _ in 1..QUIET {
            assert_eq!(turn.hear(&[0; FRAME], true), (false, None));
        }
        let (_, clip) = turn.hear(&[0; FRAME], true);
        assert_eq!(clip.unwrap().len(), (QUIET + 1) * FRAME);
        for _ in 1..MAX_SAMPLES / FRAME {
            assert!(turn.hear(&[1000; FRAME], true).1.is_none());
        }
        assert_eq!(
            turn.hear(&[1000; FRAME], true).1.unwrap().len(),
            MAX_SAMPLES
        );
    }
}
