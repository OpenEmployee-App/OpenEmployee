use anyhow::{Result, ensure};
use openemployee_livekit::{Admission, visit};
use std::io::Write;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::sync::oneshot;
use tokio::time::{Duration, timeout};

// The host renews permission over the pipe. EOF, a stalled host or a
// different command ends the visit even if the room connection survives.
async fn control_lost(
    mut reader: impl AsyncRead + Unpin,
    deadline: Duration,
    mut release: Option<oneshot::Sender<()>>,
) {
    loop {
        match timeout(deadline, reader.read_u8()).await {
            Ok(Ok(b'+')) => {}
            Ok(Ok(b'!')) if release.take().is_some_and(|tx| tx.send(()).is_ok()) => {}
            _ => return,
        }
    }
}

async fn run() -> Result<()> {
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut packet = zeroize::Zeroizing::new(Vec::new());
    (&mut reader)
        .take(16384)
        .read_until(b'\n', &mut packet)
        .await?;
    ensure!(packet.last() == Some(&b'\n'), "incomplete admission");
    let admission: Admission = serde_json::from_slice(&packet)?;
    drop(packet);
    let output = |event| {
        let mut stream = std::io::stdout().lock();
        serde_json::to_writer(&mut stream, &event)?;
        stream.write_all(b"\n")?;
        stream.flush()?;
        Ok(())
    };
    let (tx, rx) = oneshot::channel();
    let release = admission.promise.is_some().then_some(tx);
    visit(
        admission,
        output,
        control_lost(reader, Duration::from_millis(1500), release),
        rx,
    )
    .await
}

#[tokio::main(worker_threads = 2)]
async fn main() {
    if run().await.is_err() {
        eprintln!("Meeting transport stopped.");
        std::process::exit(1);
    }
    // Tokio implements stdin with a blocking reader. A stalled supervisor
    // must not keep the runtime (and its room connection) alive at shutdown.
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, duplex};

    #[tokio::test]
    async fn only_one_bound_speech_release_is_accepted() {
        let (mut host, child) = duplex(32);
        let (tx, rx) = oneshot::channel();
        let watch = tokio::spawn(control_lost(child, Duration::from_secs(2), Some(tx)));
        host.write_all(b"+!+!").await.unwrap();
        timeout(Duration::from_secs(1), rx).await.unwrap().unwrap();
        timeout(Duration::from_secs(1), watch)
            .await
            .unwrap()
            .unwrap();
        let (mut host, child) = duplex(32);
        host.write_all(b"!").await.unwrap();
        timeout(
            Duration::from_secs(1),
            control_lost(child, Duration::from_secs(2), None),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn supervisor_must_send_only_fresh_pulses() {
        for end in [None, Some(b'?'), Some(b'+')] {
            let (mut host, child) = duplex(32);
            host.write_all(b"++").await.unwrap();
            let mut watch = tokio::spawn(control_lost(child, Duration::from_millis(80), None));
            assert!(
                timeout(Duration::from_millis(10), &mut watch)
                    .await
                    .is_err()
            );
            if let Some(byte) = end {
                host.write_u8(byte).await.unwrap();
            } else {
                drop(host);
            }
            timeout(Duration::from_secs(1), watch)
                .await
                .unwrap()
                .unwrap();
        }
    }
}
