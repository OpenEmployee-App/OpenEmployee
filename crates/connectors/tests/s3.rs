mod common;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::{Value, json};

fn client(provider: &str, region: &str, f: &Fixture) -> Client {
    let credentials=json!({"region":region,"access_key_id":"fixture-user","secret_access_key":"fixture-signing-secret"}).to_string();
    Client::new(provider, &format!("{}/demo", f.url), &credentials).unwrap()
}

fn xml_reply(path: &str, body: &str, region: &'static str) -> Exchange {
    reply(path, Value::Null).text(body).signed(region)
}

const FIRST: &str = "/demo?list-type=2&max-keys=4";
const PREFIX: &str = "/demo?list-type=2&max-keys=1&prefix=report.txt";
const GONE: &str =
    "<Error><Code>NoSuchKey</Code><Key>report.txt</Key><BucketName>demo</BucketName></Error>";
const ROW: &str = "<Contents><Key>report.txt</Key><ETag>&quot;v1&quot;</ETag><LastModified>2026-12-01T00:00:00Z</LastModified></Contents>";

#[tokio::test]
async fn contradictory_empty_bucket_is_not_a_terminal_page() {
    let partial = "<ListBucketResult><Name>demo</Name><IsTruncated>false</IsTruncated><KeyCount>1</KeyCount></ListBucketResult>";
    let f = fixture(vec![xml_reply(FIRST, partial, "us-east-1")]).await;
    assert_eq!(
        client("s3", "us-east-1", &f).scan("demo", None).await,
        Err(Error::Malformed)
    );
}

#[tokio::test]
async fn successful_download_cannot_substitute_a_different_entity_tag() {
    let page = format!(
        "<ListBucketResult><Name>demo</Name><IsTruncated>false</IsTruncated>{ROW}</ListBucketResult>"
    );
    let f = fixture(vec![
        xml_reply(FIRST, &page, "auto"),
        xml_reply("/demo/report.txt", "newer body", "auto")
            .expect_header("if-match", "\"v1\"")
            .header("etag", "\"v2\""),
    ])
    .await;
    assert!(matches!(
        client("r2", "auto", &f).scan("demo", None).await,
        Err(Error::Unavailable)
    ));
}

#[tokio::test]
async fn accepts_a_server_side_max_keys_cap_above_requested_page_size() {
    let page = format!(
        "<ListBucketResult><Name>demo</Name><MaxKeys>1000</MaxKeys><IsTruncated>false</IsTruncated>{ROW}</ListBucketResult>"
    );
    let f = fixture(vec![
        xml_reply(FIRST, &page, "us-east-1"),
        xml_reply("/demo/report.txt", "fixture body", "us-east-1")
            .header("etag", "\"v1\"")
            .expect_header("if-match", "\"v1\""),
    ])
    .await;
    let result = client("s3", "us-east-1", &f).scan("demo", None).await;
    assert_eq!(result.unwrap().items.len(), 1);
}

#[tokio::test]
async fn a_large_server_cap_never_expands_the_requested_page() {
    let rows = (0..5)
        .map(|n| ROW.replace("report.txt", &format!("report-{n}.bin")))
        .collect::<String>();
    let page = format!(
        "<ListBucketResult><Name>demo</Name><MaxKeys>1000</MaxKeys><KeyCount>5</KeyCount><IsTruncated>false</IsTruncated>{rows}</ListBucketResult>"
    );
    let f = fixture(vec![xml_reply(FIRST, &page, "us-east-1")]).await;
    assert_eq!(
        client("s3", "us-east-1", &f).scan("demo", None).await,
        Err(Error::Malformed)
    );
}

#[tokio::test]
async fn a_conditional_download_requires_the_complete_object() {
    let page = format!(
        "<ListBucketResult><Name>demo</Name><IsTruncated>false</IsTruncated>{ROW}</ListBucketResult>"
    );
    for (status, ranged) in [(203, false), (206, false), (200, true)] {
        let mut object = xml_reply("/demo/report.txt", "part", "us-east-1")
            .expect_header("if-match", "\"v1\"")
            .header("etag", "\"v1\"")
            .status(status);
        if ranged {
            object = object.header("content-range", "bytes 0-3/128");
        }
        let f = fixture(vec![xml_reply(FIRST, &page, "us-east-1"), object]).await;
        assert_eq!(
            client("s3", "us-east-1", &f).scan("demo", None).await,
            Err(Error::Malformed),
            "status {status}, ranged {ranged}"
        );
    }
}

#[tokio::test]
async fn signed_reads_bind_bucket_key_and_entity_tag_across_s3_compatible_providers() {
    let xml = r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>demo</Name><IsTruncated>false</IsTruncated><Contents><Key>docs/quarter #2.txt</Key><LastModified>2026-06-23T15:06:00Z</LastModified><ETag>&quot;version2&quot;</ETag></Contents></ListBucketResult>"#;
    for (provider, region) in [
        ("s3", "us-east-1"),
        ("r2", "auto"),
        ("oci.storage", "us-ashburn-1"),
    ] {
        let listed = |path: &str| reply(path, Value::Null).text(xml).signed(region);
        let content = || {
            reply("/demo/docs/quarter%20%232.txt", Value::Null)
                .text("Billing report")
                .signed(region)
                .header("etag", "\"version2\"")
                .expect_header("if-match", "\"version2\"")
        };
        let prefix = "/demo?list-type=2&max-keys=1&prefix=docs%2Fquarter%20%232.txt";
        let f = fixture(vec![
            listed("/demo?list-type=2&max-keys=1"),
            listed("/demo?list-type=2&max-keys=4"),
            content(),
            listed(prefix),
            content(),
            listed(prefix),
            content().status(412),
            listed("/demo?list-type=2&max-keys=4"),
        ])
        .await;
        let creds=json!({"region":region,"access_key_id":"fixture-user","secret_access_key":"fixture-signing-secret"}).to_string();
        let c = Client::new(provider, &format!("{}/demo", f.url), &creds).unwrap();
        assert_eq!(c.discover(None).await.unwrap().items[0].id, "demo");
        let row = c.scan("demo", None).await.unwrap().items.remove(0);
        assert_eq!(row.text, "Billing report");
        assert_eq!(c.read("demo", &row.id).await.unwrap(), row);
        assert_eq!(c.read("demo", &row.id).await, Err(Error::Unavailable));
        assert_eq!(c.scan("unauthorized", None).await, Err(Error::Denied));
    }
}

#[tokio::test]
async fn storage_continuations_never_replace_the_endpoint_and_partial_xml_fails() {
    let f=fixture(vec![
        reply("/demo?list-type=2&max-keys=4",Value::Null).signed("us-east-1")
            .text("<ListBucketResult><Name>demo</Name><IsTruncated>true</IsTruncated><NextContinuationToken>token+/=</NextContinuationToken></ListBucketResult>"),
        reply("/demo?continuation-token=token%2B%2F%3D&list-type=2&max-keys=4",Value::Null).signed("us-east-1")
            .text("<ListBucketResult><Name>demo</Name><IsTruncated>true</IsTruncated></ListBucketResult>"),
    ]).await;
    let creds=json!({"region":"us-east-1","access_key_id":"fixture-user","secret_access_key":"fixture-signing-secret"}).to_string();
    let c = Client::new("s3", &format!("{}/demo", f.url), &creds).unwrap();
    let page = c.scan("demo", None).await.unwrap();
    assert_eq!(
        c.scan("demo", page.next.as_deref()).await,
        Err(Error::Malformed)
    );
}

#[tokio::test]
async fn bucket_list_requires_coherent_scope_counts_and_unique_xml_fields() {
    let fragments = [
        "<Name>demo</Name>".into(),
        "<IsTruncated>true</IsTruncated>".into(),
        "<NextContinuationToken>next</NextContinuationToken>".into(),
        "<MaxKeys>1</MaxKeys>".into(),
        "<ContinuationToken>old</ContinuationToken>".into(),
        "<CommonPrefixes><Prefix>docs/</Prefix></CommonPrefixes>".into(),
        "<Error><Code>AccessDenied</Code></Error>".into(),
        "<StartAfter>early</StartAfter>".into(),
        "<EncodingType>url</EncodingType>".into(),
        format!("{ROW}{ROW}"),
        ROW.replace("report.txt", "report.txt</Key><Key>other.txt"),
        ROW.replace("report.txt", "report.txt<Other/>suffix"),
        ROW.replace("v1", "v1&quot;,&quot;v2"),
    ];
    let mut cases=fragments.iter().map(|extra|xml_reply(FIRST,&format!(
        "<ListBucketResult><Name>demo</Name><IsTruncated>false</IsTruncated>{extra}</ListBucketResult>"),"us-east-1")).collect::<Vec<_>>();
    cases.push(xml_reply(FIRST,"<ListBucketResult><Name>demo</Name><IsTruncated>false</IsTruncated><Prefix>hidden/</Prefix></ListBucketResult>","us-east-1"));
    let f = fixture(cases).await;
    let c = client("s3", "us-east-1", &f);
    for _ in 0..fragments.len() {
        assert_eq!(c.scan("demo", None).await, Err(Error::Malformed));
    }
    assert_eq!(c.scan("demo", None).await, Err(Error::Denied));
}

#[tokio::test]
async fn missing_object_requires_both_a_complete_exact_prefix_and_specific_error() {
    let listed = "<ListBucketResult><Name>demo</Name><Prefix>report.txt</Prefix><IsTruncated>false</IsTruncated><KeyCount>0</KeyCount></ListBucketResult>";
    let prefix = |body: &str| xml_reply(PREFIX, body, "us-east-1");
    let missing = |body: &str| xml_reply("/demo/report.txt", body, "us-east-1").status(404);
    let f = fixture(vec![
        prefix(&listed.replace("<KeyCount>0</KeyCount>", "")),
        prefix(&listed.replace("<Prefix>report.txt</Prefix>", "")),
        prefix(&listed.replace("report.txt", "restricted/")),
        prefix(&listed.replace(
            "false</IsTruncated>",
            "true</IsTruncated><NextContinuationToken>more</NextContinuationToken>",
        )),
        prefix(listed),
        missing(""),
        prefix(listed),
        missing(&GONE.replace("NoSuchKey", "NoSuchBucket")),
        prefix(listed),
        missing(&GONE.replace("demo", "other")),
        prefix(listed),
        missing(&GONE.replace("report.txt", "report.txt.bak")),
        prefix(listed),
        xml_reply("/demo/report.txt", "do not import", "us-east-1"),
        prefix(listed),
        missing(GONE),
    ])
    .await;
    let c = client("s3", "us-east-1", &f);
    let id = URL_SAFE_NO_PAD.encode("report.txt");
    let check = || c.verify_bucket_departure("demo", &id);
    for err in [
        Error::Malformed,
        Error::Malformed,
        Error::Denied,
        Error::Malformed,
        Error::Missing,
        Error::Missing,
        Error::Malformed,
        Error::Malformed,
        Error::CursorExpired,
    ] {
        assert_eq!(check().await, Err(err));
    }
    assert_eq!(check().await, Ok(()));
}

#[tokio::test]
async fn garage_departure_requires_the_exact_signed_bucket_and_encoded_key() {
    let key = "docs/quarter #2%2F.txt";
    let id = URL_SAFE_NO_PAD.encode(key);
    let encoded = "docs/quarter%20%232%252F.txt";
    let path = format!("/demo/{encoded}");
    let page = format!(
        "<ListBucketResult><Name>demo</Name><Prefix>{key}</Prefix><IsTruncated>false</IsTruncated><KeyCount>0</KeyCount><MaxKeys>1</MaxKeys></ListBucketResult>"
    );
    let prefix = "/demo?list-type=2&max-keys=1&prefix=docs%2Fquarter%20%232%252F.txt";
    let errors = [
        String::new(),
        format!("<Resource>/other/{encoded}</Resource>"),
        format!("<Resource>/demo/{key}</Resource>"),
        format!("<Resource>{path}.bak</Resource>"),
        format!("<Resource>{path}</Resource><Resource>{path}</Resource>"),
        format!("<Resource>{path}</Resource><BucketName>other</BucketName>"),
        format!("<Resource>{path}</Resource><Key>different.txt</Key>"),
        format!("<Resource>/other/{encoded}</Resource><Key>{key}</Key>"),
        format!("<Resource>{path}</Resource>"),
    ];
    let mut requests = Vec::new();
    for fields in &errors {
        let body = format!(
            "<Error><Code>NoSuchKey</Code><Message>Not found</Message>{fields}<Region>garage</Region></Error>"
        );
        requests.push(xml_reply(prefix, &page, "garage"));
        requests.push(xml_reply(&path, &body, "garage").status(404));
    }
    let f = fixture(requests).await;
    let c = client("s3", "garage", &f);
    for _ in 1..errors.len() {
        assert_eq!(
            c.verify_bucket_departure("demo", &id).await,
            Err(Error::Malformed)
        );
    }
    assert_eq!(c.verify_bucket_departure("demo", &id).await, Ok(()));
}

#[tokio::test]
async fn resource_only_does_not_identify_a_bucket_at_an_unscoped_endpoint() {
    let listed = "<ListBucketResult><Name>demo</Name><Prefix>report.txt</Prefix><IsTruncated>false</IsTruncated><KeyCount>0</KeyCount></ListBucketResult>";
    let f = fixture(vec![
        xml_reply(
            "/?list-type=2&max-keys=1&prefix=report.txt",
            listed,
            "garage",
        ),
        xml_reply(
            "/report.txt",
            "<Error><Code>NoSuchKey</Code><Resource>/report.txt</Resource></Error>",
            "garage",
        )
        .status(404),
    ])
    .await;
    let credentials = json!({"region":"garage","access_key_id":"fixture-user","secret_access_key":"fixture-signing-secret"}).to_string();
    let c = Client::new("s3", &f.url, &credentials).unwrap();
    assert_eq!(
        c.verify_bucket_departure("demo", &URL_SAFE_NO_PAD.encode("report.txt"))
            .await,
        Err(Error::Malformed)
    );
}
