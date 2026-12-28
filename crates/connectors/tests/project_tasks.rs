mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn asana_refuses_partial_project_results() {
    let path = "/projects/PB/tasks?opt_fields=gid%2Cname%2Cnotes%2Cmodified_at%2Cpermalink_url%2Cprojects.gid%2Ccompleted&limit=50";
    let f = fixture(vec![reply(
        path,
        json!({"data":[],"next_page":null,"errors":[{"message":"denied"}]}),
    )])
    .await;
    let c = Client::new("asana", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("PB", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn clickup_refuses_partial_workspace_results() {
    let f = fixture(vec![reply(
        "/team/321/task?include_closed=true&page=0",
        json!({"tasks":[],"last_page":true,"err":"not authorized","ECODE":"OAUTH_025"}),
    )])
    .await;
    let c = Client::new("clickup", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("321", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn youtrack_refuses_partial_issue_results() {
    let path = "/admin/projects/0-2/issues?fields=id%2CidReadable%2Csummary%2Cdescription%2Cupdated%2Cproject%28id%29&%24top=50&%24skip=0";
    let f = fixture(vec![reply(path, json!([{"id":"2-31","project":{"id":"0-2"},"idReadable":"ENG-28","summary":"Review","description":"API change","updated":1730000000123_i64,"error":"forbidden"}]))]).await;
    let c = Client::new("youtrack", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("0-2", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn asana_checks_each_projects_membership_and_uses_only_offsets() {
    let fields = "gid%2Cname%2Cnotes%2Cmodified_at%2Cpermalink_url%2Cprojects.gid%2Ccompleted";
    let row = json!({"gid":"T","projects":[{"gid":"PA"},{"gid":"PB"}],"name":"Close quarter","notes":"Check posting period","completed":false,"modified_at":"2026-05-10T11:00:01Z"});
    let mut moved = row.clone();
    moved["projects"] = json!([{"gid":"PA"}]);
    let path = format!("/projects/PB/tasks?opt_fields={fields}&limit=50");
    let read = format!("/tasks/T?opt_fields={fields}");
    let f=fixture(vec![
        reply("/projects?archived=false&opt_fields=gid%2Cname&limit=50",json!({"data":[{"gid":"PB","name":"Billing"}],"next_page":null})),
        reply(&path,json!({"data":[row],"next_page":{"offset":"token+1","uri":"https://unexpected.invalid/"}})),
        reply(&format!("{path}&offset=token%2B1"),json!({"data":[],"next_page":null})),
        reply(&path,json!({"data":[row],"next_page":{"offset":"token+1"}})),
        reply(&read,json!({"data":row})), reply(&read,json!({"data":moved}))
    ]).await;
    let c = Client::new("asana", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "PB");
    let first = c.scan("PB", None).await.unwrap();
    assert!(
        c.scan("PB", first.next.as_deref())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(c.read("PB", "T").await.unwrap(), first.items[0]);
    assert_eq!(c.read("PB", "T").await, Err(Error::Denied));
}

#[tokio::test]
async fn clickup_rechecks_the_authorized_workspace() {
    let row = json!({"id":"T","team_id":"321","archived":false,"name":"Contact supplier","status":{"status":"complete"},"date_updated":"1730000000123","description":"Confirmed."});
    let mut moved = row.clone();
    moved["team_id"] = "123".into();
    let f = fixture(vec![
        reply("/team", json!({"teams":[{"id":"321","name":"Ops"}]})),
        reply(
            "/team/321/task?include_closed=true&page=0",
            json!({"tasks":[row],"last_page":false}),
        ),
        reply(
            "/team/321/task?include_closed=true&page=1",
            json!({"tasks":[],"last_page":true}),
        ),
        reply(
            "/team/321/task?include_closed=true&page=0",
            json!({"tasks":[row],"last_page":false}),
        ),
        reply("/task/T", row),
        reply("/task/T", moved),
    ])
    .await;
    let c = Client::new("clickup", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "321");
    let first = c.scan("321", None).await.unwrap();
    assert!(
        c.scan("321", first.next.as_deref())
            .await
            .unwrap()
            .next
            .is_none()
    );
    assert_eq!(c.read("321", "T").await.unwrap(), first.items[0]);
    assert_eq!(c.read("321", "T").await, Err(Error::Denied));
}

#[tokio::test]
async fn youtrack_scans_only_the_projects_selected_fields() {
    let fields = "id%2CidReadable%2Csummary%2Cdescription%2Cupdated%2Cproject%28id%29";
    let row = json!({"id":"2-31","project":{"id":"0-2"},"idReadable":"ENG-28","summary":"Review","description":"API change","updated":1730000000123_i64});
    let mut moved = row.clone();
    moved["project"]["id"] = "0-3".into();
    let f = fixture(vec![
        reply(
            "/admin/projects?fields=id%2Cname&%24top=50&%24skip=0",
            json!([{"id":"0-2","name":"Engineering"}]),
        ),
        reply(
            &format!("/admin/projects/0-2/issues?fields={fields}&%24top=50&%24skip=0"),
            json!([row]),
        ),
        reply(&format!("/issues/2-31?fields={fields}"), row.clone()),
        reply(
            &format!("/admin/projects/0-2/issues?fields={fields}&%24top=50&%24skip=0"),
            json!([row]),
        ),
        reply(&format!("/issues/2-31?fields={fields}"), row),
        reply(&format!("/issues/2-31?fields={fields}"), moved),
    ])
    .await;
    let c = Client::new("youtrack", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "0-2");
    let first = c.scan_located("0-2", None).await.unwrap();
    assert_eq!(first.items[0].document.id, "2-31");
    assert_eq!(first.items[0].document.title, "ENG-28 Review");
    assert_eq!(first.items[0].records[0].locator, "ENG-28");
    assert_eq!(c.read_located("0-2", "2-31").await.unwrap(), first.items[0]);
    let flat = c.scan("0-2", None).await.unwrap();
    assert_eq!(flat.items[0], first.items[0].document);
    assert_eq!(c.read("0-2", "2-31").await.unwrap(), flat.items[0]);
    assert_eq!(c.read("0-2", "2-31").await, Err(Error::Denied));
}

#[tokio::test]
async fn asana_checks_both_task_memberships_and_the_selected_project_after_departure() {
    let task = "/tasks/T?opt_fields=gid%2Cprojects.gid";
    let project = "/projects/PB?opt_fields=gid%2Carchived";
    let moved = json!({"data":{"gid":"T","projects":[{"gid":"PA"}]}});
    let f = fixture(vec![
        reply(
            task,
            json!({"data":{"gid":"T","projects":[{"gid":"PA"},{"gid":"PB"}]}}),
        ),
        reply(task, json!({"data":{"gid":"X","projects":[]}})),
        reply(
            task,
            json!({"data":{"gid":"T","projects":[{"gid":"PA"},{}]}}),
        ),
        reply(
            task,
            json!({"data":{"gid":"T","projects":[{"gid":"PA"},{"gid":"PA"}]}}),
        ),
        reply(task, moved.clone()),
        reply(project, json!({})).status(404),
        reply(task, moved.clone()),
        reply(project, json!({"data":{"gid":"PB","archived":true}})),
        reply(task, moved),
        reply(project, json!({"data":{"gid":"PB","archived":false}})),
    ])
    .await;
    let c = Client::new("asana", &f.url, TOKEN).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Malformed,
        Error::Malformed,
        Error::Malformed,
        Error::Denied,
        Error::Denied,
    ] {
        assert_eq!(c.verify_record_departure("PB", "T").await, Err(e));
    }
    c.verify_record_departure("PB", "T").await.unwrap();
}

#[tokio::test]
async fn clickup_requires_a_matching_task_and_explicit_archive_state() {
    let task = "/task/T";
    let f = fixture(vec![
        reply(task, json!({"id":"T","team_id":"321","archived":false})),
        reply(task, json!({"id":"X","team_id":"321","archived":true})),
        reply(task, json!({"id":"T","team_id":"123"})),
        reply(task, json!({"id":"T","team_id":"321","archived":true})),
        reply(task, json!({"id":"T","team_id":"123","archived":false})),
        reply(task, json!({"id":"T","team_id":"321","archived":true})),
    ])
    .await;
    let c = Client::new("clickup", &f.url, TOKEN).unwrap();
    for e in [Error::CursorExpired, Error::Malformed, Error::Malformed] {
        assert_eq!(c.verify_record_departure("321", "T").await, Err(e));
    }
    c.verify_record_departure("321", "T").await.unwrap();
    c.verify_record_departure("321", "T").await.unwrap();
    assert_eq!(c.read("321", "T").await, Err(Error::Denied));
}

#[tokio::test]
async fn youtrack_compares_database_ids_not_project_aliases_or_issue_numbers() {
    let path = "/issues/2-31?fields=id%2Cproject%28id%29";
    let f = fixture(vec![
        reply(path, json!({"id":"2-31","project":{"id":"0-2"}})),
        reply(path, json!({"id":"2-99","project":{"id":"0-3"}})),
        reply(path, json!({"id":"2-31","project":{"id":"ENG"}})),
        reply(path, json!({"id":"2-31","project":{"id":"0-3"}})),
    ])
    .await;
    let c = Client::new("youtrack", &f.url, TOKEN).unwrap();
    assert_eq!(
        c.verify_record_departure("0-2", "ENG-31").await,
        Err(Error::InvalidInput)
    );
    for e in [Error::CursorExpired, Error::Malformed, Error::Malformed] {
        assert_eq!(c.verify_record_departure("0-2", "2-31").await, Err(e));
    }
    c.verify_record_departure("0-2", "2-31").await.unwrap();
}
