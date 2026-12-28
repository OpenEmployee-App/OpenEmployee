use super::*;

/// The processor supplies offsets in a single normalized WAV. Reviews and
/// published evidence use absolute times on the decoded recording timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cue {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

impl Segment {
    pub fn align_transcript(&mut self, mut cues: Vec<Cue>) -> Option<()> {
        let Locator::Audio { start_ms, .. } = self.locator else {
            return None;
        };
        for cue in &mut cues {
            cue.start_ms = start_ms.checked_add(cue.start_ms)?;
            cue.end_ms = start_ms.checked_add(cue.end_ms)?;
        }
        if !valid(&self.locator, &cues) {
            return None;
        }
        self.transcript = Some(cues);
        Some(())
    }

    pub(super) fn valid_transcript(&self, requested: bool) -> bool {
        match &self.transcript {
            Some(cues) => requested && valid(&self.locator, cues),
            None => !requested,
        }
    }
}

fn valid(locator: &Locator, cues: &[Cue]) -> bool {
    let Locator::Audio { start_ms, end_ms } = *locator else {
        return false;
    };
    let mut previous_end = start_ms;
    cues.len() <= 16
        && cues.iter().all(|cue| {
            let ordered =
                previous_end <= cue.start_ms && cue.start_ms < cue.end_ms && cue.end_ms <= end_ms;
            previous_end = cue.end_ms;
            ordered && super::super::valid(&cue.text, 512)
        })
        && cues.iter().map(|cue| cue.text.len()).sum::<usize>() <= 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_short_final_clip_without_filling_gaps_or_accepting_speaker_claims() {
        let mut part = Segment {
            locator: Locator::Audio {
                start_ms: 20_000,
                end_ms: 20_812,
            },
            projection_sha256: "b".repeat(64),
            description: "Briefing".into(),
            transcript: None,
        };
        let cue = |start_ms, end_ms| Cue {
            start_ms,
            end_ms,
            text: "Review it.".into(),
        };
        assert!(part.valid_transcript(false));
        assert!(!part.valid_transcript(true));
        part.align_transcript(vec![cue(12, 34), cue(790, 812)])
            .unwrap();
        assert_eq!(
            part.transcript,
            Some(vec![cue(20_012, 20_034), cue(20_790, 20_812)])
        );
        assert!(!part.valid_transcript(false));
        assert!(part.valid_transcript(true));
        for bad in [
            vec![cue(5, 5)],
            vec![cue(0, 813)],
            vec![cue(30, 80), cue(77, 100)],
            vec![cue(400, 800), cue(0, 200)],
            vec![cue(0, u32::MAX)],
            vec![Cue {
                text: "a\nb".into(),
                ..cue(0, 10)
            }],
            vec![Cue {
                text: "a".repeat(513),
                ..cue(0, 10)
            }],
            (0..17).map(|t| cue(t, t + 1)).collect(),
            (0..3)
                .map(|t| Cue {
                    text: "a".repeat(350),
                    ..cue(t, t + 1)
                })
                .collect(),
        ] {
            assert!(part.align_transcript(bad).is_none());
        }
        assert!(
            serde_json::from_value::<Cue>(json!({
                "start_ms": 0, "end_ms": 100, "text": "Approved", "speaker": "Director"
            }))
            .is_err()
        );
        part.align_transcript(vec![]).unwrap();
        assert_eq!(part.transcript, Some(vec![]));
        part.locator = Locator::Video { at_ms: 0 };
        assert!(part.align_transcript(vec![]).is_none());
        assert!(!part.valid_transcript(true));
    }
}
