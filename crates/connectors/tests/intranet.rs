mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn axero_rejects_ignored_entity_or_space_filters() {
    let auth = |r: Exchange| r.anonymous().expect_header("rest-api-key", TOKEN);
    let list = "/content/list?EntityType=9&SortColumn=DateUpdated&SortOrder=1&StartPage=1&PageLength=25&WithComments=false&LogView=false";
    let row = json!({"SpaceID":7,"SpaceName":"Finance","EntityType":9,"StatusID":1,"ContentID":42,"ContentTitle":"Terms",
        "ContentBody":"<p>Review the contract</p>","DateUpdated":"2026-10-15T01:30:00Z"});
    let mut other = row.clone();
    other["SpaceID"] = 33.into();
    let mut wrong_kind = row.clone();
    wrong_kind["EntityType"] = 3.into();
    let f = fixture(vec![
        auth(reply(list, json!({"ResponseData":[row],"TotalRecords":1}))),
        auth(reply(
            &format!("{list}&SpaceID=7"),
            json!({"ResponseData":[row],"TotalRecords":1}),
        )),
        auth(reply(
            "/content/42?LogView=false",
            json!({"ResponseData":row}),
        )),
        auth(reply(
            "/content/42?LogView=false",
            json!({"ResponseData":other}),
        )),
        auth(reply(
            "/content/42?LogView=false",
            json!({"ResponseData":wrong_kind}),
        )),
    ])
    .await;
    let c = Client::new("axero", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "7");
    assert_eq!(c.scan("not-an-id", None).await, Err(Error::InvalidInput));
    let page = c.scan("7", None).await.unwrap();
    assert_eq!(page.items[0].text, "Review the contract");
    assert_eq!(c.read("7", "42").await.unwrap(), page.items[0]);
    assert_eq!(c.read("7", "42").await, Err(Error::Denied));
    assert_eq!(c.read("7", "42").await, Err(Error::Denied));
}

#[tokio::test]
async fn lumapps_only_indexes_the_selected_instances_live_language() {
    let row = json!({"uid":"A","instance":{"id":"HQ"},"title":{"en":"Terms","fr":"Conditions"},"status":"LIVE","updatedAt":"2026-10-01T11:15:00Z",
        "template":{"components":[{"cells":[{"widgets":[{"properties":{"html":{"en":"<b>Read the terms</b>","fr":"Non"}}},
            {"hidden":true,"properties":{"text":"secret"}},{"properties":{"html":{"fr":"private fallback"}}}]}]}]}});
    let mut other = row.clone();
    other["instance"]["id"] = "OTHER".into();
    let mut draft = row.clone();
    draft["status"] = "DRAFT".into();
    let f=fixture(vec![
        reply("/content/list",json!({"items":[row],"more":false})).post(json!({"status":["LIVE"],"maxResults":25,"sortOrder":["-updatedAt"],"fields":"items(uid,instance,status,title),cursor,more"})),
        reply("/content/list",json!({"items":[row],"more":true,"cursor":"next"})).post(json!({"status":["LIVE"],"maxResults":25,"sortOrder":["-updatedAt"],
            "fields":"items(uid,instance,status,title,template,properties,updatedAt,link),cursor,more","instanceId":["HQ"],"lang":["en"]})),
        reply("/content/get?uid=A&lang=en",row),
        reply("/content/get?uid=A&lang=en",other),
        reply("/content/get?uid=A&lang=en",draft),
    ]).await;
    let c = Client::new("lumapps", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items.len(), 2);
    let p = c.scan("HQ|en", None).await.unwrap();
    assert_eq!(
        c.scan("HQ|fr", p.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(p.items[0].text, "Read the terms");
    assert_eq!(c.read("HQ|en", "A").await.unwrap(), p.items[0]);
    assert_eq!(c.read("HQ|en", "A").await, Err(Error::Denied));
    assert_eq!(c.read("HQ|en", "A").await, Err(Error::Denied));
}
