//! Opt-in local stdio transport. No network listener and no way to mint a review.
use super::*;
use openemployee_store::Human;
use serde_json::Value;
use std::io::{BufRead, Read, Write};

const LIMIT: u64 = 262144;
const PREFIX: &str = "openemployee.swarm.";
struct Tool {
    name: &'static str,
    description: &'static str,
    args: &'static [&'static str],
    write: bool,
}
fn tools(control: bool) -> impl Iterator<Item = Tool> {
    let specs: [(&str, &str, &[&str], bool); 15] = [
        (
            "validate",
            "Check a plan without saving it.",
            &["plan"],
            false,
        ),
        ("plans", "List accessible plans.", &[], false),
        ("runs", "List recent accessible runs.", &[], false),
        (
            "preview",
            "Inspect a plan and get the revision digest.",
            &["plan_id"],
            false,
        ),
        (
            "control",
            "Inspect attempts, approvals and budgets.",
            &["run_id"],
            false,
        ),
        (
            "snapshot",
            "Read redacted execution history.",
            &["run_id"],
            false,
        ),
        (
            "evidence",
            "Export the evidence manifest and checksum.",
            &["run_id"],
            false,
        ),
        (
            "create",
            "Save a plan or an immutable revision.",
            &["plan"],
            true,
        ),
        (
            "start",
            "Start the exact previewed plan.",
            &["plan_id", "plan_digest"],
            true,
        ),
        (
            "pause",
            "Suspend a run and fence current leases.",
            &["run_id"],
            true,
        ),
        (
            "resume",
            "Recheck a paused run and continue.",
            &["run_id"],
            true,
        ),
        ("cancel", "Cancel outstanding work.", &["run_id"], true),
        (
            "emergency_stop",
            "Fence all active workers.",
            &["run_id"],
            true,
        ),
        (
            "retry",
            "Replace a child within its retry allowance.",
            &["child_id"],
            true,
        ),
        (
            "takeover",
            "Replace a child on an authorized alternate seat.",
            &["child_id", "seat_id"],
            true,
        ),
    ];
    specs
        .into_iter()
        .map(|(name, description, args, write)| Tool {
            name,
            description,
            args,
            write,
        })
        .chain(std::iter::once(Tool {
            name: "reconcile",
            description: "Read back one original attempt; never resend it.",
            args: &["run_id", "attempt_id"],
            write: true,
        }))
        .filter(move |t| control || !t.write)
}

impl Tool {
    fn schema(&self) -> Value {
        let properties: serde_json::Map<_, _> = self
            .args
            .iter()
            .map(|&name| {
                let shape = match name {
                    "plan" => json!({"type":"object"}),
                    "plan_digest" => json!({"type":"string","pattern":"^[0-9a-f]{64}$"}),
                    _ => json!({"type":"string","format":"uuid"}),
                };
                (name.to_owned(), shape)
            })
            .collect();
        json!({"name":format!("{PREFIX}{}",self.name),"description":self.description,
            "annotations":{"readOnlyHint":!self.write,"destructiveHint":self.write,"openWorldHint":self.name=="reconcile"},
            "inputSchema":{"type":"object","required":self.args,"properties":properties,"additionalProperties":false}})
    }

    async fn invoke(
        &self,
        store: &Store,
        human: &Human,
        args: &Value,
        key_file: Option<&Path>,
    ) -> Result<Value> {
        let uuid = |name: &str| -> Result<Uuid> { Ok(serde_json::from_value(args[name].clone())?) };
        let run_id = || uuid("run_id");
        Ok(match self.name {
            "validate" | "create" => {
                let plan: SwarmPlan = serde_json::from_value(args["plan"].clone())?;
                plan.validate()?;
                let plan = if self.write {
                    store.create_swarm_plan(human, plan).await?
                } else {
                    plan
                };
                json!({"id":plan.id,"revision":plan.revision,"plan_digest":plan.digest(),"valid":true})
            }
            "plans" => json!({"plans":store.swarm_plans(human).await?}),
            "runs" => json!({"runs":store.mobile_runs(human).await?}),
            "preview" => {
                let (plan, ready) = store.swarm_plan_preview(human, uuid("plan_id")?).await?;
                json!({"plan":plan,"plan_digest":plan.digest(),"ready_nodes":ready})
            }
            "start" => {
                let digest = args["plan_digest"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("expected digest"))?;
                let run = store
                    .start_swarm_revision(human, uuid("plan_id")?, Some(digest))
                    .await?;
                if matches!(run.status, SwarmStatus::Queued | SwarmStatus::Running) {
                    store.schedule_swarm(human, run.id).await?;
                }
                json!(store.swarm_snapshot(human, run.id).await?.run)
            }
            "control" => store.swarm_control(human, run_id()?).await?,
            "snapshot" => json!(store.swarm_snapshot(human, run_id()?).await?),
            "evidence" => crate::swarm_cli::manifest(store.swarm_snapshot(human, run_id()?).await?),
            "pause" | "resume" | "cancel" => {
                let status = match self.name {
                    "pause" => SwarmStatus::Paused,
                    "resume" => SwarmStatus::Running,
                    _ => SwarmStatus::Canceled,
                };
                store.set_swarm_status(human, run_id()?, status).await?;
                json!({"run":run_id()?,"status":status})
            }
            "emergency_stop" => {
                store.emergency_stop_swarm(human, run_id()?).await?;
                json!({"run":run_id()?,"status":"canceled"})
            }
            "retry" | "takeover" => {
                let seat = (self.name == "takeover")
                    .then(|| uuid("seat_id"))
                    .transpose()?;
                let id = store
                    .replace_swarm_child(human, uuid("child_id")?, seat)
                    .await?;
                json!({"child":id})
            }
            "reconcile" => {
                let id = uuid("attempt_id")?;
                let view = store.swarm_control(human, run_id()?).await?;
                let found = view["executions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|e| e["actions"].as_array().into_iter().flatten())
                    .any(|a| a["attempt_id"] == id.to_string() && a["outcome"] == "uncertain");
                anyhow::ensure!(found, "not an uncertain attempt for this run");
                json!({"attempt":id,"verified":super::reconcile(store,human,id,key_file).await?})
            }
            _ => bail!("unknown operator tool"),
        })
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

async fn handle(
    store: &Store,
    token: &str,
    control: bool,
    key: Option<&Path>,
    body: Value,
) -> Option<Value> {
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    if body.get("id").is_none()
        && body["method"]
            .as_str()
            .is_some_and(|m| m.starts_with("notifications/"))
    {
        return None;
    }
    let Some(method) = body["method"].as_str() else {
        return Some(error(Value::Null, -32600, "Invalid request"));
    };
    if body["jsonrpc"] != "2.0"
        || !(id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 256))
    {
        return Some(error(Value::Null, -32600, "Invalid request"));
    }
    let Ok(human) = store.authenticate(token).await else {
        return Some(error(id, -32001, "Operator session unavailable"));
    };
    let result = match method {
        "initialize" => {
            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{"listChanged":false}},
            "serverInfo":{"name":"OpenEmployee local operator","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools(control).map(|t|t.schema()).collect::<Vec<_>>()}),
        "tools/call" => {
            let params = &body["params"];
            let Some(tool) =
                tools(control).find(|t| params["name"] == format!("{PREFIX}{}", t.name))
            else {
                return Some(error(id, -32602, "Tool unavailable"));
            };
            let empty = json!({});
            let args = params.get("arguments").unwrap_or(&empty);
            if !args.as_object().is_some_and(|a| {
                a.len() == tool.args.len() && tool.args.iter().all(|k| a.contains_key(*k))
            }) {
                return Some(error(id, -32602, "Invalid arguments"));
            }
            match tool.invoke(store, &human, args, key).await {
                Ok(value) => {
                    json!({"isError":false,"content":[{"type":"text","text":value.to_string()}],
                    "structuredContent":value})
                }
                Err(_) => json!({"isError":true,"content":[{"type":"text",
                    "text":"Request unavailable. Check current authority and state before trying again."}]}),
            }
        }
        _ => return Some(error(id, -32601, "Method unavailable")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub(super) async fn serve(
    store: &Store,
    token: &str,
    control: bool,
    key: Option<&Path>,
) -> Result<()> {
    store.authenticate(token).await?;
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut output = std::io::stdout().lock();
    loop {
        let mut bytes = vec![];
        let n = input
            .by_ref()
            .take(LIMIT + 1)
            .read_until(b'\n', &mut bytes)?;
        if n == 0 {
            return Ok(());
        }
        anyhow::ensure!(n as u64 <= LIMIT, "MCP request too large");
        let response = match serde_json::from_slice(&bytes) {
            Ok(body) => handle(store, token, control, key, body).await,
            Err(_) => Some(error(Value::Null, -32700, "Invalid JSON")),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            writeln!(&mut output)?;
            output.flush()?;
        }
    }
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn controls_require_opt_in_the_previewed_revision_and_an_active_human(
        pool: sqlx::PgPool,
    ) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let f = store.seed_fixture().await.unwrap();
        let token = f.admin_token;
        assert_eq!(
            handle(&store, &token, true, None, json!({"jsonrpc":"2.0","id":1}))
                .await
                .unwrap()["error"]["code"],
            -32600
        );
        let admin = store.authenticate(&token).await.unwrap();
        let seat = f.seats[0];
        let parent = store
            .submit(
                &admin,
                seat,
                "Review pull #66",
                json!({"request":"check pull"}),
                "operator",
            )
            .await
            .unwrap();
        let mut plan: SwarmPlan = serde_json::from_str(include_str!(
            "../../../../fixtures/swarms/security-review.json"
        ))
        .unwrap();
        plan.parent_seat = seat;
        plan.task_id = Some(parent.id);
        plan.nodes.truncate(1);
        plan.nodes[0].seat_id = None;
        plan.nodes[0].role = None;
        plan.nodes[0].capabilities.clear();
        let call = async |name: &str, arguments: Value, write: bool| {
            handle(
                &store,
                &token,
                write,
                None,
                json!({"id":1,"jsonrpc":"2.0","method":"tools/call",
              "params":{"name":format!("{PREFIX}{name}"),"arguments":arguments}}),
            )
            .await
            .unwrap()
        };
        assert_eq!(
            call("create", json!({"plan":plan}), false).await["error"]["code"],
            -32602
        );
        assert_eq!(
            call("approve", json!({}), true).await["error"]["code"],
            -32602
        );
        assert_eq!(
            call("create", json!({"plan":plan}), true).await["result"]["isError"],
            false
        );
        let preview = call("preview", json!({"plan_id":plan.id}), false).await;
        let old = preview["result"]["structuredContent"]["plan_digest"].clone();
        plan.revision += 1;
        store.create_swarm_plan(&admin, plan.clone()).await.unwrap();
        assert_eq!(
            call("start", json!({"plan_id":plan.id,"plan_digest":old}), true).await["result"]["isError"],
            true
        );
        let response = call(
            "start",
            json!({"plan_id":plan.id,"plan_digest":plan.digest()}),
            true,
        )
        .await;
        let run = response["result"]["structuredContent"]["id"].clone();
        assert!(run.is_string(), "{response:?}");
        let query = json!({"run_id":run});
        assert_eq!(
            call("pause", query.clone(), false).await["error"]["code"],
            -32602
        );
        for name in ["pause", "resume", "emergency_stop"] {
            assert_eq!(
                call(name, query.clone(), true).await["result"]["isError"],
                false
            );
        }
        let manifest = call("evidence", query.clone(), false).await;
        assert_eq!(
            manifest["result"]["structuredContent"]["manifest"]["run"]["status"],
            "canceled"
        );
        assert!(!manifest.to_string().contains("lease_token"));
        sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp()")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(call("snapshot", query, true).await["error"]["code"], -32001);
    }
}
