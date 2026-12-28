use super::*;

const HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nSet-Cookie: upstream=private\r\nConnection: close\r\n\r\n";
const FIRST: &[u8] = b"{\"message\":\"Building\"}\n";
const LAST: &[u8] = b"{\"message\":\"Review ready\"}\n";
const COMPLETE: &[u8] = b"{\"complete\":true}\n";

async fn open(site: &Site) -> (reqwest::Response, TcpStream) {
    let (reply, mut peer) = site.progress().await;
    peer.write_all(HEAD).await.unwrap();
    peer.write_all(FIRST).await.unwrap();
    let mut response = reply.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    assert!(
        response.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    assert_eq!(response.chunk().await.unwrap().as_deref(), Some(FIRST));
    (response, peer)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn ordinary_services_cannot_stream(pool: sqlx::PgPool) {
    let disabled = Site::new(pool).await;
    denied(disabled.feed().send().await.unwrap(), StatusCode::NOT_FOUND).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn progress_is_origin_bound_and_read_only(pool: sqlx::PgPool) {
    let site = Site::configured(pool, true).await;
    let reader = site.request().send().await.unwrap();
    assert_eq!(reader.status(), StatusCode::OK);
    assert!(
        reader.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("script-src 'nonce-")
    );
    assert!(!reader.text().await.unwrap().contains(&site.session));
    for denied_request in [
        site.feed()
            .header(header::ORIGIN, "https://other.example.test"),
        site.feed().header("sec-fetch-site", "same-site"),
        site.feed().query(&[("q", "not-for-the-service")]),
        site.client
            .get(format!("http://{}{}", site.gateway, progress::PATH))
            .header(header::HOST, ORIGIN)
            .header(header::COOKIE, &site.session),
        site.client
            .get(format!("http://{}/other", site.gateway))
            .header(header::HOST, ORIGIN)
            .header(header::COOKIE, &site.session),
    ] {
        denied(denied_request.send().await.unwrap(), StatusCode::NOT_FOUND).await;
    }
    let (response, mut peer) = open(&site).await;
    denied(
        site.feed().send().await.unwrap(),
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await;
    peer.write_all(LAST).await.unwrap();
    peer.shutdown().await.unwrap();
    assert_eq!(response.bytes().await.unwrap(), [LAST, COMPLETE].concat());
    let (response, mut peer) = open(&site).await;
    drop(response);
    closed(&mut peer).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn withdrawn_or_replaced_visits_cannot_receive_late_records(pool: sqlx::PgPool) {
    let mut site = Site::configured(pool.clone(), true).await;
    for change in ["generation", "expiry", "replacement", "revoke"] {
        let (response, mut peer) = open(&site).await;
        match change {
            "generation" => {
                sqlx::query("UPDATE workspaces SET generation=generation+2 WHERE seat_id=$1")
                    .bind(site.seat)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "expiry" => {
                sqlx::query("UPDATE workspace_leases SET expires_at=clock_timestamp() WHERE seat_id=$1 AND closed_at IS NULL")
                    .bind(site.seat).execute(&pool).await.unwrap();
            }
            "replacement" => site.launch().await,
            _ => site
                .store
                .revoke_preview(&site.owner, site.service)
                .await
                .unwrap(),
        }
        if change != "revoke" {
            let _ = peer.write_all(LAST).await;
        }
        assert!(response.bytes().await.unwrap().is_empty(), "{change}");
        closed(&mut peer).await;
        if change == "expiry" {
            denied(site.feed().send().await.unwrap(), StatusCode::NOT_FOUND).await;
            site.launch().await;
        }
    }
    assert_eq!(
        site.store
            .workspace(&site.owner, site.seat)
            .await
            .unwrap()
            .active_leases,
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn malformed_streams_do_not_signal_completion(pool: sqlx::PgPool) {
    let site = Site::configured(pool, true).await;
    let oversized = [b'a'; 4097];
    for (bad, code) in [
        (&b"{\"complete\":true}\n"[..], StatusCode::BAD_GATEWAY),
        (
            b"{\"message\":\"private\",\"script\":true}\n",
            StatusCode::BAD_GATEWAY,
        ),
        (b"{\"message\":\"\\n\"}\n", StatusCode::BAD_GATEWAY),
        (b"{\"message\":\"partial\"}", StatusCode::BAD_GATEWAY),
        (b"{\"message\":\"\xff\"}\n", StatusCode::BAD_GATEWAY),
        (&oversized, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let (reply, mut peer) = site.progress().await;
        peer.write_all(HEAD).await.unwrap();
        peer.write_all(bad).await.unwrap();
        peer.shutdown().await.unwrap();
        denied(reply.await.unwrap(), code).await;
        let (response, mut peer) = open(&site).await;
        peer.write_all(bad).await.unwrap();
        peer.shutdown().await.unwrap();
        assert!(response.bytes().await.unwrap().is_empty());
    }
    let (response, mut peer) = open(&site).await;
    peer.write_all(b"{").await.unwrap();
    for _ in 0..3 {
        sleep(Duration::from_millis(850)).await;
        peer.write_all(b" ").await.unwrap();
    }
    closed(&mut peer).await;
    assert!(response.bytes().await.unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn fixed_and_streamed_traffic_have_hard_limits(pool: sqlx::PgPool) {
    let site = Site::configured(pool, true).await;
    let (reply, mut peer) = site.progress().await;
    peer.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: 131073\r\n\r\n",
    )
    .await
    .unwrap();
    denied(reply.await.unwrap(), StatusCode::PAYLOAD_TOO_LARGE).await;
    closed(&mut peer).await;

    // 32 newline-terminated records of 4096 bytes each exactly fill the
    // wire budget. A further byte must not be read as a clean end.
    let record = format!("{{\"message\":\"{}\"}}\n", "x".repeat(4081));
    assert_eq!(record.len(), 4096);
    for extra in [false, true] {
        let (reply, mut peer) = site.progress().await;
        peer.write_all(HEAD).await.unwrap();
        peer.write_all(record.repeat(32).as_bytes()).await.unwrap();
        if extra {
            peer.write_all(b"x").await.unwrap();
        }
        peer.shutdown().await.unwrap();
        let started = Instant::now();
        let response = reply.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.bytes().await.unwrap();
        if extra {
            assert!(!body.ends_with(COMPLETE));
        } else {
            assert!(started.elapsed() >= Duration::from_secs(6));
            assert_eq!(body, [record.repeat(32).as_bytes(), COMPLETE].concat());
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn full_progress_quota_still_allows_a_reader_and_releases_on_disconnect(pool: sqlx::PgPool) {
    let mut site = Site::configured(pool.clone(), true).await;
    let mut sessions = vec![];
    for n in 0..8 {
        let other = site
            .store
            .add_employee(&site.owner, &format!("Viewer {n}"))
            .await
            .unwrap();
        sqlx::query("INSERT INTO preview_viewers(service_id,actor_id) VALUES($1,$2)")
            .bind(site.service)
            .bind(other.id)
            .execute(&pool)
            .await
            .unwrap();
        let token = site
            .store
            .employee_session(&site.owner, other.id)
            .await
            .unwrap();
        let viewer = site.store.authenticate(&token).await.unwrap();
        let view = site
            .store
            .launch_preview(&viewer, site.service, CONSOLE)
            .await
            .unwrap();
        let entry = view.url.rsplit('/').next().unwrap();
        let cookie = site.store.activate_preview(ORIGIN, entry).await.unwrap();
        sessions.push(format!("{COOKIE}={cookie}"));
    }
    let mut active = vec![];
    for cookie in sessions {
        active.push(open(&site).await);
        site.session = cookie;
    }
    denied(
        site.feed().send().await.unwrap(),
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await;
    assert_eq!(
        site.request().send().await.unwrap().status(),
        StatusCode::OK
    );
    let (first, mut peer) = active.pop().unwrap();
    drop(first);
    closed(&mut peer).await;
    let _last = open(&site).await;
}
