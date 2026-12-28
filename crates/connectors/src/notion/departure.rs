use super::*;

fn different_page(page: &str, owner: &str) -> Result<bool> {
    if page == owner {
        return Ok(false);
    }
    // An error string or another spelling of this UUID cannot establish
    // that the block moved to a different page.
    let compact = owner.replace('-', "");
    let mut bytes = [0; 16];
    if !(owner.len() == 32
        || (owner.len() == 36 && [8, 13, 18, 23].iter().all(|&i| owner.as_bytes()[i] == b'-')))
        || hex::decode_to_slice(&compact, &mut bytes).is_err()
        || bytes == [0; 16]
        || compact.eq_ignore_ascii_case(&page.replace('-', ""))
    {
        return Err(Error::Malformed);
    }
    Ok(true)
}

impl Client {
    /// Confirm an omitted block by ID, not by absence from a list. A 404
    /// can also mean that the indexing connection lost access.
    pub async fn verify_notion_departure(&self, page: &str, block: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "notion" {
            return Err(Error::Unsupported);
        }
        check_id(page)?;
        check_id(block)?;
        if page == block {
            return Err(Error::InvalidInput);
        }
        let http = &client.http;
        current(http, page).await?;
        let leaf = fetch_block(http, block).await?;
        let mut ancestor = None;
        let mut seen = BTreeSet::new();
        let mut table = None;
        loop {
            let row = ancestor.as_ref().unwrap_or(&leaf);
            if !live(row)? {
                break;
            }
            if ancestor.is_some() {
                if !container(row)? {
                    return Err(Error::CursorExpired);
                }
                if row["type"] == "table" {
                    if seen.len() != 1 {
                        return Err(Error::Malformed);
                    }
                    table = Some(Table::parse(row)?);
                }
            }
            let location = &row["parent"];
            if location["type"] == "page_id" {
                let owner = string(location, "page_id")?;
                if location.get("block_id").is_some() || owner == block || seen.contains(owner) {
                    return Err(Error::Malformed);
                }
                if different_page(page, owner)? {
                    break;
                }
                // A supported block can become empty or change kind. Use
                // the same projection as indexing, without storing the text.
                let kind = string(&leaf, "type")?;
                if !leaf[kind].is_object() {
                    return Err(Error::Malformed);
                }
                if let Some((text, _)) = project(&leaf, kind, block, table.as_ref())?
                    && !text.trim().is_empty()
                {
                    return Err(Error::CursorExpired);
                }
                break;
            }
            if location["type"] != "block_id" || location.get("page_id").is_some() {
                return Err(Error::Malformed);
            }
            let key = string(location, "block_id")?;
            check_id(key).map_err(|_| Error::Malformed)?;
            if key == page || key == block || !seen.insert(key.to_owned()) {
                return Err(Error::Malformed);
            }
            if seen.len() > walk::DEPTH {
                return Err(Error::ResponseTooLarge);
            }
            ancestor = Some(fetch_block(http, key).await?);
        }
        // The leaf may have escaped a section while its old ancestors
        // were being checked. Never delete on the old path in that case.
        if ancestor.is_some() && fetch_block(http, block).await? != leaf {
            return Err(Error::CursorExpired);
        }
        Ok(())
    }
}
