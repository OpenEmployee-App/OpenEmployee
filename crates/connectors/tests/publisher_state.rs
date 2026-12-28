mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn gitbook_distinguishes_an_inaccessible_space_from_a_missing_page() {
    let f = fixture(vec![
        reply("/spaces/S", json!({})).status(404),
        reply(
            "/spaces/S",
            json!({"id":"S","object":"space","revision":"R"}),
        ),
        reply("/spaces/S/content/pages", json!({})).status(404),
    ])
    .await;
    let c = Client::new("gitbook", &format!("{}/spaces/S", f.url), TOKEN).unwrap();
    for _ in 0..2 {
        assert_eq!(
            c.verify_record_departure("S", "P").await,
            Err(Error::Denied)
        );
    }
}

#[tokio::test]
async fn gitbook_requires_explicit_no_index_on_the_exact_stable_tree() {
    let base = "/spaces/S";
    let space = |rev| reply(base, json!({"id":"S","object":"space","revision":rev}));
    let page = |v| reply("/spaces/S/content/pages", json!({"pages":[v]}));
    let excluded = || page(json!({"id":"P","type":"document","noIndex":true}));
    let f=fixture(vec![
        space("R1"),page(json!({"id":"P","type":"document"})),space("R1"),
        space("R1"),page(json!({"id":"P","type":"document","condition":"staff","noIndex":true})),space("R1"),
        space("R1"),page(json!({"type":"group","hidden":true,"pages":[{"type":"document","id":"P","noIndex":true}]})),space("R1"),
        space("R1"),excluded(),space("R2"),
        space("R2"),excluded(),space("R2"),
    ]).await;
    let client = Client::new("gitbook", &format!("{}{base}", f.url), TOKEN).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Missing,
        Error::Missing,
        Error::CursorExpired,
    ] {
        assert_eq!(client.verify_record_departure("S", "P").await, Err(e));
    }
    client.verify_record_departure("S", "P").await.unwrap();
}

#[tokio::test]
async fn slab_checks_exact_post_and_organization_without_loading_its_content() {
    let lookup = |org, post| {
        reply("/graphql",json!({"data":{"organization":{"id":org},"post":post}})).authorization(TOKEN.into()).post(json!({"query":"query PostScope($id: ID!) { organization { id } post(id: $id) { id } }","variables":{"id":"P"}}))
    };
    let f = fixture(vec![
        lookup("O", json!(null)),
        lookup("O", json!({"id":"Q"})),
        lookup("X", json!({"id":"P"})),
        lookup("O", json!({"id":"P"})),
    ])
    .await;
    let c = Client::new("slab", &f.url, TOKEN).unwrap();
    for e in [
        Error::Missing,
        Error::Malformed,
        Error::Denied,
        Error::CursorExpired,
    ] {
        assert_eq!(c.verify_record_departure("O", "P").await, Err(e));
    }
}

#[tokio::test]
async fn document360_needs_an_explicit_exclusion_of_the_selected_translation() {
    let auth = |r: Exchange| r.anonymous().expect_header("api_token", TOKEN);
    let scope = |hidden| {
        auth(reply(
            "/ProjectVersions",
            json!({"success":true,"data":[{"id":"V1","is_public":true,"is_deprecated":false,"version_code_name":"Guide","language_versions":[{"code":"en","hidden":hidden,"site_protection_level":0}]}]}),
        ))
    };
    let article = |lang, exclude| {
        auth(reply(
            "/Articles/A/en?is_published=true&is_for_display=false&append_sas_token=false",
            json!({"success":true,"data":{"id":"A","project_version_id":"V1","lang_code":lang,"version_number":3,"public_version":3,"hidden":false,"is_fall_back_content":false,"security_visibility":0,"exclude_from_external_search":exclude}}),
        ))
    };
    let f = fixture(vec![
        scope(false),
        article("fr", true),
        scope(false),
        article("en", false),
        scope(false),
        scope(false),
        article("en", true),
        scope(true),
        scope(false),
        article("en", true),
        scope(false),
    ])
    .await;
    let c = Client::new("document360", &f.url, TOKEN).unwrap();
    for e in [Error::Denied, Error::CursorExpired, Error::Denied] {
        assert_eq!(c.verify_record_departure("V1|en", "A").await, Err(e));
    }
    c.verify_record_departure("V1|en", "A").await.unwrap();
}

#[tokio::test]
async fn gitbook_rejects_malformed_visibility_before_hydration() {
    let root = "/spaces/S";
    let f = fixture(vec![reply(
        root,
        json!({"id":"S","object":"space","revision":"R1","title":"Ops","archived":"false"}),
    )])
    .await;
    let c = Client::new("gitbook", &format!("{}{root}", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn document360_rejects_unavailable_article_visibility() {
    let auth = |r: Exchange| r.anonymous().expect_header("api_token", TOKEN);
    let f=fixture(vec![
        auth(reply("/ProjectVersions",json!({"success":true,"data":[{"id":"V1","is_public":true,"is_deprecated":false,"version_code_name":"Guide","language_versions":[{"code":"en","hidden":false,"site_protection_level":0}]}]}))),
        auth(reply("/ProjectVersions/V1/articles?lang_code=en&page=0&hits_per_page=4&security_visibility=0",json!({"success":true,"data":[{"id":"X","public_version":3}],"pagination":null}))),
    ]).await;
    let c = Client::new("document360", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("V1|en", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn slab_rejects_a_singular_error_alongside_results() {
    let op = json!({"query":"query Posts($q: String!, $after: String) { organization { id } search(query: $q, types: [POST], first: 25, after: $after) { edges { node { ... on PostSearchResult { post { id title content updatedAt } } } } pageInfo { endCursor hasNextPage } } }","variables":{"q":"","after":null}});
    let f=fixture(vec![reply("/graphql",json!({"error":"access changed","data":{"organization":{"id":"O"},"search":{"edges":[],"pageInfo":{"hasNextPage":false}}}})).authorization(TOKEN.into()).post(op)]).await;
    let c = Client::new("slab", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("O", None).await, Err(Error::Malformed));
}
