use super::*;
use forum::{id, number};
use std::collections::BTreeSet;

const CASE_LIMIT: u32 = 50;

// Resume one row early. A bare offset can skip an unseen case if another
// case moved out of the suite while the poller was stopped.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CasePage {
    project: u64,
    suite: u64,
    offset: u32,
    anchor: String,
}

impl CasePage {
    fn parse(cursor: &str, project: u64, suite: u64) -> Result<Self> {
        let page: Self = serde_json::from_str(cursor).map_err(|_| Error::CursorExpired)?;
        if page.project != project
            || page.suite != suite
            || page.offset == 0
            || !page.offset.is_multiple_of(CASE_LIMIT - 1)
            || page.offset.checked_add(CASE_LIMIT).is_none()
            || page.anchor.len() != 64
            || !page.anchor.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::CursorExpired);
        }
        Ok(page)
    }
}

// Treat provider links as paging evidence only. Rebuild each request from
// the approved installation and collection, never from a response URL.
fn next_offset(link: &str, path: &str, start: u32, limit: u32, suite: Option<u64>) -> Result<u32> {
    let next = start.checked_add(limit).ok_or(Error::Malformed)?;
    let (target, query) = link.split_once('&').ok_or(Error::Malformed)?;
    if target != path {
        return Err(Error::Malformed);
    }
    let mut params = std::collections::BTreeMap::new();
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').ok_or(Error::Malformed)?;
        if params.insert(name, value).is_some() {
            return Err(Error::Malformed);
        }
    }
    if params.get("limit").copied() != Some(limit.to_string().as_str())
        || params.get("offset").copied() != Some(next.to_string().as_str())
        || params
            .get("suite_id")
            .is_some_and(|&value| !suite.is_some_and(|id| id.to_string() == value))
    {
        return Err(Error::Malformed);
    }
    Ok(next)
}

fn check_unique_ids(items: &[Value]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for item in items {
        if !seen.insert(id(item, "id")?) {
            return Err(Error::Malformed);
        }
    }
    Ok(())
}

fn rows<'a>(
    data: &'a Value,
    key: &str,
    path: &str,
    start: u32,
    limit: u32,
    suite: Option<u64>,
) -> Result<(&'a [Value], Option<u32>)> {
    record_sync::clean(data)?;
    record_sync::clean(&data["_links"])?;
    if data["offset"] != start || data["limit"] != limit {
        return Err(Error::Malformed);
    }
    let items = data[key]
        .as_array()
        .filter(|a| a.len() <= limit as usize && data["size"] == a.len())
        .ok_or(Error::Malformed)?;
    check_unique_ids(items)?;
    let next = match data.pointer("/_links/next") {
        Some(Value::Null) => None,
        Some(Value::String(link)) if items.len() == limit as usize => {
            Some(next_offset(link, path, start, limit, suite)?)
        }
        _ => return Err(Error::Malformed),
    };
    Ok((items, next))
}

fn ids(collection: &str) -> Result<(u64, u64)> {
    let (p, s) = collection.split_once('|').ok_or(Error::InvalidInput)?;
    Ok((number(p)?, number(s)?))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SuitePage {
    project: u64,
    offset: u32,
    limit: u32,
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let (start, resume): (u32, Option<SuitePage>) = match cursor {
        None => (0, None),
        Some(s) => serde_json::from_str(s).map_err(|_| Error::CursorExpired)?,
    };
    if (cursor.is_some() && start == 0 && resume.is_none())
        || resume.as_ref().is_some_and(|s| {
            s.project == 0
                || !(1..=250).contains(&s.limit)
                || s.offset == 0
                || !s.offset.is_multiple_of(s.limit)
                || s.offset.checked_add(s.limit).is_none()
        })
    {
        return Err(Error::CursorExpired);
    }
    let req = http.testrail("get_projects", None)?.query(&[
        ("is_completed", 0),
        ("limit", 1),
        ("offset", start),
    ]);
    let result = http.fetch_unique(req).await?;
    let (projects, next_project) =
        rows(&result, "projects", "/api/v2/get_projects", start, 1, None)?;
    let mut next = next_project.map(|offset| (offset, None));
    let mut items = Vec::new();
    if let Some(project) = projects.first() {
        let p = id(project, "id")?;
        let project_id = number(&p)?;
        if project["is_completed"] != false {
            return Err(Error::Denied);
        }
        let mut request = http.testrail("get_suites", Some(project_id))?;
        if let Some(s) = &resume {
            if s.project != project_id {
                return Err(Error::CursorExpired);
            }
            request = request.query(&[("limit", s.limit), ("offset", s.offset)]);
        }
        let data = http.fetch_unique(request).await?;
        let suites = if let Some(legacy) = data.as_array() {
            // TestRail before 9.3.1 returned a single unpaginated array.
            if resume.is_some() || legacy.len() > 1000 {
                return Err(Error::Malformed);
            }
            check_unique_ids(legacy)?;
            legacy.as_slice()
        } else {
            let limit = data["limit"]
                .as_u64()
                .filter(|n| (1..=250).contains(n))
                .ok_or(Error::Malformed)? as u32;
            if resume.as_ref().is_some_and(|s| s.limit != limit) {
                return Err(Error::CursorExpired);
            }
            let offset = resume.as_ref().map_or(0, |s| s.offset);
            let (suites, more) = rows(
                &data,
                "suites",
                &format!("/api/v2/get_suites/{p}"),
                offset,
                limit,
                None,
            )?;
            if let Some(offset) = more {
                next = Some((
                    start,
                    Some(SuitePage {
                        project: project_id,
                        offset,
                        limit,
                    }),
                ));
            }
            suites
        };
        for suite in suites {
            if id(suite, "project_id")? != p {
                return Err(Error::Denied);
            }
            if suite["is_completed"].as_bool().ok_or(Error::Malformed)? {
                continue;
            }
            items.push(Collection {
                id: format!("{}|{}", p, id(suite, "id")?),
                name: format!("{}: {}", string(project, "name")?, string(suite, "name")?),
            });
        }
    } else if resume.is_some() {
        return Err(Error::CursorExpired);
    }
    let next = next
        .map(|s| serde_json::to_string(&s))
        .transpose()
        .map_err(|_| Error::Malformed)?;
    Ok(Page { items, next })
}

async fn check_suite(http: &Transport, project: u64, suite: u64) -> Result<()> {
    let current = http
        .fetch_unique(http.testrail("get_suite", Some(suite))?)
        .await?;
    record_sync::clean(&current)?;
    if current["project_id"] != project
        || current["id"] != suite
        || current["is_completed"] != false
    {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Client {
    /// Confirm that a previously indexed case left this suite. A refusal,
    /// including a possibly masked 404, is not evidence of a move or deletion.
    pub async fn verify_testrail_departure(&self, collection: &str, raw_id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "testrail" {
            return Err(Error::Unsupported);
        }
        let (project, suite) = ids(collection)?;
        let case = number(raw_id)?;
        check_suite(&client.http, project, suite).await?;
        let data = client
            .http
            .fetch_unique(client.http.testrail("get_case", Some(case))?)
            .await?;
        if id(&data, "id")? != raw_id {
            return Err(Error::Malformed);
        }
        let current = id(&data, "suite_id")?;
        let deleted = match data.get("is_deleted") {
            None => false,
            Some(v) if v == true || v == 1 => true,
            Some(v) if v == false || v == 0 => false,
            _ => return Err(Error::Malformed),
        };
        if !deleted && current == suite.to_string() {
            return Err(Error::CursorExpired);
        }
        if current == suite.to_string() && data.get("project_id").is_some_and(|id| id != project) {
            return Err(Error::Malformed);
        }
        check_suite(&client.http, project, suite).await
    }
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<LocatedDocument>> {
    let (project, suite) = ids(collection)?;
    let resume = cursor
        .map(|value| CasePage::parse(value, project, suite))
        .transpose()?;
    let start = resume.as_ref().map_or(0, |p| p.offset);
    check_suite(http, project, suite).await?;
    let req = http.testrail("get_cases", Some(project))?.query(&[
        ("suite_id", suite),
        ("limit", CASE_LIMIT.into()),
        ("offset", start.into()),
    ]);
    let data = http.fetch_unique(req).await?;
    let (cases, next) = rows(
        &data,
        "cases",
        &format!("/api/v2/get_cases/{project}"),
        start,
        CASE_LIMIT,
        Some(suite),
    )?;
    let unseen = if let Some(page) = resume {
        let (boundary, rest) = cases.split_first().ok_or(Error::CursorExpired)?;
        // The located revision includes the suite, case ID, provider stamp,
        // title and each step's position and contents. Never publish it twice.
        if document(boundary, collection)?.document.revision != page.anchor {
            return Err(Error::CursorExpired);
        }
        rest
    } else {
        cases
    };
    let items = unseen
        .iter()
        .map(|r| document(r, collection))
        .collect::<Result<Vec<_>>>()?;
    let next = if let Some(offset) = next {
        let last = items.last().ok_or(Error::Malformed)?;
        let checkpoint = CasePage {
            project,
            suite,
            offset: offset - 1,
            anchor: last.document.revision.clone(),
        };
        Some(serde_json::to_string(&checkpoint).map_err(|_| Error::Malformed)?)
    } else {
        None
    };
    // A suite may have moved to another project while cases were being read.
    check_suite(http, project, suite).await?;
    Ok(Page { items, next })
}

pub(super) async fn read(
    http: &Transport,
    collection: &str,
    raw_id: &str,
) -> Result<LocatedDocument> {
    let (project, suite) = ids(collection)?;
    let case = number(raw_id)?;
    check_suite(http, project, suite).await?;
    let observe = async || {
        let data = http
            .fetch_unique(http.testrail("get_case", Some(case))?)
            .await?;
        if id(&data, "id")? != raw_id {
            return Err(Error::Malformed);
        }
        document(&data, collection)
    };
    let first = observe().await?;
    check_suite(http, project, suite).await?;
    // A step can move across fields without changing the timestamp or
    // flattened text while we confirm the containing suite.
    if observe().await? != first {
        return Err(Error::Denied);
    }
    Ok(first)
}

fn document(row: &Value, collection: &str) -> Result<LocatedDocument> {
    let (project, suite) = ids(collection)?;
    if row["suite_id"].as_u64() != Some(suite)
        || row.get("project_id").is_some_and(|value| value != project)
        || row.get("is_deleted").is_some_and(|v| v != 0 && v != false)
    {
        return Err(Error::Denied);
    }
    let case = id(row, "id")?;
    let title = string(row, "title")?;
    let updated = row["updated_on"].as_i64().ok_or(Error::Malformed)?;
    let mut records = Vec::new();
    let mut add = |name: &str, value: &Value| -> Result<()> {
        match value {
            Value::Null => (),
            Value::String(text) if !text.contains('\0') => {
                if !text.trim().is_empty() {
                    records.push(SourceRecord {
                        locator: format!("Case C{case} / {name}"),
                        text: text.clone(),
                    });
                }
            }
            _ => return Err(Error::Malformed),
        }
        Ok(())
    };
    for (field, name) in [
        ("custom_preconds", "Preconditions"),
        ("custom_steps", "Steps"),
        ("custom_expected", "Expected result"),
    ] {
        add(name, &row[field])?;
    }
    if !row["custom_steps_separated"].is_null() {
        let steps = row["custom_steps_separated"]
            .as_array()
            .ok_or(Error::Malformed)?;
        if steps.len() > 2048 {
            return Err(Error::ResponseTooLarge);
        }
        for (index, step) in steps.iter().enumerate() {
            record_sync::clean(step)?;
            // Shared steps are separate resources. Neither fetch them nor
            // attribute their expanded content to this case's own fields.
            if !step["shared_step_id"].is_null() {
                id(step, "shared_step_id")?;
                continue;
            }
            let step_no = index + 1;
            add(&format!("Step {step_no} / Action"), &step["content"])?;
            add(
                &format!("Step {step_no} / Expected result"),
                &step["expected"],
            )?;
        }
    }
    if records.is_empty() {
        records.push(SourceRecord {
            locator: format!("Case C{case} / Title"),
            text: title.into(),
        });
    }
    if records.len() > 2048 || records.iter().map(|r| r.text.len()).sum::<usize>() > 1024 * 1024 {
        return Err(Error::ResponseTooLarge);
    }
    // Equal text and updated_on do not prove the same step boundaries.
    let stamp = updated.to_string();
    let mut fields = vec!["testrail-case-v2", collection, &case, &stamp, title];
    for record in &records {
        fields.extend([record.locator.as_str(), record.text.as_str()]);
    }
    let revision = revision(&fields);
    let document = Document {
        id: case,
        collection: collection.into(),
        title: title.into(),
        revision,
        text: records
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        url: None,
        updated_at: Some(DateTime::from_timestamp(updated, 0).ok_or(Error::Malformed)?),
        access: Access::Revalidate,
    };
    Ok(LocatedDocument { document, records })
}
