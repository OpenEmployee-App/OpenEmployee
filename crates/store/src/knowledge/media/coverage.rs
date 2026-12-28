use super::*;
use std::collections::HashMap;

/// A sampled frame is an instant, not the interval up to the next frame.
/// A missing truncation flag means that publication predated that metadata.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Coverage {
    Audio {
        intervals_ms: Vec<[u32; 2]>,
        gaps_ms: Vec<[u32; 2]>,
        truncated: Option<bool>,
    },
    Video {
        sample_times_ms: Vec<u32>,
        soundtrack_indexed: bool,
        truncated: Option<bool>,
    },
}

impl Coverage {
    pub fn from_segments(segments: &[Segment], truncated: bool) -> Option<Self> {
        Self::derive(segments.iter().map(|s| &s.locator), Some(truncated))
    }

    fn derive<'a>(
        locations: impl Iterator<Item = &'a Locator>,
        truncated: Option<bool>,
    ) -> Option<Self> {
        let (mut clips, mut frames) = (vec![], vec![]);
        for loc in locations {
            if !loc.valid() {
                return None;
            }
            match loc {
                Locator::Audio { start_ms, end_ms } => clips.push([*start_ms, *end_ms]),
                Locator::Video { at_ms } => frames.push(*at_ms),
                Locator::Image { .. } => return None,
            }
        }
        if !frames.is_empty() {
            frames.sort_unstable();
            frames.dedup();
            return clips.is_empty().then_some(Self::Video {
                sample_times_ms: frames,
                soundtrack_indexed: false,
                truncated,
            });
        }
        if clips.is_empty() {
            return None;
        }
        clips.sort_unstable();
        let mut intervals_ms: Vec<[u32; 2]> = vec![];
        let mut gaps_ms = vec![];
        for [start, end] in clips {
            if let Some(last) = intervals_ms.last_mut()
                && start <= last[1]
            {
                last[1] = last[1].max(end);
                continue;
            }
            let previous = intervals_ms.last().map_or(0, |range| range[1]);
            if start > previous {
                gaps_ms.push([previous, start]);
            }
            intervals_ms.push([start, end]);
        }
        Some(Self::Audio {
            intervals_ms,
            gaps_ms,
            truncated,
        })
    }
}

#[derive(FromRow)]
struct SampleSet {
    citation_id: Uuid,
    locators: Json<Vec<Locator>>,
    truncated: Option<bool>,
}

pub(super) async fn published(
    tx: &mut Tx<'_>,
    reader: Uuid,
    citations: &[Uuid],
) -> Result<HashMap<Uuid, Coverage>, Error> {
    if citations.is_empty() {
        return Ok(HashMap::new());
    }
    // Ranking returns at most two hits per source. Fetch every readable
    // sample in those exact revisions in one query, without reading vectors.
    let rows: Vec<SampleSet> = sqlx::query_as(include_str!("coverage.sql"))
        .bind(reader)
        .bind(citations)
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            Coverage::derive(row.locators.iter(), row.truncated)
                .map(|value| (row.citation_id, value))
        })
        .collect())
}
