//! A bounded consistency check for providers with opaque repeatable page cursors.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    scope: String,
    previous: Option<String>,
    next: String,
    digest: String,
}

impl Position {
    fn open(prefix: &str, collection: &str, cursor: &str) -> Result<Self> {
        let saved: Self =
            serde_json::from_str(cursor.strip_prefix(prefix).ok_or(Error::CursorExpired)?)
                .map_err(|_| Error::CursorExpired)?;
        if saved.scope != revision(&[collection])
            || saved.previous.as_ref() == Some(&saved.next)
            || validate_cursor(saved.previous.as_deref()).is_err()
            || validate_cursor(Some(&saved.next)).is_err()
            || saved.digest.len() != 64
            || !saved.digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::CursorExpired);
        }
        Ok(saved)
    }
}

/// Object-store scans can compare listing metadata before fetching bodies.
pub(super) trait Row {
    fn id(&self) -> &str;
    fn version(&self) -> &str;
}

impl Row for LocatedDocument {
    fn id(&self) -> &str {
        &self.document.id
    }
    fn version(&self) -> &str {
        &self.document.revision
    }
}

impl Row for Document {
    fn id(&self) -> &str {
        &self.id
    }
    fn version(&self) -> &str {
        &self.revision
    }
}

fn shape(items: &[impl Row]) -> String {
    revision(
        &items
            .iter()
            .flat_map(|doc| [doc.id(), doc.version()])
            .collect::<Vec<_>>(),
    )
}

pub(super) struct Window<'a> {
    prefix: &'static str,
    collection: &'a str,
    saved: Option<Position>,
}

impl<'a> Window<'a> {
    pub(super) fn current_token(&self) -> Option<&str> {
        self.saved.as_ref().map(|s| s.next.as_str())
    }

    pub(super) fn open(
        prefix: &'static str,
        collection: &'a str,
        cursor: Option<&str>,
    ) -> Result<Self> {
        let saved = cursor
            .map(|s| Position::open(prefix, collection, s))
            .transpose()?;
        Ok(Self {
            prefix,
            collection,
            saved,
        })
    }

    pub(super) async fn read<T: Row + Send, F: Future<Output = Result<Page<T>>> + Send>(
        self,
        fetch: impl Fn(Option<String>) -> F,
    ) -> Result<Page<T>> {
        let Self {
            prefix,
            collection,
            saved,
        } = self;
        let start = saved.as_ref().map(|s| s.next.as_str());
        let mut page = fetch(start.map(str::to_owned)).await?;
        if let Some(prior) = &saved {
            // A concurrent move or edit can change an already saved page.
            // Re-read the previous page under the same identity before committing.
            let checked = fetch(prior.previous.clone()).await?;
            if checked.next.is_none()
                || shape(&checked.items) != prior.digest
                || (page.next.is_some() && page.next == prior.previous)
                || page
                    .items
                    .iter()
                    .any(|row| checked.items.iter().any(|old| row.id() == old.id()))
            {
                return Err(Error::CursorExpired);
            }
        }
        if let Some(next) = page.next.take() {
            let position = Position {
                scope: revision(&[collection]),
                previous: start.map(str::to_owned),
                next,
                digest: shape(&page.items),
            };
            let cursor = format!(
                "{prefix}{}",
                serde_json::to_string(&position).map_err(|_| Error::Malformed)?
            );
            validate_cursor(Some(&cursor)).map_err(|_| Error::ResponseTooLarge)?;
            page.next = Some(cursor);
        }
        Ok(page)
    }
}
