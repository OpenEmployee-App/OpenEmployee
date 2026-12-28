use super::super::tests::{Temp, sample};
use super::*;
use axum::{
    Json, Router,
    body::Bytes,
    extract::Query,
    http::{HeaderMap, Method, Uri},
    response::IntoResponse,
};
use std::{
    collections::HashMap,
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
};

fn operator(dir: &Path) -> Publish {
    let package = sample(dir);
    let path = package.output.clone();
    let report = generate(package).unwrap();
    let token_file = dir.join("delegated.token");
    let mut token = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&token_file)
        .unwrap();
    token.write_all(b"fixture-token\n").unwrap();
    Publish {
        package: path,
        approve_sha256: report["sha256"].as_str().unwrap().to_owned(),
        tenant_id: Uuid::from_u128(4),
        token_file,
        publish_now: false,
    }
}

#[test]
fn only_unmodified_packages_and_private_token_files_are_accepted() {
    let dir = Temp::new();
    let args = operator(&dir.0);
    let mut zip = fs::read(&args.package).unwrap();
    assert_eq!(inspect(&zip).unwrap().id, Uuid::from_u128(2));
    zip.push(0);
    assert!(inspect(&zip).is_err());
    assert!(authorization(&args.token_file).unwrap().is_sensitive());
    let link = dir.0.join("link");
    std::os::unix::fs::symlink(&args.token_file, &link).unwrap();
    assert!(authorization(&link).is_err());
    assert!(authorization(&dir.0).is_err());
    fs::write(&args.token_file, b"multi\nline").unwrap();
    assert!(authorization(&args.token_file).is_err());
    fs::write(&args.token_file, vec![b'x'; 32769]).unwrap();
    assert!(authorization(&args.token_file).is_err());
    fs::write(&args.token_file, b"fixture-token").unwrap();
    fs::set_permissions(&args.token_file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(authorization(&args.token_file).is_err());
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Review,
    Publish,
    OtherTenant,
    Exists,
    Malformed,
    Redirect,
    BadReceipt,
    Incomplete,
    Denied,
    ThrottledUpload,
    ConflictingReceipt,
    BlockedLookup {
        catalog: bool,
        status: StatusCode,
        delay: Option<&'static str>,
    },
}

async fn exercise(case: Case) {
    let dir = Temp::new();
    let mut args = operator(&dir.0);
    args.publish_now = case == Case::Publish;
    let package = fs::read(&args.package).unwrap();
    let app = Uuid::from_u128(2);
    let catalog = Uuid::from_u128(99);
    let tenant = args.tenant_id;
    let received = Arc::new(Mutex::new(Vec::new()));
    let recorded = received.clone();
    let handler = move |method: Method,
                        uri: Uri,
                        Query(query): Query<HashMap<String, String>>,
                        headers: HeaderMap,
                        body: Bytes| {
        let path = uri.path().to_owned();
        let number = {
            let mut requests = recorded.lock().unwrap();
            requests.push((method.clone(), path.clone(), query, headers, body));
            requests.len()
        };
        async move {
            if let Case::BlockedLookup {
                catalog,
                status,
                delay,
            } = case
                && number == if catalog { 2 } else { 1 }
            {
                let error = json!({"message":"private provider error"});
                let mut response =
                    (status, Json(json!({"error":error, "value":[]}))).into_response();
                if let Some(delay) = delay {
                    response
                        .headers_mut()
                        .insert(RETRY_AFTER, HeaderValue::from_static(delay));
                }
                return response;
            }
            match (method, path.as_str()) {
                (Method::GET, "/v1.0/organization") => {
                    let id = if case == Case::OtherTenant {
                        Uuid::nil()
                    } else {
                        tenant
                    };
                    Json(json!({"value":[{"id":id}]})).into_response()
                }
                (Method::GET, "/v1.0/appCatalogs/teamsApps") => {
                    let listing = match case {
                        Case::Malformed => json!([]),
                        Case::Exists => json!({"value":[{"externalId":app}]}),
                        _ => json!({"value":[]}),
                    };
                    Json(listing).into_response()
                }
                (Method::POST, "/v1.0/appCatalogs/teamsApps") => match case {
                    Case::Redirect => {
                        (StatusCode::TEMPORARY_REDIRECT, [("location", "/other")]).into_response()
                    }
                    Case::Incomplete => (StatusCode::CREATED, "not a receipt").into_response(),
                    Case::Denied => {
                        (StatusCode::FORBIDDEN, "private provider error").into_response()
                    }
                    Case::ThrottledUpload => (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(RETRY_AFTER, "31")],
                        "private provider error",
                    )
                        .into_response(),
                    _ => {
                        let status = if case == Case::Publish {
                            StatusCode::OK
                        } else {
                            StatusCode::CREATED
                        };
                        let external = if case == Case::BadReceipt {
                            Uuid::nil()
                        } else {
                            app
                        };
                        let mut receipt = json!({"id":catalog,"externalId":external,"distributionMethod":"organization"});
                        if case == Case::ConflictingReceipt {
                            receipt["error"] = json!({"message":"private provider error"});
                        }
                        (status, Json(receipt)).into_response()
                    }
                },
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    };
    let api = Router::new().fallback(handler);
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let graph = format!("http://{}/v1.0", server.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(server, api).await.unwrap() });
    let client = client().build().unwrap();
    let retry = || Publish {
        package: dir.0.join("company.zip"),
        tenant_id: tenant,
        approve_sha256: digest(&package),
        token_file: dir.0.join("delegated.token"),
        publish_now: false,
    };
    let mut unapproved = retry();
    unapproved.approve_sha256 = "0".repeat(64);
    assert!(submit(unapproved, &client, &graph).await.is_err());
    assert!(received.lock().unwrap().is_empty());
    let mut result = submit(args, &client, &graph).await;
    let mut prior_reads = 0;
    if let Case::BlockedLookup {
        catalog,
        status,
        delay,
    } = case
    {
        let message = format!("{:#}", result.unwrap_err());
        assert!(!message.contains("fixture-token") && !message.contains("private provider error"));
        assert!(message.contains(if catalog {
            "Teams catalog"
        } else {
            "organization"
        }));
        assert!(message.contains(if catalog {
            "no upload attempted"
        } else {
            "no change attempted"
        }));
        if status == StatusCode::TOO_MANY_REQUESTS {
            assert!(message.contains("HTTP 429"));
            assert_eq!(
                message.contains("Wait at least 31 seconds"),
                delay == Some("31")
            );
            assert!(!message.contains("private-delay"));
        } else if status != StatusCode::OK {
            assert!(message.contains(&format!("HTTP {}", status.as_u16())));
            assert!(message.contains("Graph permissions"));
        }
        assert!(
            !dir.0
                .join(format!("teams-{tenant}-{app}.attempt.json"))
                .exists()
        );
        {
            let requests = received.lock().unwrap();
            assert_eq!(requests.len(), if catalog { 2 } else { 1 });
            prior_reads = requests.len();
            assert!(requests.iter().all(|r| r.0 == Method::GET));
            assert_eq!(requests[0].1, "/v1.0/organization");
            if catalog {
                assert_eq!(requests[1].1, "/v1.0/appCatalogs/teamsApps");
            }
        }
        // A new operator invocation repeats both checks before the single upload.
        result = submit(retry(), &client, &graph).await;
    }
    if matches!(
        case,
        Case::Publish | Case::Review | Case::BlockedLookup { .. }
    ) {
        let result = result.unwrap();
        assert_eq!(result["catalog_id"], catalog.to_string());
        assert_eq!(result["requires_review"], case != Case::Publish);
    } else {
        let message = format!("{:#}", result.unwrap_err());
        assert!(!message.contains("fixture-token") && !message.contains("private provider error"));
        if !matches!(case, Case::OtherTenant | Case::Exists | Case::Malformed) {
            assert!(message.contains("unconfirmed"));
        }
        if case == Case::ThrottledUpload {
            assert!(message.contains("HTTP 429") && message.contains("Keep the attempt file"));
            assert!(!message.contains("31 seconds") && !message.contains("no upload attempted"));
        }
    }
    let expected = match case {
        Case::OtherTenant => 1,
        Case::Exists | Case::Malformed => 2,
        _ => 3,
    };
    if expected == 3 {
        assert!(
            submit(retry(), &client, &graph)
                .await
                .unwrap_err()
                .to_string()
                .contains("prior Teams submission")
        );
        let entry =
            fs::read_to_string(dir.0.join(format!("teams-{tenant}-{app}.attempt.json"))).unwrap();
        assert!(!entry.contains("fixture-token"));
        assert_eq!(
            serde_json::from_str::<Value>(&entry).unwrap()["sha256"],
            digest(&package)
        );
    }
    let recorded = received.lock().unwrap();
    let requests = &recorded[prior_reads..];
    assert_eq!(requests.len(), expected);
    assert_eq!(requests[0].2["$select"], "id");
    if expected > 1 {
        assert_eq!(requests[1].2["$filter"], format!("externalId eq '{app}'"));
    }
    for (_, _, _, h, _) in requests.iter() {
        assert_eq!(h[AUTHORIZATION], "Bearer fixture-token");
    }
    if expected == 3 {
        let (method, path, params, h, body) = &requests[2];
        assert_eq!(method, Method::POST);
        assert_eq!(path, "/v1.0/appCatalogs/teamsApps");
        assert_eq!(
            params["requiresReview"],
            (case != Case::Publish).to_string()
        );
        assert_eq!(h[CONTENT_TYPE], "application/zip");
        assert_eq!(body.as_ref(), package);
    }
    server.abort();
}

#[tokio::test]
async fn catalog_review_and_immediate_publication_are_distinct() {
    exercise(Case::Review).await;
    exercise(Case::Publish).await;
}

#[tokio::test]
async fn wrong_tenant_or_existing_catalog_item_prevents_upload() {
    exercise(Case::OtherTenant).await;
    exercise(Case::Exists).await;
    exercise(Case::Malformed).await;
}

#[tokio::test]
async fn no_redirect_or_repeat_after_unconfirmed_graph_submission() {
    for case in [
        Case::Redirect,
        Case::BadReceipt,
        Case::Incomplete,
        Case::Denied,
        Case::ConflictingReceipt,
    ] {
        exercise(case).await;
    }
}

#[tokio::test]
async fn refused_graph_lookups_require_fresh_checks_before_one_catalog_upload() {
    for catalog in [false, true] {
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            exercise(Case::BlockedLookup {
                catalog,
                status,
                delay: None,
            })
            .await;
        }
    }
}

#[tokio::test]
async fn an_error_alongside_an_empty_catalog_does_not_authorize_upload() {
    exercise(Case::BlockedLookup {
        catalog: true,
        status: StatusCode::OK,
        delay: None,
    })
    .await;
}

#[tokio::test]
async fn throttled_graph_lookups_can_be_rechecked_but_an_upload_is_never_replayed() {
    for catalog in [false, true] {
        for delay in [Some("31"), Some("private-delay"), None] {
            exercise(Case::BlockedLookup {
                catalog,
                status: StatusCode::TOO_MANY_REQUESTS,
                delay,
            })
            .await;
        }
    }
    exercise(Case::ThrottledUpload).await;
}
