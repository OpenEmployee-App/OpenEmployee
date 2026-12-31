//! The media process connects only to its operator's own LiveKit origin.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use url::Url;
use uuid::Uuid;

mod audio;
#[cfg(test)]
mod room_tests;
mod transport;
pub use transport::{microphone, send, visit};

pub const INTRODUCTION: &str = "Hello. I am an AI employee.";
pub const FOLLOW_UP: &str = "I will prepare a written update within 24 hours.";
pub const RATE: u32 = 16000;
pub const FRAME: usize = 160;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Promise {
    pub recipient: String,
    pub words: String,
}

// Only the trusted broker writes this envelope to an anonymous pipe.
// It contains a short-lived room token, never an API signing secret.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Admission {
    pub endpoint: String,
    pub room: String,
    pub principal: Uuid,
    pub seconds: u64,
    pub listen: bool,
    pub speak: bool,
    pub present: bool,
    pub recognize: Option<PathBuf>,
    pub synthesize: Option<PathBuf>,
    pub promise: Option<Promise>,
    pub token: String,
}

impl Admission {
    pub fn validate(&self) -> Result<()> {
        validate_origin(&self.endpoint)?;
        ensure!(
            !self.principal.is_nil()
                && (1..=3600).contains(&self.seconds)
                && (1..=8192).contains(&self.token.len()),
            "invalid visit"
        );
        ensure!(
            (1..=128).contains(&self.room.len())
                && self.room.trim() == self.room
                && self
                    .room
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-. ".contains(&c)),
            "invalid room"
        );
        ensure!(
            !self.present && (self.listen || self.speak),
            "unsupported media grant"
        );
        ensure!(
            self.listen || self.recognize.is_none(),
            "transcription requires listening"
        );
        ensure!(
            self.speak == self.synthesize.is_some(),
            "speech requires a separate synthesizer"
        );
        for path in self.synthesize.iter().chain(self.recognize.iter()) {
            ensure!(path.is_absolute(), "invalid processor path");
        }
        if let Some(promise) = &self.promise {
            ensure!(
                self.listen
                    && self.speak
                    && promise.words == FOLLOW_UP
                    && (1..=128).contains(&promise.recipient.len())
                    && promise.recipient.as_bytes()[0].is_ascii_alphanumeric()
                    && promise
                        .recipient
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"@._:-".contains(&c)),
                "invalid follow-up grant"
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Joined,
    Heard,
    Started,
    Interrupted,
    Finished,
    Reconnecting,
    Reconnected,
    PromiseReady {
        recipient: String,
        room_sid: String,
        participant_sid: String,
    },
    PromiseSubmitted,
    Transcript {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        participant_sid: Option<String>,
        #[serde(default)]
        overlap: bool,
    },
}

pub fn validate_origin(endpoint: &str) -> Result<()> {
    let url = Url::parse(endpoint)?;
    ensure!(
        url.host_str().is_some()
            && (url.scheme() == "wss"
                || (url.scheme() == "ws" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/"
            && endpoint == url.origin().ascii_serialization(),
        "expected a secure LiveKit server origin"
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn admission_requires_an_exact_origin_and_independent_media_grants() {
    for endpoint in [
        "ws://rooms.example",
        "wss://user@rooms.example",
        "https://rooms.example",
        "wss://rooms.example/path",
        "wss://rooms.example?redirect=1",
        "wss://rooms.example#room",
        "ws://127.1",
        "wss://rooms.example/../",
    ] {
        assert!(validate_origin(endpoint).is_err(), "{endpoint}");
    }
    let mut grant = Admission {
        endpoint: "wss://rooms.example".into(),
        room: "planning".into(),
        principal: Uuid::new_v4(),
        seconds: 60,
        listen: true,
        speak: false,
        present: false,
        recognize: None,
        synthesize: None,
        promise: None,
        token: "fixture".into(),
    };
    grant.validate().unwrap();
    grant.present = true;
    assert!(grant.validate().is_err());
    grant.present = false;
    grant.listen = false;
    assert!(grant.validate().is_err());
    grant.speak = true;
    assert!(grant.validate().is_err());
    grant.synthesize = Some("/run/voice".into());
    grant.validate().unwrap();
    grant.recognize = Some("/run/recognize".into());
    assert!(grant.validate().is_err());
    grant.listen = true;
    grant.validate().unwrap();
    grant.recognize = Some("relative".into());
    assert!(grant.validate().is_err());
    grant.recognize = None;
    grant.promise = Some(Promise {
        recipient: "colleague".into(),
        words: FOLLOW_UP.into(),
    });
    grant.validate().unwrap();
    grant.listen = false;
    assert!(grant.validate().is_err());
    grant.listen = true;
    grant.promise.as_mut().unwrap().words = "Read arbitrary content".into();
    assert!(grant.validate().is_err());
    grant.promise = None;
    grant.token.clear();
    assert!(grant.validate().is_err());
}
