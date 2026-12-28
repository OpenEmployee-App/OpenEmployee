mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

const BASE: &str = "/w/api.php?action=query&format=json&formatversion=2";
const BODY: &str =
    "&prop=info%7Crevisions&inprop=url&rvslots=main&rvprop=ids%7Ctimestamp%7Ccontent";

#[tokio::test]
async fn wiki_refuses_to_accept_a_partial_batch_as_an_empty_namespace() {
    let route = format!(
        "{BASE}&generator=allpages&gapnamespace=0&gaplimit=10&gapfilterredir=nonredirects{BODY}"
    );
    let f = fixture(vec![reply(
        &route,
        json!({"batchcomplete":true,"errors":[{"code":"permissiondenied"}]}),
    )])
    .await;
    let c = Client::new("mediawiki", &format!("{}/w", f.url), TOKEN).unwrap();
    assert_eq!(c.scan("0", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn wiki_refuses_to_read_a_page_that_became_a_redirect() {
    let row = json!({"pageid":9,"ns":0,"redirect":true,"title":"Old","lastrevid":3,"revisions":[{"revid":3,"timestamp":"2026-02-10T01:23:00Z","slots":{"main":{"content":"#REDIRECT [[New]]"}}}]});
    let f = fixture(vec![
        reply(
            &format!("{BASE}&pageids=9{BODY}"),
            json!({"query":{"pages":[row]}}),
        )
        .anonymous(),
    ])
    .await;
    let c = Client::new("wikipedia", &format!("{}/w", f.url), "").unwrap();
    assert_eq!(c.read("0", "9").await, Err(Error::Denied));
}

#[tokio::test]
async fn mediawiki_verifies_namespace_and_refuses_suppressed_revisions() {
    let page = json!({"pageid":123,"ns":0,"title":"Guide","lastrevid":105,"revisions":[{"revid":105,"timestamp":"2026-01-01T00:00:00Z","slots":{"main":{"content":"Check [[Contracts]]"}}}]});
    let mut hidden = page.clone();
    hidden["revisions"][0]["texthidden"] = true.into();
    let mut moved = page.clone();
    moved["ns"] = 2.into();
    let scan =
        format!("{BASE}&generator=allpages&gapnamespace=0&gaplimit=10&gapfilterredir=nonredirects");
    let read = format!("{BASE}&pageids=123{BODY}");
    let search = format!("{BASE}&generator=search&gsrnamespace=0&gsrsearch=check&gsrlimit=10");
    let f=fixture(vec![
        reply(&format!("{BASE}&meta=siteinfo&siprop=namespaces"),json!({"query":{"namespaces":{"-1":{"id":-1,"name":"Special"},"0":{"id":0,"name":""}}}})),
        reply(&format!("{scan}{BODY}"),json!({"query":{"pages":[page]},"continue":{"gapcontinue":"SOPs","continue":"gapcontinue||"}})),
        reply(&format!("{scan}&continue=gapcontinue%7C%7C&gapcontinue=SOPs{BODY}"),json!({"batchcomplete":true})),
        reply(&format!("{scan}{BODY}"),json!({"query":{"pages":[page]},"continue":{"gapcontinue":"SOPs","continue":"gapcontinue||"}})),
        reply(&format!("{search}{BODY}"),json!({"query":{"pages":[page]},"continue":{"gsroffset":10,"continue":"gsroffset||"}})),
        reply(&format!("{search}&continue=gsroffset%7C%7C&gsroffset=10{BODY}"),json!({"batchcomplete":true})),
        reply(&read,json!({"query":{"pages":[page]}})),
        reply(&read,json!({"query":{"pages":[hidden]}})),
        reply(&read,json!({"query":{"pages":[moved]}})),
    ]).await;
    let c = Client::new("mediawiki", &format!("{}/w", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items.len(), 1);
    let page = c.scan("0", None).await.unwrap();
    assert_eq!(
        c.scan("1", page.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(page.items[0].text, "Check [[Contracts]]");
    assert!(
        c.scan("0", page.next.as_deref())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let matches = c.search("0", "check", None).await.unwrap();
    assert_eq!(matches.items, page.items);
    assert!(
        c.search("0", "check", matches.next.as_deref())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(c.read("0", "123").await.unwrap(), page.items[0]);
    assert_eq!(c.read("0", "123").await, Err(Error::Denied));
    assert_eq!(c.read("0", "123").await, Err(Error::Denied));
}

#[tokio::test]
async fn both_wikis_verify_namespace_changes_and_redirects_without_requesting_revision_text() {
    for provider in ["mediawiki", "wikipedia"] {
        let path = format!("{BASE}&pageids=123&prop=info");
        let info = |v| reply(&path, json!({"batchcomplete":true,"query":{"pages":[v]}}));
        let f = fixture(vec![
            info(json!({"pageid":123,"ns":0,"lastrevid":33})),
            info(json!({"pageid":123,"missing":true})),
            info(json!({"pageid":124,"ns":1,"lastrevid":33})),
            info(json!({"pageid":123,"ns":1,"lastrevid":33,"suppressed":true})),
            info(json!({"pageid":123,"ns":0,"lastrevid":33,"redirect":"true"})),
            info(json!({"pageid":123,"ns":1,"lastrevid":33})),
            info(json!({"pageid":123,"ns":0,"lastrevid":33,"redirect":true})),
        ])
        .await;
        let c = Client::new(provider, &format!("{}/w", f.url), TOKEN).unwrap();
        for e in [
            Error::CursorExpired,
            Error::Missing,
            Error::Malformed,
            Error::Denied,
            Error::Malformed,
        ] {
            assert_eq!(c.verify_record_departure("0", "123").await, Err(e));
        }
        c.verify_record_departure("0", "123").await.unwrap();
        c.verify_record_departure("0", "123").await.unwrap();
    }
}

#[tokio::test]
async fn public_wikipedia_is_explicit_and_uses_namespace_scoped_search() {
    assert!(matches!(
        Client::new("mediawiki", "https://wiki.example.com/w", ""),
        Err(Error::InvalidInput)
    ));
    assert!(matches!(
        Client::new("wikipedia", "https://en.wikipedia.org.other.invalid/w", ""),
        Err(Error::InvalidInput)
    ));
    let search = format!("{BASE}&generator=search&gsrnamespace=0&gsrsearch=rust&gsrlimit=10{BODY}");
    let data = json!({"query":{"pages":[{"pageid":9,"ns":0,"title":"Rust","lastrevid":3,
        "revisions":[{"revid":3,"timestamp":"2026-02-10T01:23:00Z","slots":{"main":{"content":"Programming language"}}}]}]}});
    let f=fixture(vec![
        reply(&format!("{BASE}&meta=siteinfo&siprop=namespaces"),json!({"query":{"namespaces":{"0":{"id":0,"name":""}}}})).anonymous(),
        reply(&format!("{BASE}&generator=allpages&gapnamespace=0&gaplimit=10&gapfilterredir=nonredirects{BODY}"),data.clone()).anonymous(),
        reply(&search,data.clone()).anonymous(),
        reply(&format!("{BASE}&pageids=9{BODY}"),data).anonymous(),
    ]).await;
    let c = Client::new("wikipedia", &format!("{}/w", f.url), "").unwrap();
    let collection = c.discover(None).await.unwrap().items.remove(0);
    assert_eq!(collection.name, "Main");
    let page = c.scan(&collection.id, None).await.unwrap();
    let hit = c.search("0", "rust", None).await.unwrap().items.remove(0);
    assert_eq!(hit, page.items[0]);
    assert_eq!(hit.text, "Programming language");
    assert_eq!(c.read(&collection.id, &hit.id).await.unwrap(), hit);
}
