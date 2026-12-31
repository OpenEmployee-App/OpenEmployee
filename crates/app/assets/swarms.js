// Run details are fetched with the current desk session, never kept in storage.
export function swarmDesk({ api, byId, node, inspect, roster }) {
  const root = byId("swarms");
  let plans = [], runs = [], view, generation = 0;
  const status = value => value.replaceAll("_", " ").replace(/^./, c => c.toUpperCase());
  const money = n => (n / 1e6).toLocaleString("en-US", {style:"currency",currency:"USD",maximumFractionDigits:6});
  const time = t => t ? new Date(t).toLocaleString() : "No deadline";
  const post = (path, body) => api(path, {method:"POST", body:body && JSON.stringify(body)});
  function notice(message, error = false) {
    const box = root.querySelector("[data-swarm-notice]");
    if (!box) return;
    box.textContent = message;
    box.classList.toggle("error", error);
  }
  function button(label, action, className = "secondary") {
    const item = node("button", label, className);
    item.type = "button";
    item.addEventListener("click", async () => {
      const version = generation;
      item.disabled = true;
      try { await action(item); }
      catch (error) { if (generation === version) notice(error.message || "Could not complete this action.", true); }
      finally { item.disabled = false; }
    });
    return item;
  }
  async function load(id) {
    const request = ++generation;
    try {
      const [snapshot, control] = await Promise.all([api(`/swarm-runs/${id}`), api(`/swarm-runs/${id}/control`)]);
      if (request !== generation) return;
      view = {snapshot, control};
      render();
    } catch (error) {
      if (request !== generation) return;
      view = undefined;
      render();
      notice(error.message || "Run unavailable.", true);
    }
  }
  async function change(path, body, id) {
    await post(path, body);
    await load(id);
  }
  function disclosure(label, entries, empty) {
    const section = node("details", "", "swarm-details");
    section.append(node("summary", label + " (" + entries.length + ")"));
    for (const entry of entries) section.append(node("p", entry));
    if (!entries.length) section.append(node("p", empty, "muted"));
    return section;
  }
  function stepRow(step, control, run) {
    const execution = control.executions.find(e => e.node_id === step.id && e.active);
    const row = node("li", "", "swarm-node-row");
    const body = node("div", "", "swarm-step");
    const title = node("div", "", "swarm-step-title");
    title.append(node("strong", step.title), node("span", status(execution?.task_state || execution?.state || "waiting"), "swarm-status"));
    body.append(title);
    const dependencies = step.depends_on.map(id => control.plan.nodes.find(n => n.id === id)?.title || id);
    const unresolved = step.required_evidence.filter(kind => !execution?.evidence.includes(kind));
    body.append(node("p", [status(step.kind), execution?.seat || step.role, dependencies.length ? "After " + dependencies.join(", ") : null].filter(Boolean).join(" · ")));
    if (execution) {
      body.append(node("p", "Attempt " + execution.attempt + " of " + step.max_attempts +
        (["running","queued"].includes(execution.state) ? " · Lease ends " + time(execution.expires_at) : ""), "muted"));
      if (execution.task_state === "waiting_approval") body.append(node("p","Waiting for a human to review the exact action.", "swarm-wait"));
      if (execution.task_state === "needs_reconciliation") body.append(node("p","The result is uncertain. Check the original request before retrying.", "swarm-wait"));
      for (const a of execution.actions) {
        const text = a.verified ? "Verified receipt" : a.outcome === "uncertain" ? "Readback required" : a.approved ? "Approved, awaiting execution" : status(a.state);
        body.append(node("p", text + " · " + (a.attempt_id || a.proposal_id), "swarm-reference"));
      }
    }
    if (unresolved.length) body.append(node("p","Evidence needed: " + unresolved.join(", "), "swarm-wait"));
    row.append(body);
    const actions = node("div", "", "swarm-actions");
    if (execution?.task_id) actions.append(button(execution.task_state === "waiting_approval" ? "Review action" : "Open task", () => inspect(execution.task_id)));
    for (const action of execution?.actions || []) {
      if (action.outcome === "uncertain") actions.append(button("Check readback", () => change(`/attempts/${action.attempt_id}/reconcile`, null, run.id)));
    }
    if (execution && run.status === "running" && execution.attempt < step.max_attempts &&
        ["failed","fenced","queued","running"].includes(execution.state) &&
        !execution.actions.some(a => !["rejected","previewed"].includes(a.state))) {
      const standby = node("select");
      standby.setAttribute("aria-label","Replacement for " + step.title);
      standby.append(new Option("Same employee", ""));
      for (const seat of roster().filter(s => s.can_assign && !s.paused && (!step.role || s.role === step.role))) {
        standby.append(new Option(seat.label || seat.name, seat.id));
      }
      actions.append(standby, button("Replace worker", async () => {
        if (!confirm("End the current attempt and use one retry for " + step.title + "?")) return;
        await change(`/swarm-children/${execution.child_id}/replace`, {standby_seat:standby.value || null}, run.id);
      }));
    }
    if (actions.childElementCount) row.append(actions);
    return row;
  }
  function runCard({snapshot, control}) {
    const {run, evidence, evaluations, events, messages} = snapshot;
    const {plan, owner, usage, reservations} = control;
    const card = node("article", "", "swarm-run-card");
    const head = node("div", "", "swarm-card-heading");
    const title = node("div", "", "swarm-run-title");
    title.append(node("h2",plan.title), node("span",status(run.status),"swarm-status"));
    const actions = node("div", "", "swarm-actions");
    const path = `/swarm-runs/${run.id}`;
    const state = next => change(path + "/status", {status:next}, run.id);
    actions.append(button("Refresh", () => load(run.id)));
    if (run.status === "queued") actions.append(button("Start workers", () => change(path + "/schedule", null, run.id)));
    if (run.status === "running") actions.append(button("Pause", () => state("paused")));
    if (run.status === "paused") actions.append(button("Resume", () => state("running")));
    if (["queued","running","paused","canceling"].includes(run.status)) {
      actions.append(button("Cancel run", () => confirm("Cancel all unfinished work?") && state("canceled"),"quiet"));
      actions.append(button("Emergency stop", () => confirm("Stop all workers now? Pending external actions will still need readback.") &&
        change(path + "/emergency-stop", null, run.id), "danger"));
    }
    head.append(title, actions);
    card.append(head,node("p",plan.objective,"swarm-objective"),
      node("p", `Owner: ${owner} · ${status(plan.topology)} · Revision ${run.plan_revision} · Deadline: ${time(usage.deadline)}`, "swarm-meta"));
    const stats = node("dl", "", "swarm-stats");
    const metrics = [["Active workers", `${run.active_children} / ${plan.budget.max_parallel}`],
      ["Provider spend", money(usage.provider_micros) + " / " + money(plan.budget.provider_budget_micros)],
      ["Held for calls", money(usage.held_provider_micros)],
      ["Tokens", usage.tokens.toLocaleString() + " / " + (usage.max_tokens ?? 1000000).toLocaleString()],
      ["Reserved tokens", (usage.held_tokens ?? 0).toLocaleString()],
      ["Active workspaces", String(usage.active_workspaces ?? 0)],
      ["Workspace time reserved", (usage.workspace_seconds ?? 0).toLocaleString() + " s"],
      ["Tool calls", `${usage.tool_calls} / ${plan.budget.max_tool_calls}`],
      ["Messages",`${usage.messages} / ${plan.budget.max_messages}`],
      ["Storage",usage.storage_bytes.toLocaleString() + " bytes"], ["Evidence",evidence.filter(e => e.verified).length + " verified"]];
    for (const [label,value] of metrics) {
      const item = node("div"); item.append(node("dt",label),node("dd",value)); stats.append(item);
    }
    card.append(stats);
    const table = node("ol", "", "swarm-node-list");
    for (const step of plan.nodes) table.append(stepRow(step,control,run));
    card.append(table,
      disclosure("Evidence and artifacts",evidence.map(e => [e.node_id, e.kind, e.verified ? "Verified" : "Proposed",e.source_revision,e.artifact_id,e.digest].filter(Boolean).join(" · ")),"No evidence submitted yet."),
      disclosure("Reviews",evaluations.map(e => [e.node_id,e.evaluator,status(e.status),e.independent?"Independent":"Advisory",e.details_digest].join(" · ")),"No reviews recorded."),
      disclosure("Handoffs",messages.map(m => [m.source_node + " → " + (m.destination_node || "Owner"),status(m.kind),m.audience,m.payload_digest].join(" · ")),"No handoffs."),
      disclosure("Reservations",reservations.map(r => time(r.created_at) + " · " + (r.actual ? "Settled " + money(r.actual.provider_micros) : "Held " + money(r.estimate.provider_micros))),"No separate reservations."),
      disclosure("Activity",events.slice().reverse().map(e => [time(e.created_at),e.node_id,status(e.kind)].filter(Boolean).join(" · ")),"No activity."));
    card.append(button("Export evidence",async () => {
      const result = await api(path + "/evidence-manifest");
      const link = node("a");
      link.href = URL.createObjectURL(new Blob([JSON.stringify(result,null,2)],{type:"application/json"}));
      link.download = `swarm-${run.id}.json`;
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href),1000);
    }));
    return card;
  }

  function render() {
    root.replaceChildren();
    const heading = node("div", "", "view-heading");
    const title = node("h1","Agent teams"); title.id = "swarms-heading";
    heading.append(title,button("Reload",connect));
    const noticeBox = node("p","","notice");
    noticeBox.setAttribute("role","status");
    noticeBox.dataset.swarmNotice = "";
    root.append(heading,noticeBox);
    if (runs.length) {
      const select = node("select");
      select.setAttribute("aria-label","Recent runs");
      select.append(new Option("Choose a run",""));
      for (const item of runs) select.append(new Option(`${item.title} · ${status(item.status)} · ${item.id.slice(0,8)}`,item.id));
      select.value = view?.snapshot.run.id || "";
      select.onchange = () => { if (select.value) load(select.value); else { ++generation; view = undefined; render(); } };
      root.append(select);
    }
    if (view) root.append(runCard(view));
    const plansHead = node("div","","swarm-card-heading");
    const file = node("input");
    file.type = "file"; file.accept = ".json"; file.hidden = true;
    const create = button("Import plan", () => file.click());
    file.onchange = async () => {
      const input = file.files[0];
      if (!input) return;
      file.value = "";
      const version = generation;
      try {
        if (input.size > 262144) throw new Error("Select a plan smaller than 256 KiB.");
        const draft = JSON.parse(await input.text());
        if (version !== generation) return;
        const checked = await post("/swarm-plans/validate",draft);
        if (version !== generation || !confirm(`Save “${draft.title}” revision ${checked.revision} with ${draft.nodes.length} steps? Workers will not start yet.`)) return;
        await post("/swarm-plans",draft);
        if (version === generation) await connect();
      } catch (error) { if (version === generation) notice(error.message || "Invalid plan.",true); }
    };
    plansHead.append(node("h2","Saved plans"),create,file);
    root.append(plansHead);
    if (!plans.length) root.append(node("p","Import a plan to assign specialists, set spending limits and choose who reviews each step.", "empty-state"));
    const list = node("div","","swarm-plan-list");
    for (const plan of plans) {
      const card = node("article","","swarm-plan-card");
      const name = node("div","","swarm-plan-title");
      name.append(node("h3",plan.title),node("span",status(plan.topology),"swarm-status"));
      card.append(name,node("p",plan.objective,"swarm-objective"),
        node("p",`${plan.nodes.length} steps · ${plan.budget.max_parallel} parallel · ${money(plan.budget.provider_budget_micros)} limit · Revision ${plan.revision}`,"swarm-meta"));
      const preview = node("p","","swarm-preview-result");
      preview.setAttribute("role","status");
      const actions = node("div","","swarm-actions");
      async function currentPlan() {
        const result = await api(`/swarm-plans/${plan.id}/preview`);
        if (result.plan.revision !== plan.revision || !result.plan_digest) {
          throw Error("This plan changed. Reload and review the new revision before starting.");
        }
        return result;
      }
      actions.append(button("Preview",async () => {
        const result = await currentPlan();
        preview.textContent = result.ready_nodes.length ? "Ready: " + result.ready_nodes.join(", ") : "No new steps are ready.";
      }),button("Start run",async () => {
        const version = generation;
        const result = await currentPlan();
        if (version !== generation) return;
        const run = await api(`/swarm-plans/${plan.id}/runs`, {
          method: "POST", headers: {"X-OpenEmployee-Plan-Digest": result.plan_digest},
        });
        if (run.status === "queued") await post(`/swarm-runs/${run.id}/schedule`);
        await connect(run.id);
      }));
      card.append(actions,preview); list.append(card);
    }
    root.append(list);
  }

  async function connect(id) {
    const request = ++generation;
    try {
      const [available, recent] = await Promise.all([api("/swarm-plans"),api("/swarm-runs")]);
      if (request !== generation) return;
      plans = available; runs = recent;
      const selected = typeof id === "string" ? id : (runs.find(r => r.id === view?.snapshot.run.id) || runs[0])?.id;
      if (selected) return load(selected);
      view = undefined; render();
    } catch (error) {
      if (request !== generation) return;
      clear(); render(); notice(error.message || "Could not load agent teams.", true);
    }
  }
  function clear() { ++generation; plans = []; runs = []; view = undefined; root.replaceChildren(); }
  return { connect, clear, available:() => true };
}
