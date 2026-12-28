use super::*;

pub(super) fn number(s: &str) -> Result<u64> {
    s.parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == s)
        .ok_or(Error::InvalidInput)
}

pub(super) fn id(row: &Value, key: &str) -> Result<String> {
    record_sync::clean(row)?;
    Ok(row[key]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?
        .to_string())
}

pub(super) struct Topic {
    pub id: String,
    listing: String,
}

impl scan_window::Row for Topic {
    fn id(&self) -> &str {
        &self.id
    }
    fn version(&self) -> &str {
        &self.listing
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cursor {
    pub page: u32,
    offset: usize,
    digest: String,
}
impl Cursor {
    pub(super) fn parse(value: Option<&str>, first: u32) -> Result<Self> {
        match value {
            None => Ok(Self {
                page: first,
                offset: 0,
                digest: String::new(),
            }),
            Some(s) => {
                let c: Self = serde_json::from_str(s).map_err(|_| Error::InvalidInput)?;
                if c.page < first || c.offset > 1000 {
                    return Err(Error::InvalidInput);
                }
                Ok(c)
            }
        }
    }

    // A topic list can reorder on every reply. Restart a page if any ID
    // changed before hydrating its remaining four-at-a-time batch.
    pub(super) fn batch(self, rows: &[Value], key: &str, more: bool) -> Result<Page<Topic>> {
        if rows.len() > 1000 || (more && rows.is_empty()) {
            return Err(Error::Malformed);
        }
        let ids = rows
            .iter()
            .map(|r| id(r, key))
            .collect::<Result<Vec<_>>>()?;
        let mut seen = std::collections::BTreeSet::new();
        if ids.iter().any(|id| !seen.insert(id)) {
            return Err(Error::Malformed);
        }
        let digest = revision(&[&ids.join(","), if more { "more" } else { "last" }]);
        if self.offset != 0 && self.digest != digest {
            return Err(Error::CursorExpired);
        }
        let items = ids
            .get(self.offset..)
            .ok_or(Error::CursorExpired)?
            .iter()
            .take(4)
            .map(|id| Topic {
                id: id.clone(),
                listing: digest.clone(),
            })
            .collect::<Vec<_>>();
        let end = self.offset + items.len();
        let state = if end < ids.len() {
            Some(Self {
                page: self.page,
                offset: end,
                digest,
            })
        } else if more {
            Some(Self {
                page: self.page.checked_add(1).ok_or(Error::Malformed)?,
                offset: 0,
                digest: String::new(),
            })
        } else {
            None
        };
        let next = state
            .map(|v| serde_json::to_string(&v))
            .transpose()
            .map_err(|_| Error::Malformed)?;
        Ok(Page { items, next })
    }
}
