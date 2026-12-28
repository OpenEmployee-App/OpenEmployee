//! Publisher-reviewed local file imports. Uploaded bytes never reach a
//! database, search index or model; publication rechecks the exact proposal.
use super::*;
use openemployee_domain::{canonical_json, sha256};
use serde_json::Value;
use sqlx::types::Json;

mod pdf;
mod slides;
mod structured;
mod table;
pub use structured::JsonOrigin;
#[cfg(test)]
mod tests;

pub const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, FromRow, Serialize)]
pub struct CheckedCitation {
    #[sqlx(flatten)]
    #[serde(flatten)]
    pub hit: KnowledgeHit,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<Value>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Native,
    Table,
    Office,
    Email,
    Html,
    PdfText,
    Ocr,
    Transcription,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Warning {
    RecordLimit,
    TextLimit,
    PageLimit,
    NoText,
    LowConfidence,
    MissingPage,
    MachineTranscript,
    ExcludedAttachment,
    SkippedFormula,
    UnsupportedPart,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Fragment {
    pub locator: String,
    pub text: String,
    pub method: Method,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<JsonOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub odf: Option<OpenDocumentOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<[u32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<[u32; 2]>,
}

impl Fragment {
    pub fn new(method: Method, locator: String, text: String) -> Self {
        Self {
            method,
            locator,
            text,
            json: None,
            odf: None,
            confidence_percent: None,
            region: None,
            time_ms: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct OpenDocumentOrigin {
    pub paragraph: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide: Option<usize>,
}

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct Extraction {
    pub records: Vec<Fragment>,
    pub warnings: Vec<Warning>,
}

// The reader assigns MIME ordinals before excluding attachments. Interpret
// only its generated prefix; an HTML heading is not a MIME path.
fn email_location(record: &Fragment) -> Option<(Vec<u8>, &str)> {
    let mut tail = record.locator.strip_prefix("Message / ")?;
    let mut part = Vec::new();
    while let Some(next) = tail.strip_prefix("part ") {
        let (digits, rest) = next.split_once(" / ")?;
        let number = digits.parse::<u8>().ok()?;
        if !(1..=64).contains(&number) || digits != number.to_string() || part.len() >= 4 {
            return None;
        }
        part.push(number);
        tail = rest;
    }
    let field = match (record.method, tail) {
        (Method::Email, "body") => "body",
        (Method::Email, "Subject" | "From" | "To" | "Date" | "Message-ID" | "In-Reply-To")
            if part.is_empty() =>
        {
            tail
        }
        (Method::Html, suffix) => {
            let digits = suffix.strip_prefix("text ")?.split(" / ").next()?;
            let node = digits.parse::<usize>().ok()?;
            if !(1..=2048).contains(&node) || digits != node.to_string() {
                return None;
            }
            "html"
        }
        _ => return None,
    };
    Some((part, field))
}

// Only the reader's structural labels carry DOCX coordinates. An older
// pending review numbered every paragraph in the file, including tables.
fn word_location(record: &Fragment) -> Result<Option<Value>, Error> {
    let invalid = || Error::Invalid("Word paragraph location");
    if record.method != Method::Office {
        return Err(invalid());
    }
    let number = |part: &str, prefix: &str| -> Result<u32, Error> {
        let raw = part.strip_prefix(prefix).ok_or_else(invalid)?;
        let n = raw.parse::<u32>().map_err(|_| invalid())?;
        if !(1..=50_000).contains(&n) || n.to_string() != raw {
            return Err(invalid());
        }
        Ok(n)
    };
    let pieces = record.locator.split(" / ").collect::<Vec<_>>();
    Ok(match pieces.as_slice() {
        [legacy] => {
            number(legacy, "Paragraph ")?;
            None
        }
        ["Body", p] => Some(json!({"paragraph":number(p,"paragraph ")?})),
        [table, row, cell, p] => Some(json!({
            "table":number(table,"Table ")?,"row":number(row,"row ")?,
            "cell":number(cell,"cell ")?,"paragraph":number(p,"paragraph ")?,
        })),
        _ => return Err(invalid()),
    })
}

impl Extraction {
    // A reader's summary and the position shown on the citation must
    // describe the same source, including when reopening a pending review.
    fn validate_media(&self, file: &FileMetadata) -> Result<(), Error> {
        let audio = matches!(file.format.as_str(), "wav" | "mp3" | "flac" | "ogg");
        let image = matches!(
            file.format.as_str(),
            "png" | "jpg" | "jpeg" | "tif" | "tiff"
        );
        let mut previous = 0;
        for record in &self.records {
            match record.method {
                Method::Ocr if image || file.format == "pdf" => {
                    let (Some([x, y, w, h]), Some(confidence)) =
                        (record.region, record.confidence_percent)
                    else {
                        return Err(Error::Invalid("missing scan position"));
                    };
                    if x.checked_add(w).is_none()
                        || y.checked_add(h).is_none()
                        || (confidence < 80 && !self.warnings.contains(&Warning::LowConfidence))
                    {
                        return Err(Error::Invalid("scan evidence"));
                    }
                }
                Method::Transcription if audio => {
                    let [start, end] = record
                        .time_ms
                        .ok_or(Error::Invalid("missing recording position"))?;
                    if start < previous
                        || record.locator != format!("Recording / {start}-{end} ms")
                        || !self.warnings.contains(&Warning::MachineTranscript)
                    {
                        return Err(Error::Invalid("transcript evidence"));
                    }
                    previous = start;
                }
                Method::Ocr | Method::Transcription => return Err(Error::Invalid("media format")),
                _ if image || audio => return Err(Error::Invalid("media extraction method")),
                _ => (),
            }
        }
        Ok(())
    }

    fn locations(&self, format: &str) -> Result<Vec<Value>, Error> {
        let mut locations = Vec::new();
        let mut pages = pdf::Pages::default();
        let mut deck = slides::Slides::default();
        let mut addresses = std::collections::BTreeSet::new();
        let mut paragraphs = std::collections::BTreeSet::new();
        let mut last_odf = (0, 0);
        for (index, f) in self.records.iter().enumerate() {
            if matches!(format, "odt" | "odp") || f.odf.is_some() {
                let origin = f.odf.as_ref().ok_or(Error::Conflict(
                    "Extract this OpenDocument file again before publishing.",
                ))?;
                let slide = origin.slide.unwrap_or(0);
                if f.method != Method::Office
                    || !matches!(
                        (format, origin.slide),
                        ("odt", None) | ("odp", Some(1..=50_000))
                    )
                    || !(1..=50_000).contains(&origin.paragraph)
                    || last_odf.0 >= origin.paragraph
                    || last_odf.1 > slide
                {
                    return Err(Error::Invalid("OpenDocument position"));
                }
                last_odf = (origin.paragraph, slide);
            }
            let mut location = json!({"locator":f.locator,"method":f.method,
                "confidence_percent":f.confidence_percent,"region":f.region,"time_ms":f.time_ms});
            if let Some(field) = &f.json {
                let pointer = field.pointer(format, &f.locator)?;
                for &[start, end] in &field.ranges {
                    location["passage_ordinal"] = json!(locations.len());
                    location["json"] = json!({"line":field.line,"pointer":pointer,
                        "start_byte":start,"end_byte":end});
                    locations.push(location.clone());
                }
                continue;
            }
            if format == "pdf" {
                pages.append(f, location, &mut locations)?;
                continue;
            }
            if format == "pptx" {
                deck.append(f, location, &mut locations)?;
                continue;
            }
            if format == "docx" {
                if !paragraphs.insert(&f.locator) {
                    return Err(Error::Invalid("duplicate Word paragraph"));
                }
                if let Some(position) = word_location(f)? {
                    location["docx"] = position;
                    for span in super::publish::passage_spans(&f.text) {
                        location["passage_ordinal"] = json!(locations.len());
                        location["docx"]["start_byte"] = json!(span.start);
                        location["docx"]["end_byte"] = json!(span.end);
                        locations.push(location.clone());
                    }
                } else {
                    locations.push(location);
                }
                continue;
            }
            if format == "eml" {
                let (part, field) =
                    email_location(f).ok_or(Error::Invalid("email record location"))?;
                for span in super::publish::passage_spans(&f.text) {
                    location["passage_ordinal"] = json!(locations.len());
                    location["email"] = json!({"part":part,"field":field,
                        "start_byte":span.start,"end_byte":span.end});
                    locations.push(location.clone());
                }
                continue;
            }
            if matches!(
                format,
                "csv"
                    | "tsv"
                    | "txt"
                    | "md"
                    | "html"
                    | "htm"
                    | "odt"
                    | "odp"
                    | "png"
                    | "jpeg"
                    | "jpg"
                    | "tif"
                    | "tiff"
                    | "wav"
                    | "mp3"
                    | "flac"
                    | "ogg"
            ) {
                // Identical windows within one record, or even separate
                // transcript cues with identical timestamps, need distinct
                // positions. Capture them before the approved text is dropped.
                let cells = if f.method == Method::Table
                    && matches!(format, "csv" | "tsv")
                    && !self.warnings.contains(&Warning::TextLimit)
                {
                    openemployee_domain::calculation::table_cells(&f.locator, &f.text)
                } else {
                    None
                };
                for span in super::publish::passage_spans(&f.text) {
                    let mut position =
                        json!({"record":index + 1,"start_byte":span.start,"end_byte":span.end});
                    if let Some(origin) = &f.odf {
                        position["odf"] = json!(origin);
                    }
                    if let Some(cells) = &cells {
                        let mut ranges = serde_json::Map::new();
                        for cell in cells {
                            let start = cell.offset.max(span.start);
                            let end = (cell.offset + cell.value.len()).min(span.end);
                            if start < end {
                                ranges.insert(cell.address.clone(), json!([start, end]));
                            }
                        }
                        position["cells"] = Value::Object(ranges);
                    }
                    location["passage_ordinal"] = json!(locations.len());
                    location["extracted"] = position;
                    locations.push(location.clone());
                }
                continue;
            }
            if !matches!(format, "xlsx" | "ods") {
                locations.push(location);
                continue;
            }
            let invalid = || Error::Invalid("worksheet cell location");
            let (sheet, address) = f.locator.rsplit_once('!').ok_or_else(invalid)?;
            let (column, row) =
                openemployee_domain::calculation::worksheet_address(address).ok_or_else(invalid)?;
            if f.method != Method::Table || sheet.is_empty() || !addresses.insert((sheet, address))
            {
                return Err(invalid());
            }
            // One long cell can produce overlapping, even byte-identical
            // excerpts. Use the same ordinal sequence as publication.
            for span in super::publish::passage_spans(&f.text) {
                location["passage_ordinal"] = json!(locations.len());
                location["cell"] = json!({"sheet":sheet,"address":address,"row":row,"column":column,
                    "start_byte":span.start,"end_byte":span.end});
                locations.push(location.clone());
            }
        }
        Ok(locations)
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.records.is_empty()
            || self.records.len() > 2048
            || self.records.iter().any(|f| {
                !valid(&f.locator, 512)
                    || f.text.trim().is_empty()
                    || f.text.contains('\0')
                    || f.confidence_percent
                        .is_some_and(|n| n > 100 || f.method != Method::Ocr)
                    || f.region
                        .is_some_and(|[_, _, w, h]| f.method != Method::Ocr || w == 0 || h == 0)
                    || (f.method == Method::Transcription) != f.time_ms.is_some()
                    || f.time_ms.is_some_and(|[begin, end]| end <= begin)
            })
            || self.records.iter().map(|f| f.text.len()).sum::<usize>() > 1024 * 1024
            || self.warnings.len() > 32
        {
            return Err(Error::Invalid("file extraction"));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileMetadata {
    pub name: String,
    pub format: String,
    pub sha256: String,
    pub bytes: usize,
    pub external_id: String,
    pub title: String,
    pub expected_revision: i64,
    pub authority: KnowledgeUse,
    pub allow_transcription: bool,
}

impl FileMetadata {
    pub fn validate(&self) -> Result<(), Error> {
        if !valid(&self.name, 256)
            || self.name.contains(['/', '\\'])
            || !valid(&self.format, 16)
            || !valid(&self.external_id, 512)
            || !valid(&self.title, 1024)
            || self.expected_revision < 0
            || !(1..=MAX_BYTES).contains(&self.bytes)
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::Invalid("file metadata"));
        }
        Ok(())
    }
}

#[derive(Serialize, FromRow)]
pub struct FileReview {
    pub id: Uuid,
    pub collection_id: Uuid,
    pub metadata: Json<FileMetadata>,
    pub digest: String,
    pub extraction: Option<Json<Extraction>>,
    pub publication: Option<Json<Publication>>,
    pub expires_at: DateTime<Utc>,
    #[serde(skip)]
    binding: Uuid,
    #[serde(skip)]
    generation: i64,
    #[serde(skip)]
    input_digest: String,
}

pub struct FileTicket {
    collection: Uuid,
    editor: Uuid,
    request_id: Uuid,
    binding: Uuid,
    generation: i64,
    input_digest: String,
    metadata: FileMetadata,
}

pub enum FileStart {
    Existing(Box<FileReview>),
    Extract(Box<FileTicket>),
}

fn fingerprint(value: &impl Serialize) -> Result<String, Error> {
    Ok(sha256(&canonical_json(&serde_json::to_value(value)?)))
}

async fn authorization(
    tx: &mut Tx<'_>,
    human: &Human,
    collection: Uuid,
) -> Result<(Uuid, i64), Error> {
    super::publish::writer(tx, human, collection).await?;
    sqlx::query_as(
        "SELECT m.binding,c.generation FROM knowledge_members m
        JOIN knowledge_collections c ON c.id=m.collection_id
        WHERE c.id=$1 AND m.principal_id=$2 AND m.can_publish
        AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()) FOR SHARE OF m",
    )
    .bind(collection)
    .bind(human.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)
}

async fn review(tx: &mut Tx<'_>, human: &Human, id: Uuid) -> Result<FileReview, Error> {
    let collection: Uuid = sqlx::query_scalar(
        "SELECT collection_id FROM knowledge_file_reviews WHERE editor_id=$1 AND id=$2",
    )
    .bind(human.id())
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let (binding, generation) = authorization(tx, human, collection).await?;
    let item: FileReview = sqlx::query_as(
        "SELECT * FROM knowledge_file_reviews WHERE id=$1 AND editor_id=$2
        AND binding=$3 AND generation=$4 AND expires_at>clock_timestamp() FOR UPDATE",
    )
    .bind(id)
    .bind(human.id())
    .bind(binding)
    .bind(generation)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    Ok(item)
}

impl Store {
    pub async fn pending_file_reviews(
        &self,
        human: &Human,
        collection: Uuid,
        before: Option<Uuid>,
    ) -> Result<Vec<Value>, Error> {
        let mut tx = self.pool.begin().await?;
        let (binding, generation) = authorization(&mut tx, human, collection).await?;
        let rows=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'name',metadata->>'name',
            'title',metadata->>'title','expires_at',expires_at) FROM knowledge_file_reviews
            WHERE editor_id=$1 AND collection_id=$2 AND binding=$3 AND generation=$4
              AND publication IS NULL AND expires_at>clock_timestamp()
              AND ($5::uuid IS NULL OR (created_at,id)<(SELECT created_at,id FROM knowledge_file_reviews
                WHERE id=$5 AND editor_id=$1 AND collection_id=$2 AND binding=$3 AND generation=$4))
            ORDER BY created_at DESC,id DESC LIMIT 25")
            .bind(human.id()).bind(collection).bind(binding).bind(generation).bind(before)
            .fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn begin_file_review(
        &self,
        human: &Human,
        collection: Uuid,
        key: Uuid,
        metadata: FileMetadata,
    ) -> Result<FileStart, Error> {
        metadata.validate()?;
        if key.is_nil() {
            return Err(Error::Invalid("request id"));
        }
        let mut tx = self.pool.begin().await?;
        let (binding, generation) = authorization(&mut tx, human, collection).await?;
        let input_digest = fingerprint(&(collection, &metadata))?;
        let existing: Option<FileReview> = sqlx::query_as(
            "SELECT * FROM knowledge_file_reviews
            WHERE editor_id=$1 AND request_id=$2 AND expires_at>clock_timestamp()",
        )
        .bind(human.id())
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?;
        let result = if let Some(item) = existing {
            if item.input_digest != input_digest
                || item.binding != binding
                || item.generation != generation
            {
                return Err(Error::Conflict("file review key was already used"));
            }
            FileStart::Existing(Box::new(item))
        } else {
            FileStart::Extract(Box::new(FileTicket {
                collection,
                editor: human.id(),
                request_id: key,
                binding,
                generation,
                input_digest,
                metadata,
            }))
        };
        tx.commit().await?;
        Ok(result)
    }

    pub async fn save_file_review(
        &self,
        human: &Human,
        ticket: FileTicket,
        extraction: Extraction,
    ) -> Result<FileReview, Error> {
        extraction.validate()?;
        extraction.validate_fields(&ticket.metadata, false)?;
        extraction.validate_media(&ticket.metadata)?;
        if human.id() != ticket.editor
            || (!ticket.metadata.allow_transcription
                && extraction
                    .records
                    .iter()
                    .any(|r| r.method == Method::Transcription))
        {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let audience = authorization(&mut tx, human, ticket.collection).await?;
        if audience != (ticket.binding, ticket.generation) {
            return Err(Error::Conflict("collection changed during extraction"));
        }
        let digest = fingerprint(&(
            ticket.collection,
            ticket.binding,
            ticket.generation,
            &ticket.metadata,
            &extraction,
        ))?;
        let id = Uuid::new_v4();
        sqlx::query("DELETE FROM knowledge_file_reviews WHERE editor_id=$1 AND expires_at<=clock_timestamp()")
            .bind(human.id()).execute(&mut *tx).await?;
        let row:FileReview=sqlx::query_as("INSERT INTO knowledge_file_reviews
            (id,collection_id,editor_id,request_id,binding,generation,input_digest,digest,metadata,extraction)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
            ON CONFLICT(editor_id,request_id) DO UPDATE SET request_id=excluded.request_id
            WHERE knowledge_file_reviews.input_digest=excluded.input_digest AND knowledge_file_reviews.binding=excluded.binding
            AND knowledge_file_reviews.generation=excluded.generation RETURNING *")
            .bind(id).bind(ticket.collection).bind(human.id()).bind(ticket.request_id).bind(ticket.binding)
            .bind(ticket.generation).bind(ticket.input_digest).bind(digest).bind(Json(ticket.metadata)).bind(Json(&extraction))
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("file review key was already used"))?;
        if row.id == id {
            log(
                &mut tx,
                human.id(),
                None,
                "knowledge.file_extracted",
                json!({"review":id,"collection":ticket.collection,
                "records":extraction.records.len(),"warnings":extraction.warnings.len()}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(row)
    }

    pub async fn file_review(&self, human: &Human, id: Uuid) -> Result<FileReview, Error> {
        let mut tx = self.pool.begin().await?;
        let item = review(&mut tx, human, id).await?;
        tx.commit().await?;
        Ok(item)
    }

    pub async fn discard_file_review(&self, human: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        if sqlx::query("DELETE FROM knowledge_file_reviews WHERE id=$1 AND editor_id=$2 AND publication IS NULL")
            .bind(id).bind(human.id()).execute(&mut *tx).await?.rows_affected()!=1{return Err(Error::NotFound)}
        tx.commit().await?;
        Ok(())
    }

    pub async fn publish_file_review(
        &self,
        human: &Human,
        id: Uuid,
        digest: &str,
        accept_partial: bool,
    ) -> Result<Publication, Error> {
        let mut tx = self.pool.begin().await?;
        let item = review(&mut tx, human, id).await?;
        if digest != item.digest {
            return Err(Error::Conflict("review the exact extracted file first"));
        }
        if let Some(prior) = item.publication {
            let current:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM knowledge_objects WHERE id=$1 AND revision=$2 AND NOT removed)")
                .bind(prior.object_id).bind(prior.revision).fetch_one(&mut *tx).await?;
            if !current {
                return Err(Error::Conflict(
                    "a later document revision superseded the import",
                ));
            }
            tx.commit().await?;
            return Ok(prior.0);
        }
        let staged = item.extraction.ok_or(Error::NotFound)?.0;
        let metadata = item.metadata.0;
        if fingerprint(&(
            item.collection_id,
            item.binding,
            item.generation,
            &metadata,
            &staged,
        ))? != digest
        {
            return Err(Error::Conflict("file review integrity check failed"));
        }
        staged.validate()?;
        staged.validate_fields(&metadata, true)?;
        staged.validate_media(&metadata)?;
        if !staged.warnings.is_empty() && !accept_partial {
            return Err(Error::Conflict(
                "acknowledge extraction warnings before publishing",
            ));
        }
        let locators = staged.locations(&metadata.format)?;
        let terms = table::terms(&metadata.format, &staged);
        let records = staged
            .records
            .into_iter()
            .map(|f| KnowledgeRecord {
                locator: f.locator,
                text: f.text,
            })
            .collect();
        let doc = KnowledgeDocument {
            external_id: metadata.external_id,
            title: metadata.title,
            source_revision: format!("file:sha256:{}", metadata.sha256),
            url: None,
            authority: metadata.authority,
            effective_from: None,
            effective_until: None,
            records,
        };
        let result = super::publish::upsert(
            &mut tx,
            item.collection_id,
            Some(metadata.expected_revision),
            &doc,
        )
        .await?;
        if let Some(terms) = terms {
            table::index(&mut tx, &result, &doc, &terms).await?;
        }
        let inserted = sqlx::query(
            "INSERT INTO knowledge_file_provenance(object_id,revision,approved_by,file_digest,review_digest,format,
             byte_count,warnings,locators) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING",
        )
        .bind(result.object_id)
        .bind(result.revision)
        .bind(human.id())
        .bind(&metadata.sha256)
        .bind(digest)
        .bind(&metadata.format)
        .bind(metadata.bytes as i64)
        .bind(Json(&staged.warnings))
        .bind(Json(&locators))
        .execute(&mut *tx)
        .await?
        .rows_affected();
        // Document identity covers the source, text and locators, but not
        // pixel bounds, confidence, or other reviewed position metadata.
        if inserted == 0
            && !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM knowledge_file_provenance
                WHERE object_id=$1 AND revision=$2 AND file_digest=$3 AND format=$4
                  AND byte_count=$5 AND warnings=$6 AND locators=$7)",
            )
            .bind(result.object_id)
            .bind(result.revision)
            .bind(&metadata.sha256)
            .bind(&metadata.format)
            .bind(metadata.bytes as i64)
            .bind(Json(&staged.warnings))
            .bind(Json(&locators))
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(Error::Conflict(
                "Published evidence differs from this review. Check the original before replacing it.",
            ));
        }
        sqlx::query("UPDATE knowledge_file_reviews SET publication=$2,extraction=NULL WHERE id=$1")
            .bind(id)
            .bind(Json(&result))
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id(),
            None,
            "knowledge.file_published",
            json!({"review":id,"collection":item.collection_id,
            "object":result.object_id,"revision":result.revision,"warnings":staged.warnings}),
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn file_provenance(&self, human: &Human, citation: Uuid) -> Result<Value, Error> {
        self.checked_citation(human, citation)
            .await?
            .file
            .ok_or(Error::NotFound)
    }

    /// Return the permitted passage and its exact file revision together.
    /// An ordinary document can use a file-like version string.
    pub async fn checked_citation(
        &self,
        human: &Human,
        citation: Uuid,
    ) -> Result<CheckedCitation, Error> {
        self.citation_with_position(human, citation, false).await
    }

    /// Position metadata is opt-in so strict v1 clients keep their response.
    pub async fn citation_with_position(
        &self,
        human: &Human,
        citation: Uuid,
        positions: bool,
    ) -> Result<CheckedCitation, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let value = sqlx::query_as(
            "SELECT p.*,p.content excerpt,
               CASE WHEN f.object_id IS NOT NULL THEN jsonb_build_object(
                 'provider','file','sha256',f.file_digest,'format',f.format,
                 'bytes',f.byte_count,'warnings',f.warnings,'approved_at',f.approved_at,
                 'locations',(SELECT jsonb_agg((CASE WHEN $3 THEN x ELSE x - 'extracted' END)
                       - 'passage_ordinal') FROM jsonb_array_elements(f.locators) x
                   WHERE x->>'locator'=p.locator
                     AND (NOT (x ? 'passage_ordinal') OR x->'passage_ordinal'=to_jsonb(p.ordinal))))
               END AS file
             FROM readable_passages p LEFT JOIN knowledge_file_provenance f
               ON f.object_id=p.object_id AND f.revision=p.revision
             WHERE p.principal_id=$1 AND p.citation_id=$2",
        )
        .bind(human.id())
        .bind(citation)
        .bind(positions)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        tx.commit().await?;
        Ok(value)
    }

    pub async fn expire_file_reviews(&self) -> Result<u64, Error> {
        Ok(sqlx::query("DELETE FROM knowledge_file_reviews WHERE id IN
           (SELECT id FROM knowledge_file_reviews WHERE expires_at<=statement_timestamp() ORDER BY expires_at,id
            FOR UPDATE SKIP LOCKED LIMIT 256)").execute(&self.pool).await?.rows_affected())
    }
}
