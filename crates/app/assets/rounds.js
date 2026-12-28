import { icon } from "./workspace.js";

const execution = {
  queued: "Queued", paused: "Paused", disabled: "Employee disabled", claimed: "In progress",
  waiting: "Waiting", review: "Review needed", reconcile: "Check the result",
  closed: "Manually closed", canceled: "Canceled", reassigned: "Reassigned", complete: "Complete"
};
const delivery = {
  not_required: "Not required", pending: "Pending", uncertain: "Uncertain",
  withheld: "Withheld", confirmed: "Confirmed"
};

export function localTime(value, zone) {
  if (!value) return "Not set";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "Time unavailable";
  try {
    return date.toLocaleString(undefined, { timeZone: zone, dateStyle: "medium", timeStyle: "short" });
  } catch {
    return date.toISOString();
  }
}

export function roundState(node, state) {
  const badge = node("span", state[0].toUpperCase() + state.slice(1), "task-status");
  badge.dataset.status = {
    active: "running", paused: "waiting", missed: "needs_reconciliation",
    held: "needs_reconciliation", completed: "done", issued: "running"
  }[state] || state;
  return badge;
}

// Use the same calendar for the proposal and the server's approved dates.
export function roundDates(node, dates, zone, inspect) {
  const box = node("div", "", "round-calendar");
  if (dates.length > 3) box.tabIndex = 0;
  const table = node("table"), head = node("tr"), body = node("tbody");
  table.setAttribute("aria-label", (inspect ? "Approved" : "Proposed") + " round dates in " + zone);
  const labels = ["Date", "Start", "Check", "Due"];
  if (inspect) labels.push("Status");
  for (const label of labels) head.append(Object.assign(node("th", label), { scope:"col" }));
  const day = new Intl.DateTimeFormat(undefined, {
    timeZone: zone, weekday: "short", month: "short", day: "numeric", year: "numeric"
  });
  const clock = new Intl.DateTimeFormat(undefined, { timeZone: zone, timeStyle: "short" });
  for (const date of dates) {
    const row = node("tr"), start = day.format(new Date(date.start_at));
    row.append(Object.assign(node("th", start), { scope:"row" }));
    for (const value of [date.start_at, date.check_at, date.due_at]) {
      const cell = node("td"), local = new Date(value);
      const time = node("time", clock.format(local));
      time.dateTime = local.toISOString();
      if (day.format(local) !== start) time.append(node("small", day.format(local)));
      cell.dataset.label = labels[row.children.length];
      cell.append(time);
      row.append(cell);
    }
    if (inspect) {
      const cell = node("td");
      cell.append(roundState(node, date.state));
      if (date.round_id) {
        const open = node("button", "Inspect", "quiet");
        open.type = "button";
        open.setAttribute("aria-label", "Inspect " + date.period);
        open.onclick = () => inspect(date.round_id);
        cell.append(open);
      }
      row.append(cell);
    }
    body.append(row);
  }
  table.createTHead().append(head);
  table.append(body);
  box.append(table);
  return box;
}

export function roundFacts(node, entries) {
  const line = node("dl", "", "round-timing");
  for (const [label, value] of entries) {
    const entry = node("div");
    entry.append(node("dt", label), node("dd", value));
    line.append(entry);
  }
  return line;
}

const bucket = round => round.attention ? "attention" : round.verified < round.expected ? "waiting" : "verified";
const coverage = round => round.verified + " of " + round.expected + " verified";
const category = { all: "All rounds", attention: "Needs attention", waiting: "Waiting", verified: "Verified" };

function reportName(item, roster) {
  const others = roster.filter(other => other.name === item.name && other.seat_id !== item.seat_id);
  if (!others.length) return item.name;
  const short = item.seat_id.slice(0, 8);
  return item.name + " / " + (others.some(other => other.seat_id.startsWith(short)) ? item.seat_id : short);
}

function reason(item) {
  const problems = [];
  if (item.execution !== "complete") problems.push(execution[item.execution] || "Check task");
  if (["pending", "uncertain", "withheld"].includes(item.delivery)) {
    problems.push("Delivery " + delivery[item.delivery].toLowerCase());
  }
  if (!item.verified) problems.push("outcome unverified");
  return problems.join(", ") || "Check task";
}

export function roundDesk({ api, node, byId, inspect, forgetPlan, openTasks }) {
  const root = byId("team-rounds"), status = byId("round-status"), header = byId("round-heading");
  const overview = byId("round-overview"), focus = byId("round-focus"), refresh = byId("refresh-rounds");
  let revision = 0, detail = 0, items = [], next, filter = "all", selected, inboxLink = false;
  const button = (text, action, style = "secondary") => {
    const control = node("button", text, style);
    control.type = "button";
    control.onclick = action;
    return control;
  };
  function clear() {
    forgetPlan();
    revision++;
    detail++;
    items = [];
    next = selected = null;
    inboxLink = false;
    filter = "all";
    root.hidden = true;
    refresh.disabled = false;
    overview.replaceChildren();
    focus.replaceChildren();
    status.textContent = "";
    status.classList.remove("error");
  }
  function failed(error) {
    clear();
    if ([401, 403, 404].includes(error.status)) {
      status.textContent = "You need current review access to see these rounds.";
      return;
    }
    status.classList.add("error");
    status.textContent = "Round status unavailable. Refresh to check saved work.";
  }
  function schedule(round) {
    return roundFacts(node, [
      ["Manager", round.manager_name],
      ["Escalate to", round.owner_active ? round.owner_name : "Owner unavailable. Ask a team lead."],
      ["Check time", localTime(round.check_at, round.zone)],
      ["Due", localTime(round.due_at, round.zone)]
    ]);
  }
  function progress(round) {
    const box = node("span", "", "round-progress");
    const bar = node("progress");
    bar.max = round.expected;
    bar.value = round.verified;
    bar.setAttribute("aria-label", "Verified assignments");
    box.append(node("span", coverage(round)), bar);
    return box;
  }
  function badge(round) {
    const key = bucket(round);
    const el = node("span", category[key], "task-status");
    el.dataset.status = {attention:"needs_reconciliation", waiting:"waiting", verified:"done"}[key];
    return el;
  }
  function empty() {
    const box = node("div", "", "empty-state round-intro");
    const copy = node("span", "Open a task, then choose ");
    copy.append(node("b", "Manage task"), " and ", node("b", "Plan a team round"), ".");
    const choose = button("Find a task", openTasks, "");
    choose.append(icon("arrow"));
    box.append(icon("people"), node("strong", "Start a round from a task"), copy, choose);
    return box;
  }
  function renderList() {
    overview.hidden = Boolean(selected);
    overview.replaceChildren();
    if (selected) return;
    if (!items.length) {
      overview.append(empty());
      return;
    }
    const controls = node("div", "", "round-filters");
    controls.setAttribute("role", "group");
    controls.setAttribute("aria-label", "Filter loaded rounds");
    const visible = filter === "all" ? items : items.filter(round => bucket(round) === filter);
    for (const [key, title] of Object.entries(category)) {
      const count = key === "all" ? items.length : items.filter(round => bucket(round) === key).length;
      const toggle = button(title, () => {
        filter = key;
        renderList();
        overview.querySelector('[data-filter="' + key + '"]').focus();
      }, "quiet");
      toggle.append(node("span", String(count)));
      toggle.dataset.filter = key;
      toggle.setAttribute("aria-pressed", String(filter === key));
      controls.append(toggle);
    }
    overview.append(controls);
    if (!visible.length) {
      const note = node("div", "", "empty-state");
      note.append(icon("rounds"), node("strong", "No matching rounds"),
        node("span", next ? "Try a different filter or load older rounds." : "Try a different filter."),
        button("Show all rounds", () => overview.querySelector('[data-filter="all"]').click()));
      overview.append(note);
    }
    for (const round of visible) {
      const open = button("", () => openRound(round.id), "round-row");
      open.dataset.round = round.id;
      const summary = node("span", "", "round-description");
      summary.append(node("strong", round.outcome), node("small", "Managed by " + round.manager_name));
      const waiting = round.assignments.filter(a => a.attention);
      if (waiting.length) {
        const first = waiting[0];
        summary.append(node("small", reportName(first, round.assignments) + ": " + reason(first) +
          (waiting.length > 1 ? " (+" + (waiting.length - 1) + " more)" : ""), "round-reasons"));
      }
      if (!round.owner_active) summary.append(node("small", "Escalation owner unavailable", "round-reasons"));
      const due = node("span", "", "round-due");
      due.append(node("span", "Due " + localTime(round.due_at, round.zone)), node("small", round.zone));
      if (round.missed) due.append(node("small", "Deadline missed", "round-reasons"));
      open.append(summary, badge(round), progress(round), due, icon("next"));
      overview.append(open);
    }
    if (next) overview.append(button("Load more rounds", () => load(next)));
  }
  function renderDetail(round, fromInbox = false) {
    const top = node("div", "", "round-header"), title = node("h2", round.outcome);
    title.tabIndex = -1;
    top.append(title, button("Open parent task", () => inspect(round.task_id)), button("Back to rounds", () => {
      if (fromInbox) {
        header.focus();
        load();
        return;
      }
      selected = null;
      detail++;
      status.textContent = listStatus();
      focus.replaceChildren();
      renderList();
      (overview.querySelector('[data-round="' + round.id + '"]') || header).focus();
    }));
    const meta = node("div", "", "round-meta");
    meta.append(badge(round), progress(round), node("small", "Times in " + round.zone));
    if (round.missed) meta.append(node("span", "Deadline missed", "round-warning"));
    focus.replaceChildren(top, meta, schedule(round));
    const record = node("details");
    record.append(node("summary", "Commitment and owners"), node("p", "Commitment: " + round.commitment_id),
      node("p", "Project: " + round.project + " / Duty: " + round.duty + " / Period: " + round.period + " / Work item: " + round.work_item),
      node("p", "Responsible seat: " + round.manager_name + " / " + round.seat_id),
      node("p", "Escalation owner: " + round.owner_name + " / " + round.owner_id));
    focus.append(record);
    if (round.expected !== round.assignments.length) {
      focus.append(node("p", "The full roster is unavailable. The expected total has not changed.", "notice error"));
    }
    const roster = node("div", "", "round-roster");
    const ordered = [...round.assignments].sort((a, b) => Number(b.attention) - Number(a.attention));
    for (const item of ordered) {
      const card = node("article"), line = node("div", "", "round-header");
      const open = button("Open task", () => inspect(item.task_id));
      const name = reportName(item, round.assignments);
      open.setAttribute("aria-label", "Open task for " + name);
      line.append(node("h4", name), open);
      card.append(line);
      if (item.attention) card.append(node("span", "Needs attention", "round-warning"));
      if (item.missed) card.append(node("span", "Deadline missed", "round-warning"));
      card.append(node("p", item.question), node("small", "Evidence needed: " + item.evidence));
      const facts = node("dl");
      const proof = item.verified ? "Verified" + (item.verified_at ? " / " + localTime(item.verified_at, round.zone) : "") : "Unverified";
      for (const [label, value] of [
        ["Work status", execution[item.execution]],
        ["First picked up", item.claimed_at ? localTime(item.claimed_at, round.zone) : "Not yet picked up"],
        ["Delivery", delivery[item.delivery]], ["Outcome", proof]
      ]) facts.append(node("dt", label), node("dd", value || "Unavailable"));
      const info = node("details");
      info.append(node("summary", "Task and employee details"),
        node("p", "Task status: " + item.state.replaceAll("_", " ")),
        node("p", "Employee ID: " + item.seat_id));
      card.append(facts, info);
      roster.append(card);
    }
    focus.append(node("h3", "Individual assignments", "round-roster-title"), roster);
    title.focus();
  }
  async function openRound(id, fromInbox = false) {
    // A calendar can link to an older round or one issued since the list loaded.
    if (fromInbox) clear();
    inboxLink = fromInbox;
    revision++;
    const ticket = ++detail;
    root.hidden = false;
    refresh.disabled = false;
    selected = id;
    renderList();
    focus.replaceChildren(node("p", "Checking saved assignments..."));
    try {
      const round = await api("/rounds/" + encodeURIComponent(id));
      if (ticket !== detail) return;
      const index = items.findIndex(item => item.id === id);
      if (index === -1) items.unshift(round);
      else items[index] = round;
      status.classList.remove("error");
      status.textContent = "Round checked at " + new Date().toLocaleTimeString();
      if (filter !== bucket(round)) filter = "all";
      renderDetail(round, fromInbox);
    } catch (error) {
      if (ticket === detail) failed(error);
    }
  }
  function listStatus() {
    if (!items.length) return "";
    const flagged = items.filter(r => r.attention).length;
    return items.length + (items.length === 1 ? " round" : " rounds") + (next ? " loaded" : "") +
      ", " + flagged + (flagged === 1 ? " needs" : " need") + " attention";
  }
  async function load(before) {
    const ticket = ++revision;
    detail++;
    selected = null;
    inboxLink = false;
    focus.replaceChildren();
    refresh.disabled = true;
    status.textContent = "Reading saved rounds...";
    status.classList.remove("error");
    overview.replaceChildren();
    try {
      const result = await api("/rounds" + (before ? "?before=" + encodeURIComponent(before) : ""));
      if (ticket !== revision) return;
      const merged = new Map((before ? items : []).map(item => [item.id, item]));
      for (const round of result.items) merged.set(round.id, round);
      items = Array.from(merged.values());
      next = result.next;
      root.hidden = false;
      status.textContent = listStatus();
      renderList();
      if (before) header.focus();
    } catch (error) {
      if (ticket === revision) failed(error);
    } finally {
      if (ticket === revision) refresh.disabled = false;
    }
  }
  refresh.prepend(icon("rounds"));
  refresh.onclick = () => selected ? openRound(selected, inboxLink) : load();
  byId("view-schedules").onclick = () => byId("round-schedules").querySelector("h2")?.focus();
  function saved(round) {
    inboxLink = false;
    revision++;
    detail++;
    refresh.disabled = false;
    root.hidden = false;
    items = [round, ...items.filter(r => r.id !== round.id)];
    filter = "all";
    selected = round.id;
    status.classList.remove("error");
    status.textContent = "Round saved. " + round.expected + (round.expected === 1 ? " assignment recorded." : " assignments recorded.");
    renderList();
    renderDetail(round);
  }
  return { clear, load, saved, openRound };
}
