//! Per-collection, opt-in embedding spaces. Every processing request is
//! bound to a verified employee, source epoch and model revision.
use super::{KnowledgeHit, Publication, publish, sources};
use crate::{
    CallOrigin, Error, Human, ProcessingPermit, ProcessingPurpose, ProcessingRequest, Store,
    work::{Tx, current_human, log},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

mod coverage;
mod drive;
mod publication;
mod search;
#[cfg(test)]
mod tests;
mod transcript;
pub use coverage::Coverage;
pub use drive::{DriveRequest, DriveSource};
pub use publication::{Item, Review, Segment, Source};
pub use search::Match;
pub use transcript::Cue;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Locator {
    Image {
        page: Option<u32>,
        canvas: [u32; 2],
        region: [u32; 4],
    },
    Audio {
        start_ms: u32,
        end_ms: u32,
    },
    Video {
        at_ms: u32,
    },
}

impl Locator {
    pub fn label(&self) -> String {
        match self {
            Self::Image {
                page,
                canvas: [w, h],
                region: [x, y, width, height],
            } => {
                let source = page
                    .map(|p| format!("Page {p}"))
                    .unwrap_or_else(|| "Image".into());
                format!("{source} / region {x},{y} {width}x{height} on {w}x{h}")
            }
            Self::Audio { start_ms, end_ms } => format!("Audio / {start_ms}-{end_ms} ms"),
            Self::Video { at_ms } => format!("Video / sample at {at_ms} ms"),
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Image {
                page,
                canvas: [w, h],
                region: [x, y, width, height],
            } => {
                page.is_none_or(|p| (1..=4).contains(&p))
                    && (1..=320).contains(w)
                    && (1..=320).contains(h)
                    && *width > 0
                    && *height > 0
                    && x.saturating_add(*width) <= *w
                    && y.saturating_add(*height) <= *h
            }
            Self::Audio { start_ms, end_ms } => {
                *start_ms < *end_ms
                    && *end_ms <= 60000
                    && start_ms.is_multiple_of(10000)
                    && end_ms - start_ms <= 10000
            }
            Self::Video { at_ms } => *at_ms <= 35000 && at_ms.is_multiple_of(5000),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Text,
    Image,
    Audio,
    Video,
    Pdf,
}
impl InputKind {
    pub fn from_format(format: &str) -> Result<Self, Error> {
        match format {
            "png" | "jpeg" | "jpg" => Ok(Self::Image),
            "wav" | "flac" | "mp3" | "ogg" => Ok(Self::Audio),
            "mp4" | "webm" => Ok(Self::Video),
            "pdf" => Ok(Self::Pdf),
            _ => Err(Error::Invalid("media format")),
        }
    }
    fn tag(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Pdf => "pdf",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, FromRow)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub profile_id: Uuid,
    pub team_id: Option<Uuid>,
    pub dimensions: i32,
    pub model_revision: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub expected: Option<Uuid>,
    pub settings: Option<Settings>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Consent {
    pub configuration: Uuid,
    pub request_id: Uuid,
    pub process: bool,
    #[serde(default)]
    pub recording: bool,
    #[serde(default)]
    pub transcribe: bool,
}

#[derive(FromRow, Clone, PartialEq)]
struct Access {
    config_id: Uuid,
    collection_id: Uuid,
    binding: Uuid,
    generation: i64,
    source_identity: Option<Uuid>,
    #[sqlx(flatten)]
    settings: Settings,
}

pub struct Scope {
    access: Access,
    employee: Uuid,
    session: Uuid,
    request_id: Uuid,
    kind: InputKind,
    transcribe: bool,
    source: Option<Source>,
    drive: Option<DriveSource>,
}
pub struct Run {
    pub permit: ProcessingPermit,
    pub dimensions: usize,
    pub model_revision: String,
    id: Uuid,
    scope: Scope,
}

impl Settings {
    fn request(
        &self,
        collection: Uuid,
        id: Uuid,
        kind: Option<InputKind>,
        write: bool,
        transcribe: bool,
    ) -> ProcessingRequest {
        let mut sources = vec![
            "knowledge.search".into(),
            "knowledge.media".into(),
            format!("knowledge.collection.{collection}"),
        ];
        if let Some(kind) = kind {
            sources.push(format!("knowledge.media.{}", kind.tag()));
        }
        if transcribe {
            sources.push("knowledge.media.transcript".into());
        }
        ProcessingRequest {
            purpose: if write {
                ProcessingPurpose::MediaIndex
            } else {
                ProcessingPurpose::MediaQuery
            },
            profile: self.profile_id,
            team: self.team_id,
            request_id: id,
            sources,
        }
    }
}

async fn approve(
    tx: &mut Tx<'_>,
    who: &Human,
    collection: Uuid,
    config: Uuid,
    kind: InputKind,
    write: bool,
    transcribe: bool,
) -> Result<Access, Error> {
    current_human(tx, who).await?;
    sources::verified(tx, who).await?;
    let access:Access=sqlx::query_as("SELECT g.id AS config_id,g.collection_id,g.profile_id,g.team_id,g.dimensions,
        g.model_revision,m.binding,c.generation,i.id AS source_identity FROM knowledge_media_config g
        JOIN knowledge_collections c ON c.id=g.collection_id JOIN knowledge_members m ON c.id=m.collection_id
        LEFT JOIN connections k ON k.id=c.connection_id AND k.enabled AND k.provider='google.drive'
        LEFT JOIN knowledge_identities i ON i.connection_id=k.id AND i.principal_id=m.principal_id
          AND i.revoked_at IS NULL AND i.expires_at>clock_timestamp()
        WHERE c.id=$1 AND g.id=$2 AND g.disabled_at IS NULL AND NOT c.paused AND NOT c.refresh_required
        AND m.principal_id=$3 AND (
            (c.origin='published' AND (NOT $4 OR m.can_publish)) OR
            (c.origin='synchronized' AND i.id IS NOT NULL AND
                (NOT $4 OR (c.owner_id=m.principal_id AND c.owner_withdrawn_at IS NULL))))
        AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()) FOR SHARE OF g,c,m")
        .bind(collection).bind(config).bind(who.id()).bind(write).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    crate::processing::check_profile(
        tx,
        who.id(),
        access
            .settings
            .request(collection, Uuid::nil(), Some(kind), write, transcribe),
    )
    .await?;
    current_human(tx, who).await?;
    sources::verified(tx, who).await?;
    Ok(access)
}

async fn revision(
    tx: &mut Tx<'_>,
    collection: Uuid,
    external: &str,
    expected: i64,
) -> Result<(), Error> {
    let actual:Option<i64>=sqlx::query_scalar("SELECT revision FROM knowledge_objects WHERE collection_id=$1 AND external_id=$2 FOR SHARE")
        .bind(collection).bind(external).fetch_optional(&mut **tx).await?;
    if actual.unwrap_or(0) != expected {
        return Err(Error::Conflict("media source revision changed"));
    }
    Ok(())
}

impl Scope {
    async fn recheck(&self, tx: &mut Tx<'_>, who: &Human) -> Result<(), Error> {
        if self.employee != who.id() || Some(self.session) != who.session {
            return Err(Error::Denied);
        }
        let current = approve(
            tx,
            who,
            self.access.collection_id,
            self.access.config_id,
            self.kind,
            self.source.is_some(),
            self.transcribe,
        )
        .await?;
        if self.access != current {
            return Err(Error::Conflict("media settings or permissions changed"));
        }
        if let Some(drive) = &self.drive {
            drive.recheck(tx, who, &current).await?;
        }
        if let Some(source) = &self.source {
            revision(
                tx,
                current.collection_id,
                &source.external_id,
                source.expected_revision,
            )
            .await?;
        }
        Ok(())
    }
}

impl Store {
    pub async fn media_options(&self, who: &Human, collection: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, who).await? == "admin";
        let (write,drive):(bool,bool)=sqlx::query_as("SELECT CASE WHEN c.origin='published' THEN m.can_publish
              ELSE c.owner_id=m.principal_id AND c.owner_withdrawn_at IS NULL END,c.origin='synchronized'
            FROM knowledge_members m JOIN knowledge_collections c ON c.id=m.collection_id
            WHERE m.principal_id=$1 AND c.id=$2 AND NOT c.paused AND NOT c.refresh_required
            AND (c.origin='published' OR (c.origin='synchronized' AND EXISTS(
              SELECT FROM connections k WHERE k.id=c.connection_id AND k.enabled AND k.provider='google.drive')))
            AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())")
            .bind(who.id()).bind(collection).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let active:Option<(Uuid,Settings,String)>=sqlx::query_as::<_,(Uuid,Json<Settings>,String)>(
            "SELECT g.id,jsonb_build_object('profile_id',g.profile_id,'team_id',g.team_id,'dimensions',g.dimensions,
               'model_revision',g.model_revision),p.profile->>'label'
            FROM knowledge_media_config g JOIN model_profiles p ON p.id=g.profile_id
            WHERE g.collection_id=$1 AND g.disabled_at IS NULL")
            .bind(collection).fetch_optional(&mut *tx).await?.map(|(id,settings,label)|(id,settings.0,label));
        let config = if let Some((id, settings, label)) = active {
            let permission = crate::processing::check_profile(
                &mut tx,
                who.id(),
                settings.request(collection, Uuid::nil(), None, false, false),
            )
            .await;
            match permission {
                Ok(()) => json!({"id":id,"label":label,"settings":settings,"available":true}),
                Err(Error::Denied) if admin && write => json!({"id":id,"available":false}),
                Err(Error::Denied) => Value::Null,
                Err(e) => return Err(e),
            }
        } else {
            Value::Null
        };
        tx.commit().await?;
        Ok(
            json!({"active":config,"can_publish":write,"can_configure":admin&&write,"retain_original":false,
                "drive":drive}),
        )
    }

    pub async fn configure_media(
        &self,
        who: &Human,
        collection: Uuid,
        input: Update,
    ) -> Result<Option<Uuid>, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        let drive = drive::writer(&mut tx, who, collection).await?;
        let active:Option<Uuid>=sqlx::query_scalar("SELECT id FROM knowledge_media_config WHERE collection_id=$1 AND disabled_at IS NULL FOR UPDATE")
            .bind(collection).fetch_optional(&mut *tx).await?;
        if input.expected != active {
            return Err(Error::Conflict("media configuration changed"));
        }
        if let Some(id) = active {
            sqlx::query(
                "UPDATE knowledge_media_config SET disabled_at=clock_timestamp() WHERE id=$1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        let next = if let Some(settings) = input.settings {
            if !(2..=4096).contains(&settings.dimensions)
                || !openemployee_domain::valid_resource(&settings.model_revision)
            {
                return Err(Error::Invalid("media processor settings"));
            }
            for write in [true, false] {
                crate::processing::check_profile(
                    &mut tx,
                    who.id(),
                    settings.request(collection, Uuid::nil(), None, write, false),
                )
                .await?;
            }
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO knowledge_media_config(id,collection_id,created_by,profile_id,team_id,model_revision,dimensions)
                VALUES($1,$2,$3,$4,$5,$6,$7)")
                .bind(id).bind(collection).bind(who.id()).bind(settings.profile_id).bind(settings.team_id)
                .bind(settings.model_revision).bind(settings.dimensions).execute(&mut *tx).await?;
            Some(id)
        } else {
            None
        };
        if drive {
            drive::reset_scan(&mut tx, collection, next.is_some()).await?;
        }
        log(
            &mut tx,
            who.id(),
            None,
            "knowledge.media_configured",
            json!({"collection":collection,"previous":active,"configuration":next}),
        )
        .await?;
        tx.commit().await?;
        Ok(next)
    }

    pub async fn media_scope(
        &self,
        who: &Human,
        collection: Uuid,
        consent: Consent,
        kind: InputKind,
        source: Option<Source>,
    ) -> Result<Scope, Error> {
        self.scope_for_media(who, collection, consent, kind, source, None)
            .await
    }

    async fn scope_for_media(
        &self,
        who: &Human,
        collection: Uuid,
        consent: Consent,
        kind: InputKind,
        source: Option<Source>,
        drive: Option<DriveSource>,
    ) -> Result<Scope, Error> {
        if !consent.process
            || consent.request_id.is_nil()
            || (matches!(kind, InputKind::Audio | InputKind::Video) && !consent.recording)
            || (consent.transcribe && (kind != InputKind::Audio || source.is_none()))
        {
            return Err(Error::Invalid("media consent or request"));
        }
        let mut tx = self.pool.begin().await?;
        let access = approve(
            &mut tx,
            who,
            collection,
            consent.configuration,
            kind,
            source.is_some(),
            consent.transcribe,
        )
        .await?;
        if source.is_some() && access.source_identity.is_some() != drive.is_some() {
            return Err(Error::Denied);
        }
        if let Some(anchor) = &drive {
            anchor.recheck(&mut tx, who, &access).await?;
        }
        if let Some(source) = &source {
            source.validate(kind)?;
            revision(
                &mut tx,
                collection,
                &source.external_id,
                source.expected_revision,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Scope {
            access,
            employee: who.id(),
            session: who.session.ok_or(Error::Denied)?,
            request_id: consent.request_id,
            kind,
            transcribe: consent.transcribe,
            source,
            drive,
        })
    }

    pub async fn reserve_media(&self, who: &Human, scope: Scope) -> Result<Run, Error> {
        let mut tx = self.begin_reservation().await?;
        scope.recheck(&mut tx, who).await?;
        let a = &scope.access;
        let request = a.settings.request(
            a.collection_id,
            scope.request_id,
            Some(scope.kind),
            scope.source.is_some(),
            scope.transcribe,
        );
        let permit = Self::reserve_processing_in(&mut tx, who, request).await?;
        let CallOrigin::Processing(id) = permit.origin else {
            return Err(Error::Denied);
        };
        let source = scope.source.as_ref();
        sqlx::query("INSERT INTO knowledge_media_calls(reservation_id,config_id,binding,generation,reader_session,
            media_type,source_sha256,external_id,expected_revision,source_citation,source_identity,transcribe)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)")
            .bind(id).bind(a.config_id).bind(a.binding).bind(a.generation).bind(scope.session).bind(scope.kind.tag())
            .bind(source.map(|s|&s.sha256)).bind(source.map(|s|&s.external_id)).bind(source.map(|s|s.expected_revision))
            .bind(scope.drive.as_ref().map(|d|d.citation_id)).bind(a.source_identity).bind(scope.transcribe)
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Run {
            permit,
            id,
            dimensions: a.settings.dimensions as usize,
            model_revision: a.settings.model_revision.clone(),
            scope,
        })
    }
}

impl Run {
    pub fn transcribe(&self) -> bool {
        self.scope.transcribe
    }

    async fn check(&self, tx: &mut Tx<'_>, who: &Human, write: bool) -> Result<(), Error> {
        if self.scope.source.is_some() != write {
            return Err(Error::Denied);
        }
        self.scope.recheck(tx, who).await?;
        sqlx::query(
            "SELECT 1 FROM model_calls c JOIN processing_reservations r ON r.id=c.processing_id
            WHERE r.id=$1 AND r.operator_id=$2 AND c.status='success' AND c.purpose=$3",
        )
        .bind(self.id)
        .bind(who.id())
        .bind(if write { "media_index" } else { "media_query" })
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        Ok(())
    }
}

#[derive(FromRow)]
struct Recorded {
    config_id: Uuid,
    collection_id: Uuid,
    reader_session: Uuid,
    generation: i64,
    binding: Uuid,
    media_type: String,
    transcribe: bool,
    external_id: Option<String>,
    expected_revision: Option<i64>,
    source_citation: Option<Uuid>,
    source_identity: Option<Uuid>,
}

async fn recorded(tx: &mut Tx<'_>, id: Uuid, employee: Uuid) -> Result<Recorded, Error> {
    sqlx::query_as("SELECT c.*,g.collection_id FROM knowledge_media_calls c
        JOIN knowledge_media_config g ON g.id=c.config_id JOIN processing_reservations p ON p.id=c.reservation_id
        WHERE c.reservation_id=$1 AND p.operator_id=$2 AND p.profile_id=g.profile_id")
        .bind(id).bind(employee).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)
}

impl Recorded {
    async fn recheck(&self, tx: &mut Tx<'_>, who: &Human, write: bool) -> Result<(), Error> {
        let kind: InputKind = serde_json::from_value(json!(self.media_type))?;
        let granted = approve(
            tx,
            who,
            self.collection_id,
            self.config_id,
            kind,
            write,
            self.transcribe,
        )
        .await?;
        if granted.generation != self.generation
            || granted.binding != self.binding
            || self.external_id.is_some() != write
            || self.source_identity != granted.source_identity
            || self.source_citation.is_some() != (write && granted.source_identity.is_some())
        {
            return Err(Error::Denied);
        }
        if let Some(citation) = self.source_citation {
            drive::require_visible(tx, who, &granted, citation).await?;
        }
        if let Some(external) = &self.external_id {
            revision(
                tx,
                self.collection_id,
                external,
                self.expected_revision.ok_or(Error::Denied)?,
            )
            .await?;
        }
        Ok(())
    }
}

pub(crate) async fn dispatch(
    tx: &mut Tx<'_>,
    id: Uuid,
    employee: Uuid,
    write: bool,
) -> Result<(), Error> {
    let r = recorded(tx, id, employee).await?;
    r.recheck(
        tx,
        &Human {
            id: employee,
            session: Some(r.reader_session),
        },
        write,
    )
    .await
}

fn normalize(vector: Vec<f32>, dimensions: usize) -> Result<Vec<f32>, Error> {
    if !super::hybrid::valid_vector(&vector, dimensions) {
        return Err(Error::Invalid("media vector"));
    }
    let norm = vector
        .iter()
        .map(|&x| f64::from(x).powi(2))
        .sum::<f64>()
        .sqrt();
    Ok(vector
        .into_iter()
        .map(|x| (f64::from(x) / norm) as f32)
        .collect())
}
