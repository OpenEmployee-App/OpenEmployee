//! Shared S3, Cloudflare R2 and Oracle Object Storage compatibility API.
use super::*;

struct Listed {
    bucket: String,
    rows: Vec<Entry>,
    next: Option<String>,
    confirmed_prefix: bool,
}

struct Entry {
    key: String,
    etag: String,
    updated: DateTime<Utc>,
}

impl scan_window::Row for Entry {
    fn id(&self) -> &str {
        &self.key
    }
    fn version(&self) -> &str {
        &self.etag
    }
}

fn parse(body: &str) -> Result<roxmltree::Document<'_>> {
    roxmltree::Document::parse_with_options(
        body,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 2048,
            ..Default::default()
        },
    )
    .map_err(|_| Error::Malformed)
}

// Do not accept a value truncated by a nested node, a repeated field or
// an unrelated namespace. Empty <Prefix/> is distinct from omission.
fn optional<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Result<Option<&'a str>> {
    let mut fields = node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == name);
    let Some(value) = fields.next() else {
        return Ok(None);
    };
    if fields.next().is_some()
        || value.tag_name().namespace() != node.tag_name().namespace()
        || value.children().any(|n| !n.is_text())
        || value.children().count() > 1
    {
        return Err(Error::Malformed);
    }
    Ok(Some(value.text().unwrap_or("")))
}
fn field<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Result<&'a str> {
    optional(node, name)?
        .filter(|s| !s.is_empty())
        .ok_or(Error::Malformed)
}

pub(super) fn token_rejected(body: &str) -> bool {
    let Ok(xml) = parse(body) else {
        return false;
    };
    let root = xml.root_element();
    root.tag_name().name() == "Error"
        && match field(root, "Code") {
            Ok("InvalidContinuationToken") => true,
            Ok("InvalidArgument") => {
                matches!(field(root, "ArgumentName"), Ok("continuation-token"))
            }
            _ => false,
        }
}

fn valid_tag(value: &str) -> bool {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .is_some_and(|raw| {
            !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_graphic() && b != b'"')
        })
}

async fn listed(
    http: &Transport,
    cursor: Option<&str>,
    prefix: Option<&str>,
    limit: usize,
) -> Result<Listed> {
    let count = limit.to_string();
    let mut query = vec![("list-type", "2"), ("max-keys", count.as_str())];
    if let Some(token) = cursor {
        query.push(("continuation-token", token));
    }
    if let Some(key) = prefix {
        query.push(("prefix", key));
    }
    let body = http.signed_text(None, &query, None).await?;
    let xml = parse(&body)?;
    let root = xml.root_element();
    if root.tag_name().name() != "ListBucketResult"
        || root.children().filter(|n| n.is_element()).any(|n| {
            n.tag_name().namespace() != root.tag_name().namespace()
                || !matches!(
                    n.tag_name().name(),
                    "Name"
                        | "KeyCount"
                        | "MaxKeys"
                        | "Prefix"
                        | "ContinuationToken"
                        | "NextContinuationToken"
                        | "IsTruncated"
                        | "Contents"
                        | "Delimiter"
                        | "StartAfter"
                )
        })
    {
        return Err(Error::Malformed);
    }
    let bucket = field(root, "Name")?.to_owned();
    check_id(&bucket).map_err(|_| Error::Malformed)?;
    http.check_text(&bucket)?;
    let echoed = optional(root, "Prefix")?;
    let expected = prefix.unwrap_or_default();
    if echoed.is_some_and(|raw| raw != expected) {
        return Err(Error::Denied);
    }
    // A server cap may exceed the requested size. Always enforce the actual
    // row limit below, including entries that aren't text documents.
    if optional(root, "MaxKeys")?
        .is_some_and(|raw| raw.parse::<usize>().map_or(true, |value| value < limit))
        || optional(root, "ContinuationToken")?.is_some_and(|raw| Some(raw) != cursor)
        || optional(root, "StartAfter")?.is_some_and(|v| !v.is_empty())
        || optional(root, "Delimiter")?.is_some_and(|v| !v.is_empty())
    {
        return Err(Error::Malformed);
    }
    let next = match (
        field(root, "IsTruncated")?,
        optional(root, "NextContinuationToken")?,
    ) {
        ("false", None) => None,
        ("true", Some(token)) if validate_cursor(Some(token)).is_ok() => {
            http.check_text(token)?;
            if Some(token) == cursor {
                return Err(Error::CursorExpired);
            }
            Some(token.to_owned())
        }
        _ => return Err(Error::Malformed),
    };
    let mut rows = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for row in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "Contents")
    {
        let key = field(row, "Key")?;
        let etag = field(row, "ETag")?;
        if !valid_tag(etag)
            || !key.starts_with(expected)
            || row
                .children()
                .any(|n| matches!(n.tag_name().name(), "Error" | "Errors"))
        {
            return Err(Error::Malformed);
        }
        if !seen.insert(key) {
            return Err(if cursor.is_some() {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
        object::id(key).map_err(|_| Error::Malformed)?;
        http.check_text(key)?;
        http.check_text(etag)?;
        rows.push(Entry {
            key: key.to_owned(),
            etag: etag.to_owned(),
            updated: timestamp(field(row, "LastModified")?)?,
        });
        if rows.len() > limit {
            return Err(Error::Malformed);
        }
    }
    let total = optional(root, "KeyCount")?;
    if total.is_some_and(|v| v != rows.len().to_string()) {
        return Err(Error::Malformed);
    }
    Ok(Listed {
        bucket,
        rows,
        next,
        confirmed_prefix: prefix.is_some() && echoed == prefix && total.is_some(),
    })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let bucket = listed(http, None, None, 1).await?.bucket;
    Ok(Page {
        items: vec![Collection {
            id: bucket.clone(),
            name: bucket,
        }],
        next: None,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let scope = revision(&[http.endpoint().as_str(), collection]);
    let page = scan_window::Window::open("s3:1:", &scope, cursor)?
        .read(|token| async move {
            let listed = listed(http, token.as_deref(), None, 4).await?;
            if listed.bucket != collection {
                return Err(Error::Denied);
            }
            Ok(Page {
                items: listed.rows,
                next: listed.next,
            })
        })
        .await?;
    let mut items = Vec::new();
    for row in page
        .items
        .iter()
        .filter(|row| object::text_extension(&row.key))
    {
        items.push(content(http, collection, row).await?);
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

impl Client {
    /// A generic 404 can mask a grant change. Require both a complete,
    /// exact-prefix listing and a typed response to the original signed key.
    pub async fn verify_bucket_departure(&self, bucket: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if !matches!(client.provider, "s3" | "r2" | "oci.storage") {
            return Err(Error::Unsupported);
        }
        check_id(bucket)?;
        let key = object::key(id)?;
        if !object::text_extension(&key) {
            return Err(Error::Unsupported);
        }
        let page = listed(&client.http, None, Some(&key), 1).await?;
        if page.bucket != bucket {
            return Err(Error::Denied);
        }
        if page.rows.iter().any(|row| row.key == key) {
            return Err(Error::CursorExpired);
        }
        if !page.confirmed_prefix || page.next.is_some() {
            return Err(Error::Malformed);
        }
        let (body, path) = client.http.signed_missing(&key).await?;
        let xml = parse(&body).map_err(|_| Error::Missing)?;
        let root = xml.root_element();
        if root.tag_name().name() != "Error" || field(root, "Code")? != "NoSuchKey" {
            return Err(Error::Missing);
        }
        // Garage returns Resource instead of Key. Without Key, require the
        // bucket in the signed path as well. Do not decode or normalize it:
        // a literal "%2F" and a slash identify different objects.
        let identified = match (optional(root, "Key")?, optional(root, "Resource")?) {
            (Some(name), resource) => name == key && resource.is_none_or(|r| r == path),
            (None, Some(resource)) => {
                resource == path
                    && client.http.endpoint().path().trim_end_matches('/') == format!("/{bucket}")
            }
            (None, None) => false,
        };
        if !identified || optional(root, "BucketName")?.is_some_and(|name| name != bucket) {
            return Err(Error::Malformed);
        }
        Ok(())
    }
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let key = object::key(id)?;
    if !object::text_extension(&key) {
        return Err(Error::Unsupported);
    }
    let page = listed(http, None, Some(&key), 1).await?;
    if page.bucket != collection {
        return Err(Error::Denied);
    }
    let row = page
        .rows
        .first()
        .filter(|r| r.key == key)
        .ok_or(Error::Missing)?;
    content(http, collection, row).await
}

async fn content(http: &Transport, collection: &str, row: &Entry) -> Result<Document> {
    let id = object::id(&row.key)?;
    let text = http
        .signed_text(Some(&row.key), &[], Some(&row.etag))
        .await?;
    Ok(Document {
        id,
        collection: collection.into(),
        revision: revision(&[&row.etag, &text]),
        title: row.key.clone(),
        text,
        updated_at: Some(row.updated),
        url: None,
        access: Access::Revalidate,
    })
}
