use super::*;
mod portals;
use axum::extract::OriginalUri;
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::{BindSource, Human, Keyring, NewSource, SelectSource, SyncStatus};
use portals::Portal;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

struct Exchange {
    route: String,
    body: Value,
    status: StatusCode,
    personal: bool,
    request: Option<Value>,
    link: Option<String>,
}

fn reply(route: impl Into<String>, body: Value) -> Exchange {
    Exchange {
        route: route.into(),
        body,
        status: StatusCode::OK,
        personal: false,
        request: None,
        link: None,
    }
}

fn outline(op: &str, request: Value, body: Value) -> Exchange {
    let mut call = reply(format!("/documents.{op}"), body);
    call.request = Some(request);
    call
}

type Queue = Arc<Mutex<VecDeque<Exchange>>>;
async fn serve(
    State((queue, kind)): State<(Queue, Kind)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    method: axum::http::Method,
    body: axum::body::Bytes,
) -> Response {
    let mut item = queue
        .lock()
        .unwrap()
        .pop_front()
        .expect("unexpected request");
    assert_eq!(uri.to_string(), item.route);
    if let Some(request) = item.request {
        assert_eq!(method, axum::http::Method::POST);
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), request);
    } else {
        assert_eq!(method, axum::http::Method::GET);
        assert!(body.is_empty());
    }
    let token = if item.personal {
        "fixture-reader"
    } else {
        "fixture-index"
    };
    let expected = if kind == Freshdesk {
        format!("Basic {}", STANDARD.encode(format!("{token}:X")))
    } else if matches!(kind, Zulip | Publication(Portal::Guru)) {
        format!("Basic {}", STANDARD.encode(kind.credential(token)))
    } else if kind == Discord {
        format!("Bot {token}")
    } else if kind == BookStack {
        format!("Token reader:{token}")
    } else {
        format!("Bearer {token}")
    };
    if kind == Publication(Portal::Axero) {
        assert!(!headers.contains_key(header::AUTHORIZATION));
        assert_eq!(headers["rest-api-key"], token);
    } else if matches!(kind, Wikipedia | Discourse | XenForo) {
        assert!(!headers.contains_key(header::AUTHORIZATION));
        if kind == Discourse {
            assert_eq!(headers["api-key"], token);
            assert_eq!(headers["api-username"], "reader");
        } else if kind == XenForo {
            assert_eq!(headers["xf-api-key"], token);
        }
    } else {
        assert_eq!(headers[header::AUTHORIZATION], expected);
    }
    let origin = format!("http://{}", headers[header::HOST].to_str().unwrap());
    if let Some(Value::String(url)) = item.body.pointer_mut("/links/next/href") {
        *url = url.replace("{origin}", &origin);
    }
    let mut response =
        (item.status, [(header::RETRY_AFTER, "180")], Json(item.body)).into_response();
    if let Some(link) = item.link {
        response.headers_mut().insert(
            header::LINK,
            link.replace("{origin}", &origin).parse().unwrap(),
        );
    }
    response
}

struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    collection: Uuid,
    endpoint: String,
    queue: Queue,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool, kind: Kind) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Project", "Owner").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}{}",
            socket.local_addr().unwrap(),
            if kind == Discord { "/channels/42" } else { "" }
        );
        let queue = Queue::default();
        let app = Router::new()
            .fallback(get(serve).post(serve))
            .with_state((queue.clone(), kind));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: kind.name().into(),
                    label: "Project".into(),
                    endpoint: endpoint.clone(),
                    index_credential: (kind != Wikipedia).then(|| kind.credential("fixture-index")),
                },
                Some(&key),
            )
            .await
            .unwrap();
        let collection = store
            .select_source(
                &owner,
                source,
                SelectSource {
                    external_id: kind.scope().into(),
                    label: "Operations".into(),
                    synchronized: true,
                },
            )
            .await
            .unwrap();
        if kind != Wikipedia {
            sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
                .bind(owner.id())
                .execute(store.postgres())
                .await
                .unwrap();
            store
                .bind_source_identity(
                    &owner,
                    source,
                    BindSource {
                        principal_id: owner.id(),
                        subject: "reader".into(),
                        credential: kind.credential("fixture-reader"),
                        expires_at: Utc::now() + chrono::Duration::hours(1),
                    },
                    &key,
                )
                .await
                .unwrap();
        }
        Self {
            store,
            owner,
            key,
            collection,
            endpoint,
            queue,
            server,
        }
    }
    async fn step(&self, calls: Vec<Exchange>) -> SyncStatus {
        self.queue.lock().unwrap().extend(calls);
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(self.collection)
            .execute(self.store.postgres())
            .await
            .unwrap();
        let db = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        assert!(poll(&db, &self.key).await.unwrap());
        let status = db.sync_status(&self.owner, self.collection).await.unwrap();
        assert!(
            self.queue.lock().unwrap().is_empty(),
            "unused calls in {}",
            status.state
        );
        status
    }
    async fn citation(&self, kind: Kind, n: usize) -> Uuid {
        let query = format!("Renewal{n}");
        let (permit, items) = self
            .store
            .source_candidates(&self.owner, self.collection, &query)
            .await
            .unwrap();
        let (id, revision) = &items[0];
        assert_eq!(id, &kind.id(n));
        let proof = self
            .store
            .begin_source_read(&self.owner, &permit, id, revision)
            .await
            .unwrap();
        let mut reader = vec![kind.read(n, false)];
        if kind.channel() {
            reader.insert(0, kind.membership());
            reader.push(kind.membership());
            for item in &mut reader {
                item.personal = true;
            }
        }
        if kind == Coda {
            reader.extend(kind.hydrate(n, false));
            for item in &mut reader {
                item.personal = true;
            }
        }
        self.queue.lock().unwrap().extend(reader);
        let client = openemployee_connectors::Client::new(
            kind.name(),
            &self.endpoint,
            &kind.credential("fixture-reader"),
        )
        .unwrap();
        let doc = sync::normalize(
            client.read_located(kind.scope(), id).await.unwrap(),
            kind.scope(),
        )
        .unwrap();
        assert!(
            self.store
                .confirm_source_read(&self.owner, &permit, proof, &doc)
                .await
                .unwrap()
        );
        self.store
            .search_knowledge(
                &self.owner,
                KnowledgeQuery {
                    query,
                    collection_id: Some(self.collection),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()[0]
            .citation_id
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Asana,
    ClickUp,
    YouTrack,
    Zendesk,
    Freshdesk,
    Salesforce,
    HubSpot,
    Outline,
    Canvas,
    Productboard,
    BookStack,
    Coda,
    MediaWiki,
    Wikipedia,
    Discourse,
    XenForo,
    Discord,
    Zulip,
    Publication(Portal),
}
use Kind::*;
const ASANA_FIELDS: &str =
    "gid%2Cname%2Cnotes%2Cmodified_at%2Cpermalink_url%2Cprojects.gid%2Ccompleted";
const YT_FIELDS: &str = "id%2CidReadable%2Csummary%2Cdescription%2Cupdated%2Cproject%28id%29";
const FIELDS: &str = "fields%5B%5D=name&fields%5B%5D=description&fields%5B%5D=archived";
const STAMP: &str = "2026-12-13T12:00:00Z";
const WIKI: &str = "/api.php?action=query&format=json&formatversion=2";
const REVISION: &str =
    "&prop=info%7Crevisions&inprop=url&rvslots=main&rvprop=ids%7Ctimestamp%7Ccontent";

impl Kind {
    fn channel(self) -> bool {
        matches!(self, Discord | Zulip)
    }

    fn membership(self) -> Exchange {
        if self == Discord {
            reply(
                "/channels/42",
                json!({"id":"42","type":0,"guild_id":"77","name":"ops"}),
            )
        } else {
            reply(
                "/users/me/subscriptions",
                json!({"result":"success","subscriptions":[{"stream_id":42,"name":"ops"},{"stream_id":44,"name":"other"}]}),
            )
        }
    }

    fn credential(self, token: &str) -> String {
        if self == Wikipedia {
            String::new()
        } else if matches!(self, Zulip | Publication(Portal::Guru)) {
            format!("reader@example.invalid:{token}")
        } else if matches!(self, BookStack | Discourse) {
            format!("reader:{token}")
        } else {
            token.to_owned()
        }
    }

    fn name(self) -> &'static str {
        match self {
            Asana => "asana",
            ClickUp => "clickup",
            YouTrack => "youtrack",
            Zendesk => "zendesk",
            Freshdesk => "freshdesk",
            Salesforce => "salesforce",
            HubSpot => "hubspot",
            Outline => "outline",
            Canvas => "canvas",
            Productboard => "productboard",
            BookStack => "bookstack",
            Coda => "coda",
            MediaWiki => "mediawiki",
            Wikipedia => "wikipedia",
            Discourse => "discourse",
            XenForo => "xenforo",
            Discord => "discord",
            Zulip => "zulip",
            Publication(p) => p.provider(),
        }
    }
    fn scope(self) -> &'static str {
        match self {
            Asana | ClickUp | Zendesk | Freshdesk => "42",
            YouTrack => "0-42",
            Salesforce => "Account",
            HubSpot => "companies",
            Canvas | Outline => "42",
            Productboard => "feature",
            Coda | BookStack => "42",
            Wikipedia | MediaWiki => "0",
            Discourse | XenForo | Discord | Zulip => "42",
            Publication(p) => p.scope(),
        }
    }
    fn id(self, n: usize) -> String {
        match self {
            YouTrack => format!("2-{n}"),
            Salesforce => format!("001{n:012}"),
            _ => n.to_string(),
        }
    }
    fn size(self) -> usize {
        match self {
            ClickUp => 100,
            Asana | YouTrack | Zendesk | Salesforce | HubSpot | Discord | Zulip => 50,
            Freshdesk => 30,
            Canvas | Outline => 25,
            Productboard => 20,
            BookStack => 8,
            Coda | Discourse | XenForo => 4,
            Wikipedia | MediaWiki => 10,
            Publication(_) => 25,
        }
    }
    fn row(self, n: usize, changed: bool) -> Value {
        let title = format!("Task {n}");
        let body = format!(
            "Renewal{n} {}",
            if changed && n == 100 {
                "later"
            } else {
                "original"
            }
        );
        let id = self.id(n);
        let scope = self.scope();
        let updated = if changed && n == 100 {
            "2026-12-15T12:00:00Z"
        } else {
            STAMP
        };
        match self {
            Publication(p) => p.row(n, &title, &body),
            Discord => {
                json!({"id":id,"channel_id":"42","content":body,"timestamp":STAMP,"edited_timestamp":(changed&&n==160).then_some("2026-12-15T12:00:00Z")})
            }
            Zulip => {
                json!({"id":n,"stream_id":42,"type":"stream","subject":title,"content":body,"timestamp":1700000000,"last_edit_timestamp":(changed&&n==160).then_some(1700030000)})
            }
            Discourse => {
                json!({"id":n,"category_id":42,"visible":true,"archetype":"regular","title":title,
                "post_stream":{"posts":[{"topic_id":n,"post_number":1,"post_type":1,"hidden":false,"cooked":body,"updated_at":updated}]}})
            }
            XenForo => {
                json!({"thread":{"thread_id":n,"node_id":42,"discussion_state":"visible","title":title,"first_post_id":n+500},
                "first_post":{"thread_id":n,"post_id":n+500,"message_state":"visible","message":body,"post_date":1700000000}})
            }
            Wikipedia | MediaWiki => {
                json!({"pageid":n,"ns":0,"title":title,"lastrevid":n+100,"revisions":[{"revid":n+100,"timestamp":updated,"slots":{"main":{"content":body}}}]})
            }
            BookStack => {
                json!({"id":n,"book_id":42,"name":title,"updated_at":updated,"revision_count":4,"markdown":body})
            }
            Coda => {
                json!({"id":id,"name":title,"updatedAt":updated,"contentType":"canvas","isHidden":false,"isEffectivelyHidden":false})
            }
            Outline => {
                json!({"id":id,"collectionId":scope,"title":title,"text":body,"revision":19,"publishedAt":STAMP,"updatedAt":STAMP})
            }
            Canvas => {
                json!({"page_id":n,"title":title,"body":body,"published":true,"updated_at":STAMP,"html_url":format!("https://school.example.org/courses/42/pages/{n}")})
            }
            Productboard => {
                json!({"id":id,"type":scope,"updatedAt":STAMP,"fields":{"archived":false,"name":title,"description":body}})
            }
            Asana => {
                json!({"gid":id,"name":title,"notes":body,"modified_at":"2026-12-13T12:00:00Z","completed":false,"projects":[{"gid":scope},{"gid":"44"}]})
            }
            ClickUp => {
                json!({"id":id,"team_id":scope,"name":title,"description":body,"date_updated":"1730000000123","archived":false,"status":{"status":"closed"}})
            }
            YouTrack => {
                json!({"id":id,"summary":title,"description":body,"updated":1730000000123_i64,"idReadable":format!("OPS-{n}"),"project":{"id":scope}})
            }
            Zendesk => {
                json!({"id":n,"organization_id":42,"subject":title,"description":body,"updated_at":"2026-12-13T12:00:00Z","status":"closed"})
            }
            Freshdesk => {
                json!({"id":n,"group_id":42,"subject":title,"description_text":body,"updated_at":"2026-12-13T12:00:00Z","deleted":false,"spam":false})
            }
            Salesforce => {
                json!({"Id":id,"attributes":{"type":"Account"},"Name":title,"Description":body,"LastModifiedDate":"2026-12-13T12:00:00Z"})
            }
            HubSpot => {
                json!({"id":id,"properties":{"hs_object_id":id,"name":title,"description":body},"archived":false,"updatedAt":"2026-12-13T12:00:00Z"})
            }
        }
    }

    fn page(self, index: usize, count: usize, changed: bool) -> Exchange {
        let weight = self.size();
        let start = index * weight;
        let second = index > 0;
        let extra = usize::from(self == Salesforce);
        let rows = (100 + start..100 + count.min(start + weight + extra))
            .map(|n| self.row(n, changed))
            .collect::<Vec<_>>();
        let more = count > start + weight;
        match self {
            Publication(p) => p.page(index, count, rows),
            Discord | Zulip => {
                let end = 161 - start;
                let mut messages = (161 - count.min(start + weight)..end)
                    .map(|n| self.row(n, changed))
                    .collect::<Vec<_>>();
                if self == Discord {
                    messages.reverse();
                    reply(
                        format!(
                            "/channels/42/messages?limit=50{}",
                            if second { "&before=111" } else { "" }
                        ),
                        json!(messages),
                    )
                } else {
                    let narrow = url::form_urlencoded::Serializer::new(String::new())
                        .append_pair(
                            "narrow",
                            &json!([{"operator":"channel","operand":42}]).to_string(),
                        )
                        .finish();
                    reply(
                        format!(
                            "/messages?{narrow}&anchor={}&num_before=50&num_after=0&include_anchor=false&apply_markdown=false",
                            if second { "111" } else { "newest" }
                        ),
                        json!({"result":"success","found_oldest":!more,"messages":messages}),
                    )
                }
            }
            Discourse | XenForo => {
                let mut topics = rows
                    .iter()
                    .map(|v| {
                        if self == Discourse {
                            json!({"id":v["id"]})
                        } else {
                            json!({"thread_id":v["thread"]["thread_id"]})
                        }
                    })
                    .collect::<Vec<_>>();
                if changed && index == 0 {
                    topics.swap(0, 1);
                }
                if self == Discourse {
                    reply(
                        format!("/c/ops/42.json?page={index}"),
                        json!({"topic_list":{"topics":topics,"more_topics_url":more.then_some("https://ignored.invalid/")}}),
                    )
                } else {
                    reply(
                        format!("/forums/42/threads?page={}", index + 1),
                        json!({"threads":topics,"pagination":{"last_page":count.div_ceil(4),"current_page":index+1}}),
                    )
                }
            }
            MediaWiki | Wikipedia => {
                let mut body = json!({"query":{"pages":rows},"batchcomplete":true});
                if more {
                    body["continue"] = json!({"continue":"gapcontinue||","gapcontinue":format!("SOP{}",start+weight)});
                }
                let after = if second {
                    format!("&continue=gapcontinue%7C%7C&gapcontinue=SOP{start}")
                } else {
                    String::new()
                };
                reply(
                    format!(
                        "{WIKI}&generator=allpages&gapnamespace=0&gaplimit=10&gapfilterredir=nonredirects{after}{REVISION}"
                    ),
                    body,
                )
            }
            BookStack => reply(
                format!("/pages?filter%5Bbook_id%5D=42&count=8&offset={start}"),
                json!({"total":count,"data":rows}),
            ),
            Coda => {
                let mut data = json!({"items":rows});
                if more {
                    data["nextPageToken"] = format!("after+/{}", start + weight).into();
                }
                let after = if second {
                    format!("&pageToken=after%2B%2F{start}")
                } else {
                    String::new()
                };
                reply(format!("/docs/42/pages?limit=4{after}"), data)
            }
            Canvas => reply(
                format!(
                    "/courses/42/pages?published=true&include%5B%5D=body&per_page=25&page={}",
                    usize::from(second) + 1
                ),
                json!(rows),
            ),
            Outline => outline(
                "list",
                json!({"offset":start,"limit":25,"collectionId":"42","statusFilter":["published"]}),
                json!({"pagination":{"offset":start,"total":count},"data":rows}),
            ),
            Productboard => reply(
                format!(
                    "/entities?type%5B%5D=feature&archived=false&{FIELDS}{}",
                    if second { "&pageCursor=N%2F%2B" } else { "" }
                ),
                json!({"data":rows,"links":{"next":more.then_some("/entities?pageCursor=N%2F%2B")}}),
            ),
            Asana => reply(
                format!(
                    "/projects/42/tasks?opt_fields={ASANA_FIELDS}&limit=50{}",
                    if second { "&offset=A%2B%2F1" } else { "" }
                ),
                json!({"data":rows,"next_page":more.then(||json!({"offset":"A+/1"}))}),
            ),
            ClickUp => reply(
                format!(
                    "/team/42/task?include_closed=true&page={}",
                    usize::from(second)
                ),
                json!({"tasks":rows,"last_page":!more}),
            ),
            YouTrack => reply(
                format!("/admin/projects/0-42/issues?fields={YT_FIELDS}&%24top=50&%24skip={start}"),
                json!(rows),
            ),
            Zendesk => reply(
                format!(
                    "/organizations/42/tickets?page%5Bsize%5D=50{}",
                    if second {
                        "&page%5Bafter%5D=N%2F%2B"
                    } else {
                        ""
                    }
                ),
                json!({"tickets":rows,"meta":{"has_more":more,"after_cursor":more.then_some("N/+")}}),
            ),
            Freshdesk => reply(
                format!(
                    "/search/tickets?query=%22group_id%3A42%22&page={}",
                    usize::from(second) + 1
                ),
                json!({"results":rows,"total":count}),
            ),
            Salesforce => {
                let after = if second {
                    format!("+WHERE+Id+%3E+%27{}%27", self.id(149))
                } else {
                    String::new()
                };
                reply(
                    format!(
                        "/query?q=SELECT+Id%2CName%2CDescription%2CLastModifiedDate+FROM+Account{after}+ORDER+BY+Id+LIMIT+51"
                    ),
                    json!({"records":rows,"totalSize":rows.len(),"done":true}),
                )
            }
            HubSpot => {
                let mut data = json!({"results":rows});
                if more {
                    data["paging"] = json!({"next":{"after":"N/+"}});
                }
                reply(
                    format!(
                        "/objects/companies?limit=50&properties=name%2Cdescription&archived=false{}",
                        if second { "&after=N%2F%2B" } else { "" }
                    ),
                    data,
                )
            }
        }
    }

    fn hydrate(self, n: usize, changed: bool) -> Vec<Exchange> {
        match self {
            Discourse | XenForo => {
                let mut call = self.read(n, changed);
                call.personal = false;
                vec![call]
            }
            BookStack => vec![reply(format!("/pages/{n}"), self.row(n, changed))],
            Coda => vec![
                reply(
                    format!("/docs/42/pages/{n}/content?limit=500&contentFormat=plainText"),
                    json!({"items":[{"id":"I1","type":"line","itemContent":{"format":"plainText","content":format!("Renewal{n}")}}]}),
                ),
                reply(format!("/docs/42/pages/{n}"), self.row(n, changed)),
            ],
            _ => vec![],
        }
    }

    fn listing(self, index: usize, count: usize, changed: bool) -> Vec<Exchange> {
        let mut calls = vec![];
        if self.channel() {
            calls.push(self.membership());
        }
        for page in (index.saturating_sub(1)..=index).rev() {
            if self == Discourse {
                calls.push(reply(
                    "/c/42/show.json",
                    json!({"category":{"id":42,"slug":"ops"}}),
                ));
            }
            calls.push(self.page(page, count, changed));
        }
        calls
    }

    fn batch(self, index: usize, count: usize, changed: bool) -> Vec<Exchange> {
        let mut calls = self.listing(index, count, changed);
        if self.channel() {
            calls.push(self.membership());
        }
        let start = index * self.size();
        let mut ids = (100 + start..100 + count.min(start + self.size())).collect::<Vec<_>>();
        if changed && index == 0 && matches!(self, Discourse | XenForo) {
            ids.swap(0, 1);
        }
        calls.extend(ids.into_iter().flat_map(|n| self.hydrate(n, changed)));
        calls
    }

    fn read(self, n: usize, changed: bool) -> Exchange {
        let row = self.row(n, changed);
        let mut call = match self {
            Publication(p) => p.read(n, row),
            Discord => reply(format!("/channels/42/messages/{n}"), row),
            Zulip => reply(
                format!("/messages/{n}?apply_markdown=false"),
                json!({"result":"success","message":row}),
            ),
            Discourse => reply(format!("/t/{n}.json"), row),
            XenForo => reply(format!("/threads/{n}?with_first_post=1"), row),
            MediaWiki | Wikipedia => reply(
                format!("{WIKI}&pageids={n}{REVISION}"),
                json!({"batchcomplete":true,"query":{"pages":[row]}}),
            ),
            BookStack => reply(format!("/pages/{n}"), row),
            Coda => reply(format!("/docs/42/pages/{n}"), row),
            Canvas => reply(format!("/courses/42/pages/page_id:{n}"), row),
            Outline => outline("info", json!({"id":self.id(n)}), json!({"data":row})),
            Productboard => reply(format!("/entities/{n}?{FIELDS}"), json!({"data":row})),
            Asana => reply(
                format!("/tasks/{n}?opt_fields={ASANA_FIELDS}"),
                json!({"data":row}),
            ),
            ClickUp => reply(format!("/task/{n}"), row),
            YouTrack => reply(format!("/issues/2-{n}?fields={YT_FIELDS}"), row),
            Zendesk => reply(format!("/tickets/{n}"), json!({"ticket":row})),
            Freshdesk => reply(format!("/tickets/{n}"), row),
            Salesforce => reply(
                format!(
                    "/sobjects/Account/{}?fields=Id%2CName%2CDescription%2CLastModifiedDate",
                    self.id(n)
                ),
                row,
            ),
            HubSpot => reply(
                format!("/objects/companies/{n}?properties=name%2Cdescription&archived=false"),
                row,
            ),
        };
        call.personal = true;
        call
    }

    fn probe(self, n: usize, departed: bool) -> Vec<Exchange> {
        let id = self.id(n);
        match self {
            Publication(p) => p.probe(n, departed),
            Discord | Zulip => {
                let mut call = self.read(n, false);
                call.personal = false;
                if departed && self == Discord {
                    call.body["content"] = "".into();
                    call.body["attachments"] = json!([{"id":"1234"}]);
                    call.body["edited_timestamp"] = "2026-12-15T12:00:00Z".into();
                } else if departed {
                    call.body["message"]["stream_id"] = 44.into();
                }
                vec![self.membership(), call, self.membership()]
            }
            Discourse => vec![reply(
                format!("/t/{n}.json"),
                json!({"id":n,"archetype":"regular","visible":true,"category_id":if departed{44}else{42}}),
            )],
            XenForo => vec![reply(
                format!("/threads/{n}"),
                json!({"thread":{"thread_id":n,"node_id":if departed{44}else{42},"discussion_state":"visible"}}),
            )],
            MediaWiki | Wikipedia => vec![reply(
                format!("{WIKI}&pageids={n}&prop=info"),
                json!({"batchcomplete":true,"query":{"pages":[{"pageid":n,"lastrevid":n+100,"ns":if departed && self==MediaWiki {2}else{0},"redirect":departed && self==Wikipedia}]}}),
            )],
            BookStack => vec![reply(
                format!("/pages/{n}"),
                json!({"id":n,"book_id":if departed{44}else{42}}),
            )],
            Coda => vec![reply(
                format!("/docs/42/pages/{n}"),
                json!({"id":id,"contentType":if departed{"embed"}else{"canvas"},"updatedAt":STAMP,"isHidden":false,"isEffectivelyHidden":false}),
            )],
            Canvas => vec![reply(
                format!("/courses/42/pages/page_id:{n}"),
                json!({"page_id":n,"published":!departed,"html_url":format!("https://school.example.org/courses/42/pages/{n}")}),
            )],
            Outline => vec![outline(
                "info",
                json!({"id":id}),
                json!({"data":{"id":id,"collectionId":"42","publishedAt":STAMP,"archivedAt":departed.then_some(STAMP)}}),
            )],
            Productboard => vec![reply(
                format!("/entities/{n}?fields%5B%5D=archived"),
                json!({"data":{"id":id,"type":"feature","fields":{"archived":departed}}}),
            )],
            Asana => {
                let mut calls = vec![reply(
                    format!("/tasks/{n}?opt_fields=gid%2Cprojects.gid"),
                    json!({"data":{"gid":id,"projects":[{"gid":if departed{"44"}else{"42"}}]}}),
                )];
                if departed {
                    calls.push(reply(
                        "/projects/42?opt_fields=gid%2Carchived",
                        json!({"data":{"gid":"42","archived":false}}),
                    ));
                }
                calls
            }
            ClickUp => vec![reply(
                format!("/task/{n}"),
                json!({"id":id,"team_id":"42","archived":departed}),
            )],
            YouTrack => vec![reply(
                format!("/issues/2-{n}?fields=id%2Cproject%28id%29"),
                json!({"id":id,"project":{"id":if departed {"0-44"} else {"0-42"}}}),
            )],
            Zendesk => vec![reply(
                format!("/tickets/{n}"),
                json!({"ticket":{"id":n,"organization_id":if departed {44}else{42},"status":"open"}}),
            )],
            Freshdesk => vec![reply(
                format!("/tickets/{n}"),
                json!({"id":n,"group_id":if departed {44}else{42},"spam":false,"deleted":false}),
            )],
            Salesforce => vec![reply(
                format!(
                    "/queryAll?q=SELECT+Id%2CIsDeleted+FROM+Account+WHERE+Id+%3D+%27{id}%27+LIMIT+1"
                ),
                json!({"done":true,"totalSize":1,"records":[{"Id":id,"attributes":{"type":"Account"},"IsDeleted":departed}]}),
            )],
            HubSpot => {
                let active =
                    format!("/objects/companies/{id}?properties=hs_object_id&archived=false");
                if !departed {
                    return vec![reply(
                        active,
                        json!({"id":id,"properties":{"hs_object_id":id},"archived":false}),
                    )];
                }
                let mut missing = reply(active, json!({}));
                missing.status = StatusCode::NOT_FOUND;
                vec![
                    missing,
                    reply(
                        format!("/objects/companies/{id}?properties=hs_object_id&archived=true"),
                        json!({"id":id,"properties":{"hs_object_id":id},"archived":true,"archivedAt":"2026-12-15T12:00:00Z"}),
                    ),
                ]
            }
        }
    }
}

async fn exercise(pool: sqlx::PgPool, kind: Kind) {
    let f = Fixture::new(pool, kind).await;
    let kept = if matches!(kind, BookStack | Coda | Discourse | XenForo) {
        2 * kind.size()
    } else {
        kind.size() + 1
    };
    let count = kept + 10;
    let first = if kind.channel() { 100 } else { kept + 100 };
    let limit = if kind.channel() { 6 } else { 8 };
    let last = count.div_ceil(kind.size()) - 1;
    for index in 0..last {
        assert_eq!(
            f.step(kind.batch(index, count, false)).await.pages,
            index as i32 + 1
        );
    }
    let before = f.step(kind.batch(last, count, false)).await;
    assert_eq!(
        (before.state.as_str(), before.indexed),
        ("current", count as i64)
    );

    assert_eq!(f.step(kind.batch(0, kept, false)).await.pages, 1);
    // Detect a changed prior listing before downloading any new bodies.
    let changed = f.step(kind.listing(1, kept, true)).await;
    assert_eq!(
        (changed.state.as_str(), changed.pages, changed.removed),
        ("cursor_expired", 0, 0)
    );
    assert_eq!(changed.completed_at, before.completed_at);

    assert_eq!(f.step(kind.batch(0, kept, true)).await.pages, 1);
    let visible = f
        .citation(kind, if kind.channel() { 111 } else { 101 })
        .await;
    let hidden = f.citation(kind, first + 9).await;
    for (status, reason) in [
        (StatusCode::NOT_FOUND, "missing"),
        (StatusCode::TOO_MANY_REQUESTS, "throttled"),
    ] {
        let mut calls = kind.batch(1, kept, true);
        if kind.channel() {
            calls.push(kind.membership());
        }
        let mut probe = kind.probe(first, false).remove(usize::from(kind.channel()));
        probe.status = status;
        probe.body = json!({});
        calls.push(probe);
        if status == StatusCode::NOT_FOUND && kind == HubSpot {
            let mut archived = kind.probe(first, true).remove(1);
            archived.status = StatusCode::NOT_FOUND;
            archived.body = json!({});
            calls.push(archived);
        }
        let blocked = f.step(calls).await;
        assert_eq!(
            (blocked.state.as_str(), blocked.pages, blocked.removed),
            (reason, 1, 0)
        );
        assert_eq!(blocked.completed_at, before.completed_at);
        assert!(f.store.checked_citation(&f.owner, hidden).await.is_err());
        assert!(f.store.checked_citation(&f.owner, visible).await.is_ok());
        if reason == "throttled" {
            assert!(blocked.due_at > Utc::now() + chrono::Duration::seconds(150));
            let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&reopened, &f.key).await.unwrap());
        }
    }
    if kind.channel() {
        let mut calls = kind.batch(1, kept, true);
        calls.extend(kind.probe(first, true));
        calls.last_mut().unwrap().body = if kind == Zulip {
            json!({"result":"success","subscriptions":[]})
        } else {
            json!({"id":"42","type":1,"name":"private"})
        };
        let denied = f.step(calls).await;
        assert_eq!((denied.state.as_str(), denied.removed), ("denied", 0));
        assert!(f.store.checked_citation(&f.owner, visible).await.is_err());
    }
    let mut calls = kind.batch(1, kept, true);
    calls.extend(kind.probe(first, false));
    let active = f.step(calls).await;
    assert_eq!(
        (active.state.as_str(), active.pages, active.removed),
        ("cursor_expired", 0, 0)
    );

    assert_eq!(f.step(kind.batch(0, kept, true)).await.pages, 1);
    let mut calls = kind.batch(1, kept, true);
    calls.extend((first..first + limit).flat_map(|n| kind.probe(n, true)));
    let cap = openemployee_connectors::manifests()
        .iter()
        .find(|m| m.provider == kind.name())
        .unwrap()
        .max_round_trips;
    assert_eq!(calls.len(), cap);
    let batch = f.step(calls).await;
    assert_eq!(
        (batch.state.as_str(), batch.removed, batch.pending_recheck),
        ("scanning", limit as i64, Some(10 - limit as i64))
    );
    assert_eq!(batch.completed_at, before.completed_at);
    let done = f
        .step(
            (first + limit..first + 10)
                .flat_map(|n| kind.probe(n, true))
                .collect(),
        )
        .await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", kept as i64, 10)
    );
    let revisions: i64 = sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
        .fetch_one(f.store.postgres())
        .await
        .unwrap();
    assert_eq!(revisions, count as i64 + 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn asana_tracks_multi_project_tasks_through_lost_visibility(pool: sqlx::PgPool) {
    exercise(pool, Asana).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn clickup_distinguishes_archives_from_closed_tasks(pool: sqlx::PgPool) {
    exercise(pool, ClickUp).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn youtrack_checks_moves_with_database_ids_after_restart(pool: sqlx::PgPool) {
    exercise(pool, YouTrack).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn zendesk_verifies_organization_transfers_without_keeping_omitted_citations(
    pool: sqlx::PgPool,
) {
    exercise(pool, Zendesk).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn freshdesk_verifies_group_transfers_after_a_rejected_search_page(pool: sqlx::PgPool) {
    exercise(pool, Freshdesk).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn salesforce_rechecks_soft_deletions_across_paginated_scans(pool: sqlx::PgPool) {
    exercise(pool, Salesforce).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn hubspot_confirms_archived_records_without_listing_them(pool: sqlx::PgPool) {
    exercise(pool, HubSpot).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn canvas_confirms_the_exact_courses_unpublished_pages(pool: sqlx::PgPool) {
    exercise(pool, Canvas).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn outline_verifies_archive_evidence_without_losing_collection_scope(pool: sqlx::PgPool) {
    exercise(pool, Outline).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn productboard_checks_only_the_omitted_features_archive_flags(pool: sqlx::PgPool) {
    exercise(pool, Productboard).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn bookstack_checks_book_moves_without_refetching_the_prior_bodies(pool: sqlx::PgPool) {
    exercise(pool, BookStack).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn coda_confirms_a_visible_embed_without_loading_its_content(pool: sqlx::PgPool) {
    exercise(pool, Coda).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mediawiki_checks_namespace_by_original_page_id(pool: sqlx::PgPool) {
    exercise(pool, MediaWiki).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn wikipedia_checks_redirects_with_info_only(pool: sqlx::PgPool) {
    exercise(pool, Wikipedia).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn discourse_requires_a_regular_visible_topic_for_category_moves(pool: sqlx::PgPool) {
    exercise(pool, Discourse).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn xenforo_checks_thread_moves_without_reading_the_new_forums_post(pool: sqlx::PgPool) {
    exercise(pool, XenForo).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn discord_rechecks_guild_before_retiring_an_edited_attachment_only_message(
    pool: sqlx::PgPool,
) {
    exercise(pool, Discord).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn zulip_rechecks_subscriptions_before_confirming_a_message_move(pool: sqlx::PgPool) {
    exercise(pool, Zulip).await;
}
