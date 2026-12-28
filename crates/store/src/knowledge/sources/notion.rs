use super::*;
use openemployee_connectors::{Client, Error as Upstream};

#[derive(PartialEq, Eq)]
pub(super) struct Check {
    reader: SourceAccess,
    index: Option<Vec<u8>>,
    page: String,
}

impl Check {
    async fn load(
        tx: &mut Tx<'_>,
        human: &Human,
        connection: Uuid,
        input: &SelectSource,
    ) -> Result<Self, Error> {
        if current_human(tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        // Synchronize with secret rotation and identity revocation. Release
        // every lock before contacting Notion and compare again at commit.
        let index: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT CASE WHEN $3 THEN s.index_secret END FROM knowledge_sources s
             JOIN connections c ON c.id=s.connection_id AND c.enabled AND c.provider='notion'
             JOIN knowledge_identities i ON i.connection_id=c.id AND i.principal_id=$2
             WHERE c.id=$1 AND s.owner_id=$2 AND s.owner_withdrawn_at IS NULL AND NOT s.anonymous
             AND i.expires_at>clock_timestamp() AND i.revoked_at IS NULL
             AND (NOT $3 OR s.index_secret IS NOT NULL) FOR SHARE OF s,c,i",
        )
        .bind(connection)
        .bind(human.id)
        .bind(input.synchronized)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        let reader = access(tx, human, connection, None).await?;
        Ok(Self {
            reader,
            index,
            page: input.external_id.clone(),
        })
    }

    pub(super) async fn recheck(
        &self,
        tx: &mut Tx<'_>,
        human: &Human,
        connection: Uuid,
        input: &SelectSource,
    ) -> Result<(), Error> {
        if self != &Self::load(tx, human, connection, input).await? {
            return Err(Error::Denied);
        }
        Ok(())
    }

    async fn probe(&self, token: &str) -> Result<(), Error> {
        Client::new("notion", &self.reader.endpoint, token)
            .map_err(|_| Error::Denied)?
            .verify_notion_page(&self.page)
            .await
            .map_err(|failure| match failure {
                Upstream::Missing | Upstream::Denied => Error::Denied,
                other => Error::Conflict(other.class()),
            })
    }
}

impl Store {
    /// The caller's own Notion connection must confirm access first. The
    /// indexing service can confirm this exact page, but never supply
    /// candidates, titles, or a fallback for a refused personal read.
    pub async fn select_notion_page(
        &self,
        human: &Human,
        connection: Uuid,
        mut input: SelectSource,
        key: &Keyring,
    ) -> Result<Uuid, Error> {
        let id =
            Uuid::parse_str(&input.external_id).map_err(|_| Error::Invalid("Notion page ID"))?;
        if !matches!(input.external_id.len(), 32 | 36) || id.is_nil() || !valid(&input.label, 160) {
            return Err(Error::Invalid("Notion page selection"));
        }
        input.external_id = id.to_string();
        let mut tx = self.pool.begin().await?;
        let check = Check::load(&mut tx, human, connection, &input).await?;
        tx.commit().await?;
        check.probe(&check.reader.credential(Some(key))?).await?;
        if let Some(data) = &check.index {
            let mut tx = self.pool.begin().await?;
            check.recheck(&mut tx, human, connection, &input).await?;
            tx.commit().await?;
            check
                .probe(&key.open_extension("knowledge.index", connection, data)?)
                .await?;
        }
        self.save_selection(human, connection, input, Some(&check))
            .await
    }
}
