mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn salesforce_rejects_a_short_complete_soql_result() {
    let f=fixture(vec![reply("/query?q=SELECT+Id%2CName%2CDescription%2CLastModifiedDate+FROM+Account+ORDER+BY+Id+LIMIT+51",json!({"done":true,"records":[],"totalSize":1}))]).await;
    let c = Client::new("salesforce", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("Account", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn hubspot_rejects_a_partial_crm_listing() {
    let f = fixture(vec![reply(
        "/objects/companies?limit=50&properties=name%2Cdescription&archived=false",
        json!({"results":[],"status":"error","message":"request failed"}),
    )])
    .await;
    let c = Client::new("hubspot", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("companies", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn airtable_scopes_even_single_record_reads_to_one_current_text_field() {
    let meta = "/meta/bases/appA/tables";
    let scan = "/appA/tblB?fields%5B%5D=fldC&returnFieldsByFieldId=true&pageSize=50";
    let read = format!("{scan}&filterByFormula=RECORD_ID%28%29%3D%27rec123%27");
    let schema = json!({"tables":[{"id":"tblB","name":"Customers","fields":[{"id":"fldC","name":"Notes","type":"multilineText"},{"id":"fldSecret","type":"multipleAttachments","name":"Evidence"}]}]});
    let mut changed = schema.clone();
    changed["tables"][0]["fields"][0]["type"] = "formula".into();
    let data = json!({"records":[{"id":"rec123","fields":{"fldC":"Contract renewal"}}]});
    let mut broad = data.clone();
    broad["records"][0]["fields"]["fldSecret"] = "private".into();
    let f = fixture(vec![
        reply(
            "/meta/bases",
            json!({"bases":[{"id":"appA","name":"Accounts"}]}),
        ),
        reply(meta, schema.clone()),
        reply(meta, schema.clone()),
        reply(scan, data.clone()),
        reply(meta, schema.clone()),
        reply(meta, schema.clone()),
        reply(&read, data),
        reply(meta, schema.clone()),
        reply(meta, schema),
        reply(&read, broad),
        reply(meta, changed),
    ])
    .await;
    let c = Client::new("airtable", &f.url, TOKEN).unwrap();
    let d = c.discover(None).await.unwrap();
    assert_eq!(d.items.len(), 1);
    let col = &d.items[0].id;
    let items = c.scan(col, None).await.unwrap().items;
    assert_eq!(items[0].text, "Contract renewal");
    assert_eq!(c.read(col, "rec123").await.unwrap(), items[0]);
    assert_eq!(c.read(col, "rec123").await, Err(Error::Denied));
    assert_eq!(c.read(col, "rec123").await, Err(Error::Denied));
    assert_eq!(
        c.read(col, "rec123' OR true").await,
        Err(Error::InvalidInput)
    );
}

#[tokio::test]
async fn salesforce_uses_fixed_soql_and_does_not_substitute_another_object() {
    let row = json!({"attributes":{"type":"Account"},"Id":"001000000000001","Name":"Northstar","Description":"Renew in March","LastModifiedDate":"2026-01-01T01:01:01.000+0000"});
    let mut denied = row.clone();
    denied["attributes"]["type"] = "Opportunity".into();
    let read =
        "/sobjects/Account/001000000000001?fields=Id%2CName%2CDescription%2CLastModifiedDate";
    let f=fixture(vec![
        reply("/sobjects",json!({"sobjects":[{"name":"Account","queryable":true,"label":"Account"},{"name":"Contact","queryable":true,"label":"Contact"}]})),
        reply("/query?q=SELECT+Id%2CName%2CDescription%2CLastModifiedDate+FROM+Account+ORDER+BY+Id+LIMIT+51",json!({"done":true,"totalSize":1,"records":[row]})),
        reply(read,row),reply(read,denied),
    ]).await;
    let c = Client::new("salesforce", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items.len(), 1);
    assert_eq!(
        c.scan("Account WHERE Id='1'", None).await,
        Err(Error::InvalidInput)
    );
    assert_eq!(
        c.scan("Account", Some("abc' OR Name != ''")).await,
        Err(Error::InvalidInput)
    );
    let row = c.scan("Account", None).await.unwrap().items.remove(0);
    assert_eq!(c.read("Account", &row.id).await.unwrap(), row);
    assert_eq!(c.read("Account", &row.id).await, Err(Error::Denied));
}

#[tokio::test]
async fn hubspot_object_probes_are_independent_and_omit_other_properties() {
    let row = json!({"id":"123","archived":false,"properties":{"name":"Northstar","description":"Renewal","private":"internal"},"updatedAt":"2026-08-01T10:30:00Z"});
    let mut archived = row.clone();
    archived["archived"] = true.into();
    let read = "/objects/companies/123?properties=name%2Cdescription&archived=false";
    let f = fixture(vec![
        reply(
            "/objects/companies?limit=1&properties=name&archived=false",
            json!({"results":[row]}),
        ),
        reply(
            "/objects/deals?limit=1&properties=dealname&archived=false",
            json!({}),
        )
        .status(403),
        reply(
            "/objects/companies?limit=50&properties=name%2Cdescription&archived=false",
            json!({"results":[row],"paging":{"next":{"after":"A+7"}}}),
        ),
        reply(
            "/objects/companies?limit=50&properties=name%2Cdescription&archived=false&after=A%2B7",
            json!({"results":[]}),
        ),
        reply(
            "/objects/companies?limit=50&properties=name%2Cdescription&archived=false",
            json!({"results":[row],"paging":{"next":{"after":"A+7"}}}),
        ),
        reply(
            "/objects/companies/search",
            json!({"results":[row],"total":1}),
        )
        .post(json!({"query":"north","properties":["name","description"],"limit":50})),
        reply(read, row),
        reply(read, archived),
    ])
    .await;
    let c = Client::new("hubspot", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items.len(), 1);
    let scan = c.scan("companies", None).await.unwrap();
    assert_eq!(
        c.scan("deals", scan.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
    assert!(
        c.scan("companies", scan.next.as_deref())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let p = c.search("companies", "north", None).await.unwrap();
    assert_eq!(p.items, scan.items);
    assert!(!serde_json::to_string(&p).unwrap().contains("internal"));
    assert_eq!(c.read("companies", "123").await.unwrap(), p.items[0]);
    assert_eq!(c.read("companies", "123").await, Err(Error::Denied));
}

#[tokio::test]
async fn salesforce_confirms_only_soft_deleted_records_of_the_selected_object() {
    let id = "001000000000001";
    let path =
        "/queryAll?q=SELECT+Id%2CIsDeleted+FROM+Account+WHERE+Id+%3D+%27001000000000001%27+LIMIT+1";
    let ticket = |s: &str, v| {
        reply(
            path,
            json!({"done":true,"totalSize":1,"records":[{"Id":s,"attributes":{"type":"Account"},"IsDeleted":v}]}),
        )
    };
    let f=fixture(vec![
        reply(path,json!({"totalSize":0,"done":true,"records":[]})),
        reply(path,json!({"totalSize":1,"done":true,"records":[{"Id":id,"attributes":{"type":"Case"},"IsDeleted":true}]})),
        ticket("001000000000002",json!(true)),
        ticket(id,json!("true")),
        ticket(id,json!(false)),
        ticket(id,json!(true)),
    ]).await;
    let c = Client::new("salesforce", &f.url, TOKEN).unwrap();
    assert_eq!(
        c.verify_record_departure("Contact", id).await,
        Err(Error::InvalidInput)
    );
    assert_eq!(
        c.verify_record_departure("Account", "bad-id").await,
        Err(Error::InvalidInput)
    );
    for err in [
        Error::Missing,
        Error::Denied,
        Error::Malformed,
        Error::Malformed,
        Error::CursorExpired,
    ] {
        assert_eq!(c.verify_record_departure("Account", id).await, Err(err));
    }
    c.verify_record_departure("Account", id).await.unwrap();
}

#[tokio::test]
async fn hubspot_looks_up_archives_only_after_a_missing_active_record() {
    let current = "/objects/deals/123?properties=hs_object_id&archived=false";
    let archived = "/objects/deals/123?properties=hs_object_id&archived=true";
    let missing = || reply(current, json!({})).status(404);
    let current_row = json!({"id":"123","archived":false,"properties":{"hs_object_id":"123"}});
    let deleted = json!({"id":"123","archived":true,"archivedAt":"2026-12-13T12:00:00Z","properties":{"hs_object_id":"123"}});
    let mut other = deleted.clone();
    other["properties"]["hs_object_id"] = "124".into();
    let mut unidentified = deleted.clone();
    unidentified["properties"] = json!({});
    let f = fixture(vec![
        reply(current, json!({})).status(403),
        reply(current, current_row),
        missing(),
        reply(archived, json!({})).status(404),
        missing(),
        reply(archived, other),
        missing(),
        reply(archived, unidentified),
        missing(),
        reply(
            archived,
            json!({"id":"123","archived":true,"properties":{"hs_object_id":"123"}}),
        ),
        missing(),
        reply(archived, deleted),
    ])
    .await;
    let c = Client::new("hubspot", &f.url, TOKEN).unwrap();
    for err in [
        Error::Denied,
        Error::CursorExpired,
        Error::Missing,
        Error::Malformed,
        Error::Malformed,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("deals", "123").await, Err(err));
    }
    c.verify_record_departure("deals", "123").await.unwrap();
}
