//! A scan imports only Drive metadata. The media body is a separate,
//! version-bound operation on a named reader's client.
use super::*;

pub(super) const FIELDS: &str = "id,name,mimeType,parents,version,modifiedTime,capabilities(canDownload),trashed,size,sha256Checksum";
pub(super) const TYPES: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpeg"),
    ("audio/wav", "wav"),
    ("audio/x-wav", "wav"),
    ("audio/flac", "flac"),
    ("audio/mpeg", "mp3"),
    ("audio/ogg", "ogg"),
    ("video/webm", "webm"),
    ("video/mp4", "mp4"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveMedia {
    pub document: Document,
    pub version: String,
    pub format: &'static str,
    pub size: u64,
    pub sha256: String,
}

pub(super) fn format(row: &Value) -> Option<&'static str> {
    TYPES
        .iter()
        .find_map(|(mime, format)| (row["mimeType"] == *mime).then_some(*format))
}

pub(super) fn describe(row: &Value, folder: &str) -> Result<DriveMedia> {
    access(row, folder)?;
    let id = string(row, "id")?;
    drive_id(id).map_err(|_| Error::Malformed)?;
    if id == folder
        || row["parents"]
            .as_array()
            .is_none_or(|parents| parents.len() != 1)
    {
        return Err(Error::Denied);
    }
    let version = string(row, "version")?;
    let sha = string(row, "sha256Checksum")?;
    let size = string(row, "size")?
        .parse::<u64>()
        .map_err(|_| Error::Malformed)?;
    if version.parse::<u64>().is_err()
        || !version.bytes().all(|c| c.is_ascii_digit())
        || version.len() > 20
        || sha.len() != 64
        || !sha.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
    {
        return Err(Error::Malformed);
    }
    let format = format(row).ok_or(Error::Unsupported)?;
    let document = Document {
        id: id.to_owned(),
        collection: folder.into(),
        title: string(row, "name")?.to_owned(),
        revision: format!("drive-media:{format}:{version}:{sha}:{size}"),
        text: format!("Google Drive file metadata ({format}), version {version}."),
        url: Some(format!("https://drive.google.com/file/d/{id}/view")),
        updated_at: Some(timestamp(string(row, "modifiedTime")?)?),
        access: Access::Revalidate,
    };
    Ok(DriveMedia {
        document,
        version: version.to_owned(),
        format,
        size,
        sha256: sha.to_owned(),
    })
}

impl Client {
    fn drive_transport(&self) -> Result<&Transport> {
        match &self.0 {
            Backend::Http(c) if c.provider == "google.drive" => Ok(&c.http),
            _ => Err(Error::Unsupported),
        }
    }

    pub async fn scan_drive_with_media(
        &self,
        folder: &str,
        cursor: Option<&str>,
    ) -> Result<Page<LocatedDocument>> {
        validate_cursor(cursor)?;
        let page = listing(self.drive_transport()?, folder, None, cursor, true).await?;
        Ok(page.map(Into::into))
    }

    pub async fn drive_media(&self, folder: &str, id: &str) -> Result<DriveMedia> {
        drive_id(folder)?;
        describe(
            &metadata_fields(self.drive_transport()?, id, FIELDS).await?,
            folder,
        )
    }

    pub async fn download_drive_media(&self, selected: &DriveMedia) -> Result<Vec<u8>> {
        if !(1..=4 * 1024 * 1024).contains(&selected.size) {
            return Err(Error::ResponseTooLarge);
        }
        let (folder, id) = (&selected.document.collection, &selected.document.id);
        if self.drive_media(folder, id).await? != *selected {
            return Err(Error::Unavailable);
        }
        let http = self.drive_transport()?;
        let request = http
            .get(&["files", id])?
            .query(&[("alt", "media"), ("supportsAllDrives", "true")]);
        let bytes = http.bytes(request).await?;
        if bytes.len() as u64 != selected.size
            || hex::encode(Sha256::digest(&bytes)) != selected.sha256
            || self.drive_media(folder, id).await? != *selected
        {
            return Err(Error::Unavailable);
        }
        Ok(bytes)
    }
}
