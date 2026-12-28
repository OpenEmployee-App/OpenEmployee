import { knowledgeDesk } from "./knowledge.js";
import { localAdmin, permissions } from "./local-admin.js";
import { pullDesk } from "./pull-reviews.js";
import { signInDesk } from "./sessions.js";
import { compareStatement } from "./usage-statement.js";
import { exportUsage } from "./usage-export.js";
import { gatewayActivity, exactCost } from "./usage-apps.js";

const integer = n => n.toLocaleString("en-US");
const amount = n => n == null ? "Not set" : n.toLocaleString("en-US", {
  style: "currency", currency: "USD", minimumFractionDigits: 2,
  maximumFractionDigits: n !== 0 && Math.abs(n) < .01 ? 9 : 4
});
const cost = n => n == null ? "Unknown" : amount(n / 1e9);
const budget = n => n == null ? "Not set" : amount(n / 1e6);
const reserved = micros => exactCost(BigInt(micros) * 1000n);
const spend = row => row.estimated_nanos + row.reported_nanos;
const tokens = row => row.input_tokens + row.output_tokens;
const callStatus = status => ({
  success: "Success", pending: "Pending", invalid: "Invalid", unavailable: "Unavailable", rejected: "Rejected"
})[status] || "Unknown";
const callPrice = row => row.cost_nanos == null
  ? row.status === "pending" ? "Awaiting price" : "Unknown"
  : exactCost(row.cost_nanos);
const requestScope = ["team", "seat", "profile", "purpose", "attribution"];
const reportScope = [...requestScope, "cost", "missing", "over", "failed"];
const pendingCount = row => Number.isSafeInteger(row.pending) && row.pending >= 0 &&
  row.pending <= row.calls - row.failed ? row.pending : null;
// Pending calls may already carry a price or token count. Don't subtract them twice.
function finishedMissing(row, metric) {
  const missing = metric === "spend" ? row.unpriced : row.calls - row.metered;
  const finished = metric === "spend" ? row.finished_unpriced : row.finished_unmetered;
  if (Number.isSafeInteger(finished) && finished >= 0 && finished <= missing) return finished;
  return missing === 0 || pendingCount(row) === 0 ? missing : null;
}
const latency = n => n == null ? "N/A" : n < 1000 ? integer(n) + " ms" : (n / 1000).toFixed(2) + " s";
const purposes = { task: "Worker decisions", document: "Document review", vision: "Vision", probe: "Compatibility checks", replay: "Replay",
  onboarding: "Role onboarding", knowledge: "Knowledge answers", ingestion: "Knowledge processing", study: "Background study",
  assistant: "Personal assistant", security_review: "Pull request reviews",
  media_index: "Media indexing", media_query: "Media search",
  indexing: "Knowledge indexing", embedding: "Query embeddings", rerank: "Result reranking",
  worker_embedding: "Worker query embeddings", worker_rerank: "Worker result reranking", gateway: "External gateway" };
const shift = (day, n) => new Date(Date.parse(day) + 86400000 * n).toISOString().slice(0, 10);
const dayName = day => new Date(day).toLocaleDateString("en-US", { month: "short", day: "numeric", timeZone: "UTC" });
const rangeName = (from, to) => {
  const format = day => new Date(day).toLocaleDateString("en-US", {
    month: "short", day: "numeric", year: "numeric", timeZone: "UTC"
  });
  if (from === to) return format(from);
  return (from.slice(0, 4) === to.slice(0, 4) ? dayName(from) : format(from)) + " to " + format(to);
};

// Missing days may predate metering. Don't fill them with zero or project a partial day.
function observedPace(data, rows, total) {
  const end = data.to === data.today ? shift(data.to, -1) : data.to;
  const days = 1 + (Date.parse(end) - Date.parse(data.from)) / 86400000;
  if (days < 2 || !total.calls) return null;
  const byDay = new Map(rows.map(row => [row.key, row]));
  const complete = Array.from({length: days}, (_, i) => byDay.get(shift(data.from, i)));
  if (pendingCount(total) == null || rows.length !== byDay.size ||
      rows.some(row => pendingCount(row) == null || row.key < data.from || row.key > data.to) ||
      ["calls", "pending", "unpriced", "reported_nanos", "estimated_nanos"].some(field =>
        !Number.isSafeInteger(total[field]) || rows.reduce((sum, row) => sum + row[field], 0) !== total[field])) {
    return {reason: "Average unavailable", detail: "Refresh to check the totals"};
  }
  const missing = complete.filter(row => !row?.calls).length;
  if (missing) return {reason: "Not enough history", detail: missing === days
    ? "No earlier days with requests" : integer(missing) + (missing === 1 ? " day without records" : " days without records")};
  if (complete.some(row => row.unpriced || row.pending)) {
    return {reason: "Average unavailable", detail: "Pending or unpriced requests"};
  }
  const sum = complete.reduce((n, row) => n + spend(row), 0);
  if (!Number.isSafeInteger(sum)) return {reason: "Average unavailable", detail: "Total outside display range"};
  return {daily: cost(sum / days), days, end};
}

export function usageDesk({ api, node, byId, board, inspect, updateBudget, connect: signIn }) {
  const area = byId("usage");
  const knowledge = knowledgeDesk({ api, node, byId, signIn, inspect, desk: () => open("desk") });
  const local = localAdmin({ api, node, byId, navigate: open, rateEditor });
  const pulls = pullDesk({ api, node, byId });
  const sessions = signInDesk({ api, node, byId, permissions, disconnect: () => signIn("") });
  let generation = 0, sessionVersion = 0, scopes, view, filters, metric, recent, next, data;
  let detailView, filtersOpen, loadingAccess, savingBudget;
  const button = (text, action, cls = "secondary") => {
    const el = node("button", text, cls);
    el.type = "button";
    el.onclick = action;
    return el;
  };
  const card = (title, value, detail) => {
    const item = node("div", "", "usage-stat");
    item.append(node("span", title, "eyebrow"), node("strong", value), node("small", detail));
    return item;
  };
  const named = (rows, id) => rows.find(row => row.id === id);
  const group = name => data.series.filter(row => row.dimension === name);

  function clear() {
    generation++;
    sessionVersion++;
    loadingAccess = null;
    savingBudget = null;
    knowledge.clear();
    local.clear();
    pulls.clear();
    sessions.clear();
    scopes = data = filters = recent = next = null;
    view = "desk";
    board.clear();
    area.hidden = true;
    area.replaceChildren();
  }

  function connect(refresh = false) {
    if (loadingAccess && !refresh) return loadingAccess;
    const ticket = sessionVersion;
    const request = api("/usage/scopes").then(access => {
      if (ticket !== sessionVersion || loadingAccess !== request) return;
      scopes = access;
      board.permissions(access);
      return access;
    }).finally(() => {
      if (loadingAccess === request) loadingAccess = null;
    });
    loadingAccess = request;
    return request;
  }

  function open(key, employee) {
    generation++;
    view = key;
    data = null;
    board.show(key);
    knowledge.clear();
    local.clear();
    pulls.clear();
    sessions.clear();
    area.hidden = key !== "company" && key !== "workers";
    area.replaceChildren();
    if (board.isWork(key)) return;
    if (key === "knowledge") return knowledge.open();
    if (key === "pulls") return pulls.open();
    if (key === "local") return local.open();
    if (key === "sessions") return sessions.open();
    const worker = key === "workers" && employee;
    filters = { days: "7", team: key === "workers" ? worker?.team || scopes.teams[0].id : "",
      seat: worker?.id || "", profile: "", purpose: "", attribution: "", cost: "", missing: "", over: false, failed: false };
    metric = "spend";
    detailView = key === "workers" ? "worker" : "model";
    filtersOpen = false;
    load();
  }

  async function load(before = null, restore = "") {
    if (before && area.getAttribute("aria-busy") === "true") return;
    const ticket = ++generation;
    const query = new URLSearchParams();
    for (const field of reportScope) if (filters[field]) query.set(field, filters[field]);
    if (filters.days === "custom") {
      query.set("from", filters.from);
      query.set("to", filters.to);
    } else {
      query.set("from", shift(scopes.today, 1 - Number(filters.days)));
      query.set("to", scopes.today);
    }
    if (before) query.set("before", before);
    area.setAttribute("aria-busy", "true");
    const focused = restore || (area.contains(document.activeElement) ? document.activeElement.id : "");
    if (!data || savingBudget) {
      const loading = node("p", savingBudget ? "Saving budget..." : "Loading usage...", "notice");
      loading.setAttribute("role", "status");
      area.replaceChildren(loading);
    }
    try {
      // Escape closes the editor, not the write. Even a reopened dashboard
      // must wait for that request before reading a potentially changed limit.
      if (savingBudget) {
        await savingBudget;
        if (ticket !== generation) return;
      }
      const response = await api("/usage?" + query);
      if (ticket !== generation) return;
      if (filters.days !== "custom" && response.today !== scopes.today) {
        scopes.today = response.today;
        return load(null, restore);
      }
      if (before) {
        // A late completion can remove the cursor from a pending-only list.
        // Never append a page to totals or requests from a different ledger.
        const snapshot = report => JSON.stringify([report.from, report.to, report.series,
          report.coverage, report.failure_costs]);
        if (snapshot(response) !== snapshot(data)) {
          await refreshRequests();
          return;
        }
        recent.push(...response.recent);
        next = response.next_before;
        const target = byId("usage-requests");
        if (!target) return;
        target.replaceWith(requests());
        if (document.activeElement === document.body) {
          byId("usage-requests").querySelectorAll("tbody tr")[recent.length - response.recent.length]?.focus();
        }
        return;
      }
      data = response;
      for (const worker of data.workers) {
        const owner = board.owner(worker.id);
        if (owner?.label && owner.name === worker.name) worker.name = owner.label;
      }
      scopes.today = data.today;
      next = data.next_before;
      recent = data.recent;
      // Someone can move to a different control while the report is loading.
      // Restore their latest position, not the picker that started the read.
      const current = area.contains(document.activeElement) && document.activeElement.id;
      render();
      if ((current || focused) && document.activeElement === document.body) {
        (byId(current || focused) || byId("usage-refresh")).focus();
      }
      return true;
    } catch (error) {
      if (ticket !== generation) return;
      data = recent = next = null;
      const notice = node("p", error.message, "notice error");
      notice.id = "usage-error";
      notice.setAttribute("role", "alert");
      if (error.status === 403) {
        const back = button("Back to tasks", () => {
          open("desk");
          const heading = byId("inbox-heading");
          heading.tabIndex = -1;
          heading.focus();
        }, "");
        notice.textContent = "You no longer have access to this usage report.";
        back.setAttribute("aria-describedby", notice.id);
        area.replaceChildren(node("h1", view === "company" ? "Company usage" : "Worker usage"), notice, back);
        if (document.activeElement === document.body) back.focus();
        await connect(true).catch(() => {});
        return;
      }
      // Reload the same scope from the first page. Never splice old request
      // rows into a new report after a failed read or a permissions change.
      const retry = button("Try again", () => load(null, focused || "usage-refresh"), "");
      retry.setAttribute("aria-describedby", notice.id);
      const actions = node("div", "", "usage-actions");
      actions.append(retry, button("Reset filters", () => open(view)));
      area.replaceChildren(node("h1", view === "company" ? "Company usage" : "Worker usage"), notice, actions);
      if (document.activeElement === document.body) retry.focus();
    } finally { if (ticket === generation) area.removeAttribute("aria-busy"); }
  }

  function filterReport(destination = "") {
    // Never put the previous totals or budget under a newly selected name.
    const focused = document.activeElement.id;
    const status = node("p", "Loading usage...", "notice");
    status.tabIndex = -1;
    status.setAttribute("role", "status");
    area.replaceChildren(reportHead(true), status);
    (byId(focused) || status).focus();
    load(null, destination || focused || "usage-refresh");
  }

  function selectEmployee(seat) {
    filters.seat = seat;
    if (seat && filters.attribution === "shared") filters.attribution = "";
  }

  function change(field, value) {
    if (field === "seat") selectEmployee(value);
    else filters[field] = value;
    if (["missing","over","failed"].includes(field) && value) detailView = "requests";
    if (field === "team") {
      filters.profile = filters.seat = filters.attribution = "";
    }
    if (field === "attribution" && value === "shared") filters.seat = "";
    if (field === "days" && value === "custom") {
      filters.from = data.from;
      filters.to = data.to;
      if (area.getAttribute("aria-busy") === "true") filterReport();
      else render();
      byId("usage-from").focus();
      return;
    }
    filterReport();
  }

  function controls() {
    const sameTeam = data.team === (filters.team || null);
    const tools = node("div", "", "usage-controls");
    const primary = node("div", "", "usage-primary");
    const period = node("div", "", "usage-period");
    const box = node("div", "", "usage-filters");
    const select = (field, label, list, parent = box) => {
      const name = node("label"), picker = node("select");
      picker.id = "usage-" + field;
      for (const [value, caption] of list) picker.add(new Option(caption, value));
      picker.value = filters[field];
      if (field === "seat" || field === "profile") picker.disabled = !sameTeam;
      picker.onchange = () => change(field, picker.value);
      name.append(node("span", label), picker);
      parent.append(name);
    };
    if (view === "workers") {
      select("team", "Team", scopes.teams.map(t => [t.id, t.label]), primary);
      select("seat", "AI employee", [["", "All team usage"], ...(sameTeam ? data.workers : []).map(w => [w.id, w.name])], primary);
    }
    select("profile", "Model profile", [["", "All models"], ...(sameTeam ? data.profiles : []).map(p => [p.id, p.label])]);
    const types = Object.entries(purposes).filter(([key]) => view === "company" || !["probe","replay","gateway"].includes(key));
    select("purpose", "Purpose", [["", "All calls"], ...types]);
    select("attribution", "Charged to", [["", "All usage"], ["worker", "AI employees"], ["shared", "Shared services"]]);
    select("cost", "Cost source", [["", "All sources"], ["reported", "Reported"],
      ["estimate", "Estimated"], ["unknown", "No price (incl. pending)"], ["free", "Free profile"]]);
    select("days", "Period", [["1", "Today"], ["7", "Last 7 days"], ["30", "Last 30 days"], ["90", "Last 90 days"], ["custom", "Custom dates"]], period);
    const chosen = ["profile", "purpose", "attribution", "cost"].filter(key => filters[key]);
    const toggle = button(chosen.length ? "Filters (" + chosen.length + ")" : "Filters", () => {
      filtersOpen = !filtersOpen;
      box.hidden = !filtersOpen;
      toggle.setAttribute("aria-expanded", String(filtersOpen));
    });
    box.id = "usage-filters";
    box.hidden = !filtersOpen;
    toggle.id = "usage-toggle";
    toggle.setAttribute("aria-expanded", String(filtersOpen));
    toggle.setAttribute("aria-controls", box.id);
    const reload = button("Refresh", () => load());
    reload.id = "usage-refresh";
    period.append(toggle, reload);
    primary.append(period);
    tools.append(primary);
    if (chosen.length) {
      const tags = node("div", "", "usage-applied");
      for (const key of chosen) {
        const value = box.querySelector("#usage-" + key).selectedOptions[0]?.textContent;
        const clear = button(value + " ×", () => {
          byId("usage-toggle").focus();
          change(key, "");
        }, "quiet");
        clear.setAttribute("aria-label", "Remove filter: " + value);
        tags.append(clear);
      }
      tools.append(tags);
    }
    if (filters.days === "custom") {
      const form = node("form", "", "usage-dates");
      for (const key of ["from", "to"]) {
        const field = node("label", key === "from" ? "From" : "Through");
        const input = node("input");
        Object.assign(input, { name: key, type: "date", id: "usage-" + key, max: scopes.today, value: filters[key], required: true });
        input.onchange = () => form.elements.to.setCustomValidity("");
        field.append(input);
        form.append(field);
      }
      const apply = node("button", "Apply dates");
      apply.id = "usage-apply";
      form.append(apply);
      form.onsubmit = event => {
        event.preventDefault();
        const { from, to } = form.elements;
        if (from.value > to.value || Date.parse(to.value) - Date.parse(from.value) > 89 * 86400000) {
          to.setCustomValidity("Select a period of 1 to 90 days.");
          return to.reportValidity();
        }
        filters.from = from.value;
        filters.to = to.value;
        filterReport();
      };
      tools.append(form);
    }
    tools.append(box);
    return tools;
  }

  function fact(label, value, cls = "") {
    const row = node("div", "", "usage-fact " + cls);
    row.append(node("span", label), node("b", value));
    return row;
  }

  function budgetPanel() {
    const box = node("section", "", "usage-budget");
    const selected = named(data.workers, filters.seat);
    box.setAttribute("aria-label", selected ? "Today's budget for " + selected.name : "Today's budget");
    const heading = node("div", "", "usage-row");
    heading.append(node("h2", "Today's budget"), node("small", dayName(data.today) + " UTC"));
    box.append(heading);
    if (!data.budget && !selected) {
      const active = data.workers.filter(w => w.daily_ceiling != null);
      const near = active.filter(w => w.daily_ceiling > 0 && w.reserved_today >= .8 * w.daily_ceiling);
      const reserved = data.workers.reduce((n, w) => n + w.reserved_today, 0);
      const missing = data.workers.length - active.length;
      box.append(node("strong", budget(reserved), "usage-amount"), node("small", "Reserved by team members"),
        fact("With a daily limit", integer(active.length) + " of " + integer(data.workers.length)),
        fact("At 80% or more", integer(near.length), near.length ? "warm" : ""),
        fact("No limit set", integer(missing), missing ? "warm" : ""));
      if (near.length) {
        const high = near.sort((a,b) => b.reserved_today / b.daily_ceiling - a.reserved_today / a.daily_ceiling)[0];
        const link = button("View " + high.name, () => checkBudget(high.id), "quiet");
        box.append(link);
      }
      return box;
    }
    const cap = (data.budget || selected).daily_ceiling;
    const used = selected ? selected.reserved_today : data.budget.task_reservations + data.budget.probe_reservations + data.budget.processing_reservations;
    const left = cap == null ? null : Math.max(0, cap - used);
    box.append(node("strong", budget(left), "usage-amount"),
      node("small", cap == null ? "Daily limit" : selected ? "Regular budget left" : "Company budget left"));
    if (cap > 0) {
      const bar = node("progress");
      bar.setAttribute("aria-label", "Today's reservation share");
      bar.max = cap;
      bar.value = Math.min(used, cap);
      box.append(bar);
    }
    box.append(fact("Reserved", budget(used)), fact(selected ? "Regular daily limit" : "Daily limit", budget(cap)));
    if (cap != null && used > cap) {
      box.append(fact(selected ? "Above regular limit" : "Above current limit", budget(used - cap), "warm"));
    }
    if (selected?.priority_reserve) {
      box.append(fact("Priority " + selected.reserve_priority + "+ reserve", budget(selected.priority_reserve)));
    }
    const details = node("details", "", "usage-info");
    details.append(node("summary", "How limits work"), node("small",
      "Reservations use each call's maximum cost, including failed calls. Daily limits reset at midnight UTC and ignore chart filters."));
    if (selected) {
      details.append(node("small", "Priority work can use the extra reserve. All requests still need room in the company budget."));
    } else {
      details.append(fact("Tasks", budget(data.budget.task_reservations)),
        fact("Model checks", budget(data.budget.probe_reservations)),
        fact("Other processing", budget(data.budget.processing_reservations)));
    }
    box.append(details);
    if (selected && scopes.admin) {
      box.append(seatEditor(selected, cap == null ? "Set daily budget" : "Edit daily budget"));
    } else if (data.budget && scopes.admin) {
      box.append(button("Edit company limit", () => {
        editor("Company daily limit", "This limit covers workers, model checks, knowledge and onboarding. A lower limit can hold new work immediately.",
          [["ceiling", "Daily limit (USD)", cap == null ? null : cap / 1e6, .000001, 1000000]],
          async fields => {
            await api("/budget", { method: "PUT", body: JSON.stringify({
              expected: cap, value: Math.round(Number(fields.ceiling) * 1e6)
            }) });
            await updateBudget();
          }, {budgetSeat:""});
      }));
    }
    return box;
  }

  function tabular(headers, rows, title) {
    const frame = node("div", "", "usage-table");
    const table = node("table"), head = node("thead"), line = node("tr"), body = node("tbody");
    table.setAttribute("aria-label", title);
    for (const caption of headers) {
      const th = node("th", caption);
      th.scope = "col";
      line.append(th);
    }
    for (const values of rows) {
      const tr = node("tr");
      tr.tabIndex = -1;
      values.forEach((value, index) => {
        const cell = node("td");
        cell.dataset.label = headers[index];
        cell.append(value);
        tr.append(cell);
      });
      body.append(tr);
    }
    head.append(line);
    table.append(head, body);
    frame.append(table);
    return frame;
  }

  function ranking(dimension) {
    const people = dimension === "worker";
    const mayEdit = people ? scopes.admin : scopes.manage_rates;
    const title = people ? "AI employees" : "Model profiles";
    const section = node("section", "", "usage-ranking"), top = node("div", "", "usage-row");
    section.append(top);
    const records = new Map(group(dimension).map(row => [row.key, row]));
    const list = people ? (filters.attribution === "shared" ? [] : data.workers) : data.profiles;
    const shared = people && group("attribution").find(row => row.key === "shared");
    const key = people ? "seat" : "profile";
    const filtered = list.filter(item => !filters[key] || item.id === filters[key]);
    const sort = node("select");
    sort.setAttribute("aria-label", "Rank " + title.toLowerCase() + " by");
    for (const [value, name] of [["spend","Spend"],["tokens","Tokens"],["calls","Requests"],["failed","Failures"]]) {
      sort.add(new Option("Rank by " + name.toLowerCase(), value));
    }
    top.append(sort);
    const contents = node("div");
    section.append(contents);
    const search = node("input");
    search.type = "search";
    search.placeholder = people ? "Find worker" : "Find model";
    search.setAttribute("aria-label", search.placeholder);
    if (filtered.length > 8) top.insertBefore(search, sort);
    let count = 10;
    function display() {
      const score = id => {
        const row = records.get(id);
        return !row ? 0 : sort.value === "spend" ? spend(row) : sort.value === "tokens" ? tokens(row) : row[sort.value];
      };
      const matched = filtered.filter(item => (item.name || item.label).toLowerCase().includes(search.value.trim().toLowerCase()))
        .sort((a, b) => score(b.id) - score(a.id));
      function activityRow(item, row) {
        const label = node("div");
        if (!item) label.append(drillDown("attribution", "shared", "Shared services"),
          node("small", "No AI employee"));
        else label.append(drillDown(key, item.id, item.name || item.label),
          node("small", people ? item.role + " / " + (item.paused ? "Paused" : item.mode) : item.model + (item.enabled ? "" : " / Revoked")));
        const volume = node("div", row && !row.metered ? "Unknown" : integer(row ? tokens(row) : 0));
        const bill = node("div", row && row.calls === row.unpriced ? "Unknown" : cost(row ? spend(row) : 0));
        if (row && row.metered && row.calls > row.metered) volume.append(node("small", integer(row.calls - row.metered) + " unknown"));
        if (row) {
          const pending = pendingCount(row);
          const missing = finishedMissing(row, "spend");
          if (missing == null && row.unpriced) bill.append(node("small", integer(row.unpriced) + " without a price"));
          if (pending) bill.append(node("small", integer(pending) + " pending"));
          if (missing) bill.append(node("small", integer(missing) + " unpriced"));
        }
        const activity = [label, integer(row?.calls || 0), volume, bill,
          integer(row?.failed || 0), latency(row?.p95_ms)];
        if (people) activity.push(item ? budget(item.reserved_today) + " / " + budget(item.daily_ceiling) : "Company budget");
        if (mayEdit) activity.push(!item ? "—" : people ? seatEditor(item) : rateEditor(item));
        return activity;
      }
      const rows = matched.slice(0, count).map(item => activityRow(item, records.get(item.id)));
      // Team processing belongs in the total even if the team has no employees.
      // Keep it separate from the ranking and never offer a seat budget for it.
      if (shared && !search.value.trim()) rows.push(activityRow(null, shared));
      const headings = [people ? "Worker" : "Profile", "Requests", "Tokens", "Known spend", "Failed", "P95"];
      if (people) headings.push("Reserved / daily limit");
      if (mayEdit) headings.push("Settings");
      contents.replaceChildren(rows.length ? tabular(headings, rows, title) : node("p", "No matching " + title.toLowerCase() + "."));
      if (matched.length > count) contents.append(button("Show more " + title.toLowerCase(), () => { count += 20; display(); }));
    }
    search.oninput = sort.onchange = () => { count = 10; display(); };
    display();
    return section;
  }

  async function checkBudget(seat) {
    selectEmployee(seat);
    data = null;
    if (!await load()) return;
    if (scopes.admin && seat && named(data.workers, seat)?.daily_ceiling != null) board.budgetSaved(seat);
    const panel = area.querySelector(".usage-budget");
    if (document.activeElement === document.body) {
      panel.tabIndex = -1;
      panel.focus();
    }
  }

  function editor(title, description, fields, submit, {remove, budgetSeat, employee} = {}) {
    const dialog = node("dialog", "", "usage-dialog");
    const form = node("form"), message = node("p", "", "notice");
    dialog.setAttribute("aria-label", employee ? title + ": " + employee : title);
    message.setAttribute("role", "status");
    dialog.append(node("h2", title));
    if (employee) dialog.append(node("strong",employee,"usage-recipient"));
    dialog.append(node("p", description), form, message);
    for (const [name, label, value, step, max, min] of fields) {
      const caption = node("label", label), input = node("input");
      Object.assign(input, { name, type: "number", required: true, min: min ?? 0, max, step, value: value ?? "" });
      caption.append(input);
      form.append(caption);
    }
    const actions = node("div", "", "usage-actions"), save = node("button", "Save");
    const budget = budgetSeat !== undefined;
    let committing = false, needsRead = false;
    function dismiss() {
      dialog.close();
      if (budget && (committing || needsRead)) checkBudget(budgetSeat);
    }
    const cancel = button("Cancel", dismiss);
    dialog.oncancel = event => { event.preventDefault(); dismiss(); };
    actions.append(save, cancel);
    if (remove) actions.append(button("Clear rates", () => commit(remove)));
    form.append(actions);
    dialog.onclose = () => dialog.remove();
    async function commit(action) {
      if (committing || needsRead || !dialog.open) return;
      committing = true;
      const values = Object.fromEntries(new FormData(form));
      for (const control of form.elements) {
        if (budget && (control === save || control === cancel)) continue;
        control.disabled = true;
      }
      if (budget) {
        save.setAttribute("aria-disabled", "true");
        save.textContent = "Saving...";
        save.focus();
        cancel.textContent = "Close";
        message.classList.remove("error");
        message.textContent = "Saving budget. You can close this window.";
      }
      try {
        const operation = action(values);
        if (budget) {
          const settled = operation.catch(() => {}).finally(() => {
            if (savingBudget === settled) savingBudget = null;
          });
          savingBudget = settled;
        }
        await operation;
        if (!dialog.isConnected || !dialog.open) return;
        dialog.close();
        if (budget) await checkBudget(budgetSeat);
        else if (view !== "local") await load();
      } catch (error) {
        if (!dialog.isConnected || !dialog.open) return;
        message.classList.add("error");
        if (budget && (error.status === 409 || !error.status ||
            error.status === 408 || error.status >= 500)) {
          needsRead = true;
          message.textContent = error.status === 409
            ? "The budget changed. Your edit was not saved."
            : "We could not confirm the save. Check the current budget before editing again.";
          const check = button("Check current budget", dismiss, "");
          cancel.disabled = false;
          cancel.textContent = "Close";
          actions.replaceChildren(check, cancel);
          form.insertBefore(message, actions);
          check.focus();
          return;
        }
        message.textContent = error.message;
        for (const control of form.elements) control.disabled = false;
        save.removeAttribute("aria-disabled");
        save.textContent = "Save";
        cancel.textContent = "Cancel";
      } finally { committing = false; }
    }
    form.onsubmit = event => { event.preventDefault(); commit(submit); };
    (view === "local" ? byId("local-admin") : area).append(dialog);
    dialog.showModal();
  }

  function rateEditor(item) {
    if (!item.enabled || item.max_call_micros === 0) return item.enabled ? "Free profile" : "Revoked";
    return button("Rates", async event => {
      const target = event.currentTarget;
      const path = "/models/" + item.id + "/rates";
      target.disabled = true;
      try {
        const { id, rates } = await api(path);
        if (!target.isConnected) return;
        const save = nextRates => api(path, { method: "PUT", body: JSON.stringify({ expected_revision: id, rates: nextRates }) });
        const prices = [["input_nanos", "Input"], ["cached_input_nanos", "Cached input"], ["output_nanos", "Output"]];
        editor(item.label + " rates", "USD per million tokens. Used for future estimates when a gateway charge is unavailable. The per-call ceiling stays at " + budget(item.max_call_micros) + ".",
          prices.map(([key, label]) => [key, label, rates ? rates[key] / 1000 : null, .001, 10000]),
          entries => save(Object.fromEntries(prices.map(([key]) => [key, Math.round(Number(entries[key]) * 1000)]))),
          {remove:rates ? () => save(null) : null});
      } catch (error) { if (target.isConnected) target.replaceWith(node("span", error.message, "error")); }
      finally { target.disabled = false; }
    });
  }

  function seatEditor(item, label = "Budget") {
    return button(label, () => {
      editor("Daily budget", "Resets at midnight UTC. Priority work can use the extra reserve within the company limit.",
        [["ceiling", "Daily limit (USD)", item.daily_ceiling == null ? null : item.daily_ceiling / 1e6, .000001, 1000000],
          ["reserve", "Priority reserve (USD)", (item.priority_reserve || 0) / 1e6, .000001, 1000000],
          ["priority", "Minimum priority", item.reserve_priority || 90, 1, 100, 1]],
        async fields => {
          const ticket = sessionVersion;
          await api("/seats/" + item.id + "/budget", { method: "PUT", body: JSON.stringify({
            expected: item.daily_ceiling == null ? null : { daily_ceiling: item.daily_ceiling,
              priority_reserve: item.priority_reserve, reserve_priority: item.reserve_priority },
            value: { daily_ceiling: Math.round(Number(fields.ceiling) * 1e6),
              priority_reserve: Math.round(Number(fields.reserve) * 1e6), reserve_priority: Number(fields.priority) }
          }) });
          if (ticket === sessionVersion) board.budgetSaved(item.id);
        }, {budgetSeat:item.id, employee:item.name});
    });
  }

  async function refreshRequests() {
    if (!await load(null, "usage-by-requests")) return;
    const panel = byId("usage-requests");
    if (!panel) return;
    const changed = node("p", "Usage changed. The totals and latest requests have been refreshed.", "notice");
    changed.setAttribute("role", "status");
    changed.tabIndex = -1;
    panel.prepend(changed);
    changed.focus();
  }

  async function chargeDetails(id, trigger, selected = null) {
    if (!trigger.isConnected || area.getAttribute("aria-busy") === "true") return;
    const row = selected || recent.find(item => item.id === id);
    const ticket = generation;
    const dialog = node("dialog", "", "usage-dialog charge-dialog");
    const current = () => ticket === generation && dialog.isConnected && dialog.open;
    const body = node("div"), close = button("Close", () => dialog.close());
    const header = node("div","","usage-row");
    header.append(node("h2","Request cost"),close);
    dialog.setAttribute("aria-label","Request cost");
    const details = node("div", "", "charge-content");
    details.tabIndex = 0;
    details.setAttribute("role", "region");
    details.setAttribute("aria-label", "Cost breakdown");
    body.setAttribute("role","status");
    body.textContent = "Checking this request...";
    details.append(body);
    dialog.append(header,details);
    let changed = false;
    dialog.onclose = () => {
      dialog.remove();
      if (generation !== ticket) return;
      if (changed) refreshRequests();
      // The close event may run after the user has already moved on.
      else if (trigger.isConnected && document.activeElement === document.body) trigger.focus();
    };
    area.append(dialog);
    dialog.showModal();
    const query = new URLSearchParams({ request:id, from:data.from, to:data.to });
    // A row may have finished since the list loaded. A typed ID, however,
    // must match the complete current selection, including status and price.
    for (const key of selected ? requestScope : reportScope) {
      if (filters[key]) query.set(key,filters[key]);
    }
    let detail;
    try {
      detail = await api("/usage?" + query);
      if (!current()) return;
      const call = detail.request;
      if (detail.team !== data.team || call?.id !== id || !(detail.day >= data.from && detail.day <= data.to) ||
          (!data.team && (call.seat_id || call.task_id)) ||
          (row && (call.profile_id !== row.profile_id || call.seat_id !== row.seat_id || call.task_id !== row.task_id)) ||
          (filters.profile && call.profile_id !== filters.profile) || (filters.seat && call.seat_id !== filters.seat) ||
          (filters.purpose && call.purpose !== filters.purpose)) throw new Error();
    } catch (error) {
      if (!current()) return;
      if (!selected && error.status === 404) {
        body.textContent = "No matching request. Check the usage ID, dates and filters for this report.";
      } else if ([401,403,404].includes(error.status)) {
        dialog.close();
        data = recent = next = null;
        await load();
      } else body.textContent = "This request could not be verified. Close and try again.";
      return;
    }
    const {request:call,dispatch_rates:card} = detail;
    // Counts or a price may arrive before completion, independently.
    changed = !!row && ["status","cost_nanos","cost_source","input_tokens","output_tokens","cached_tokens",
      "reasoning_tokens","latency_ms"].some(key => call[key] !== row[key]);
    const people = view === "workers";
    const profile = named(data.profiles,call.profile_id);
    const worker = people && named(data.workers,call.seat_id);
    const stamp = value => new Date(value).toISOString().slice(0,19).replace("T"," ") + " UTC";
    const list = node("dl");
    const fact = (label,value) => list.append(node("dt",label),node("dd",value));
    const source = {reported:"Reported",estimate:"Estimated",free:"Free profile"}[call.cost_source];
    const pending = call.status === "pending";
    const price = node("div","","charge-price");
    price.append(node("strong",callPrice(call)),
      node("span",source || (pending ? "Pending" : "Unpriced")));
    body.replaceChildren(price,list);
    fact("Status", callStatus(call.status));
    fact("Usage ID",call.id);
    if (worker) fact("Charged to",worker.name);
    else if (people && !call.seat_id) fact("Charged to","Shared services");
    fact("Model",profile?.label || "Model profile");
    fact("Started",stamp(call.started_at));
    if (detail.finished_at) fact("Finished",stamp(detail.finished_at));
    fact("Reserved",reserved(call.reserved_micros));
    if (detail.finished_at && detail.day !== stamp(detail.finished_at).slice(0,10)) {
      body.append(node("p","Counted on " + detail.day + ", the UTC day this request started."));
    }
    const explanation = pending && call.cost_nanos != null
      ? "This price is included in known spend. The request has not finished. The reservation is not a charge."
      : pending ? "The reservation is not a charge. This request has no completion record yet."
      : call.cost_nanos == null ? "No final price was available. This request is excluded from known spend."
      : call.cost_source === "reported" ? "This amount came from the provider or gateway. It has not been matched to an invoice."
      : call.cost_source === "free" ? "The profile was free and no charge was reported."
      : "This estimate uses the prices in effect when the request started.";
    body.append(node("p",explanation));
    if (call.input_tokens != null) {
      const lines = node("div","","charge-lines");
      lines.append(node("h3",card ? "Estimate breakdown" : "Token breakdown"));
      let total = 0n;
      for (const [label,count,key] of [
        [call.cached_tokens == null ? "Input" : "Regular input",call.input_tokens - (call.cached_tokens ?? 0),"input_nanos"],
        ["Cached input",call.cached_tokens,"cached_input_nanos"],
        ["Output",call.output_tokens,"output_nanos"]
      ]) {
        const line = node("div"), description = node("span",label);
        if (card && count != null) {
          const rate = BigInt(card.rates[key]), amount = BigInt(count) * rate;
          total += amount;
          description.append(node("small",integer(count) + " at " + exactCost(rate * 1000000n) + " per million"));
          line.append(description,node("strong",exactCost(amount)));
        } else line.append(description,node("strong",count == null ? "Unknown" : integer(count)));
        lines.append(line);
      }
      body.append(lines);
      if (card && total !== BigInt(call.cost_nanos)) {
        body.append(node("p","The saved rates and tokens do not match the recorded estimate.","notice error"));
      }
      if (call.cached_tokens == null && call.cost_source === "estimate") {
        body.append(node("small","Cache use was not reported. All input was priced at the regular rate."));
      }
      if (call.reasoning_tokens != null) body.append(node("small",integer(call.reasoning_tokens) + " reasoning tokens included in output."));
    } else if (!pending) body.append(node("small","Token counts were not reported."));
    if (changed) body.append(node("p","This request changed. Closing refreshes the report.","notice"));
  }

  function findRequest() {
    const finder = node("details", "", "usage-find"), form = node("form");
    const label = node("label", "Usage ID"), input = node("input"), submit = node("button", "Find request", "secondary");
    input.autocomplete = "off";
    input.spellcheck = false;
    input.required = true;
    input.placeholder = "Paste an OpenEmployee usage ID";
    input.oninput = () => input.setCustomValidity("");
    submit.setAttribute("aria-haspopup", "dialog");
    label.append(input);
    form.append(label, submit);
    finder.append(node("summary", "Find by usage ID"), form);
    form.onsubmit = event => {
      event.preventDefault();
      const id = input.value.trim().toLowerCase();
      if (!/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(id)) {
        input.setCustomValidity("Enter a complete OpenEmployee usage ID.");
        input.reportValidity();
        return;
      }
      chargeDetails(id, input);
    };
    return finder;
  }

  function requests() {
    const section = node("section", "", "usage-ranking");
    section.id = "usage-requests";
    section.append(findRequest());
    if (filters.purpose) {
      const scope = node("div", "", "usage-request-scope");
      const purpose = filters.purpose;
      scope.append(node("b", purposes[purpose]), button("Clear purpose", () => {
        filters.purpose = "";
        filterReport("usage-driver-" + purpose);
      }, "usage-link"));
      section.append(scope);
    }
    if (!recent.length) {
      section.append(node("p", "No requests match these filters."));
      return section;
    }
    const people = view === "workers";
    const rows = recent.map(row => {
      const profile = named(data.profiles, row.profile_id);
      const title = node("div");
      title.append(node("strong", profile?.label || "Model profile"), node("small", purposes[row.purpose] || "Other"));
      const time = new Date(row.started_at).toISOString().slice(5, 19).replace("T", " ");
      const charge = callPrice(row);
      const costCell = node("div");
      const inspectCharge = button(charge,event => chargeDetails(row.id,event.currentTarget,row),"usage-link charge-link");
      inspectCharge.setAttribute("aria-label","Review cost: " + charge + " for " + (profile?.label || "model") + " at " + time + " UTC");
      costCell.append(inspectCharge);
      if (row.cost_source) costCell.append(node("small", { reported: "Reported", estimate: "Estimated", free: "Free profile" }[row.cost_source]));
      costCell.append(node("small", budget(row.reserved_micros) + " reserved"));
      if (row.excess_nanos > 0) costCell.append(node("strong", cost(row.excess_nanos) + " over", "usage-excess"));
      const state = node("span",callStatus(row.status),row.status === "success" ? "badge" : "badge issue");
      const volume = node("div", row.input_tokens == null ? "Unknown" : integer(row.input_tokens) + " / " + integer(row.output_tokens));
      if (row.cached_tokens) volume.append(node("small", integer(row.cached_tokens) + " cached"));
      if (row.reasoning_tokens) volume.append(node("small", integer(row.reasoning_tokens) + " reasoning"));
      const items = [title, time, state, volume,
        costCell, latency(row.latency_ms)];
      if (people) {
        const name = named(data.workers, row.seat_id)?.name;
        items.push(row.task_id ? button(name || "Open task", () => {
          open("desk");
          inspect(row.task_id);
        }, "usage-link") : name || (row.seat_id ? "AI employee" : "Shared services"));
      }
      return items;
    });
    const headings = ["Profile", "Time / UTC", "Status", "Input / output", "Cost", "Latency"];
    if (people) headings.push("Task by worker");
    const more = button("Load older requests", event => {
      if (area.getAttribute("aria-busy") === "true") return;
      event.currentTarget.disabled = true;
      load(next);
    });
    if (next) section.append(button("Skip to older requests", () => more.focus(), "secondary usage-skip"));
    section.append(tabular(headings, rows, "Recent model requests"));
    if (next) section.append(more);
    section.append(button("Back to usage breakdown", () => byId("usage-by-requests").focus(), "secondary usage-skip"));
    return section;
  }

  function drillDown(field, value, text) {
    const selected = filters[field] === value;
    const link = button(text, () => change(field, selected ? "" : value), "usage-link");
    link.id = "usage-filter-" + field + "-" + value;
    link.setAttribute("aria-pressed", String(selected));
    link.title = selected ? "Clear this filter" : "Filter usage by this row";
    return link;
  }

  function purposesTable() {
    const section = node("section", "", "usage-ranking");
    const records = group("purpose").sort((a,b) => spend(b) - spend(a) || b.calls - a.calls);
    if (!records.length) {
      section.append(node("p", "No requests match these filters."));
      return section;
    }
    const rows = records.map(row => {
      const name = purposes[row.key];
      const label = name ? drillDown("purpose", row.key, name) : "Other";
      const pending = pendingCount(row);
      const unpriced = finishedMissing(row, "spend");
      return [label, integer(row.calls), row.reported_calls ? cost(row.reported_nanos) : "—",
        row.estimated_calls ? cost(row.estimated_nanos) : "—", pending == null ? "Unknown" : integer(pending),
        unpriced == null ? "Unknown" : integer(unpriced),
        row.unpriced === row.calls ? "Unknown" : cost(spend(row)), integer(row.failed)];
    });
    section.append(tabular(["Purpose", "Requests", "Reported", "Estimated", "Pending", "Unpriced", "Known spend", "Failed"],
      rows, "Usage by purpose"));
    return section;
  }

  function breakdown() {
    const box = node("section", "", "usage-breakdown");
    const tabs = node("div", "", "usage-tabs");
    const panel = node("div");
    panel.id = "usage-breakdown";
    tabs.setAttribute("role", "group");
    tabs.setAttribute("aria-label", "Usage breakdown");
    const choices = [["model", "Models"], ["purpose", "Purpose"], ["requests", "Recent requests"]];
    if (view === "workers") choices.unshift(["worker", "Employees"]);
    function select(key) {
      detailView = key;
      for (const tab of tabs.children) tab.setAttribute("aria-pressed", String(tab.id === "usage-by-" + key));
      panel.replaceChildren(key === "requests" ? requests() : key === "purpose" ? purposesTable() : ranking(key));
    }
    for (const [key, name] of choices) {
      const tab = button(name, () => select(key), "quiet");
      tab.id = "usage-by-" + key;
      tab.setAttribute("aria-controls", panel.id);
      tabs.append(tab);
    }
    select(detailView);
    box.append(tabs, panel);
    return box;
  }

  function drivers(total) {
    const rows = group("purpose");
    const sum = spend(total);
    // Only compare shares when the whole period reconciles. The current
    // request page can be incomplete and older servers may omit buckets.
    if (filters.purpose || !Number.isSafeInteger(sum) || sum <= 0 ||
        new Set(rows.map(row => row.key)).size !== rows.length ||
        rows.some(row => !Object.hasOwn(purposes, row.key)) ||
        ["calls", "unpriced", "reported_nanos", "estimated_nanos"].some(field =>
          rows.some(row => !Number.isSafeInteger(row[field]) || row[field] < 0) ||
          rows.reduce((n, row) => n + row[field], 0) !== total[field])) return null;

    const box = node("section", "", "usage-drivers");
    box.setAttribute("aria-label", "Known spend by purpose");
    const heading = node("div", "", "usage-row");
    heading.append(node("h2", "Known spend by purpose"), button("All purposes", () => {
      const tab = byId("usage-by-purpose");
      tab.click();
      tab.focus();
    }, "usage-link"));
    box.append(heading);
    for (const row of rows.sort((a,b) => spend(b) - spend(a)).slice(0, 3)) {
      const amount = spend(row);
      if (!amount) break;
      const percent = 100 * amount / sum;
      const share = percent < 1 ? "<1%" : percent > 99 && amount < sum ? ">99%" : Math.round(percent) + "%";
      const name = purposes[row.key];
      const item = button("", () => {
        filters.purpose = row.key;
        detailView = "requests";
        filterReport("usage-by-requests");
      }, "usage-driver");
      item.id = "usage-driver-" + row.key;
      item.setAttribute("aria-label", "View " + name + " requests: " + exactCost(amount) + ", " + share + " of known spend");
      const track = node("span", "", "usage-track");
      const fill = node("span");
      fill.style.width = percent + "%";
      track.append(fill);
      item.append(node("span", name), track, node("span", share), node("b", cost(amount)));
      box.append(item);
    }
    return box;
  }

  function missingUsage(total) {
    const coverage = data.coverage;
    if (!coverage) return null;
    const rows = [
      ["pending", "Pending", pendingCount(total), coverage.pending_reserved_micros],
      ["price", "No price", coverage.finished_unpriced, coverage.unpriced_reserved_micros],
      ["tokens", "No token count", coverage.finished_unmetered, null]
    ];
    if (!filters.missing && !rows.some(([, , count]) => count)) return null;
    const section = node("section","","usage-gaps");
    section.setAttribute("aria-label","Missing usage");
    section.append(node("b",filters.missing ? "Showing" : "Review missing usage"));
    for (const [key,label,count,allowance] of rows) {
      const chosen = filters.missing === key;
      if (filters.missing ? !chosen : !count) continue;
      const caption = label + " (" + (count == null ? "unknown" : integer(count)) + ")";
      const subtotal = allowance == null ? "" : reserved(allowance) + " reserved";
      const action = button("", () => change("missing", chosen ? "" : key),"usage-link");
      action.id = "usage-missing-" + key;
      action.setAttribute("aria-pressed",String(chosen));
      action.append(node("span",caption));
      if (subtotal) action.append(node("small",subtotal));
      if (chosen) action.append(node("span","Clear filter"));
      section.append(action);
    }
    return section;
  }

  function failureSummary(row) {
    const section = node("section", "", "usage-failures");
    section.setAttribute("aria-label", "Failed request costs");
    const detail = node("div");
    detail.id = "usage-failure-detail";
    const count = row?.calls || 0;
    detail.append(node("b", !count ? "No failed requests" : filters.failed ? "Cost breakdown"
      : integer(count) + (count === 1 ? " failed request" : " failed requests")));
    if (row?.reported_calls) detail.append(node("span", exactCost(row.reported_nanos) + " reported"));
    if (row?.estimated_calls) detail.append(node("span", exactCost(row.estimated_nanos) + " estimated"));
    if (row?.free_calls) detail.append(node("span", integer(row.free_calls) + " free"));
    if (row?.unpriced) detail.append(node("span", integer(row.unpriced) + " unpriced", "usage-unpriced"));
    const toggle = button(filters.failed ? "Clear failure filter" : "Review failures",
      () => change("failed", !filters.failed), "usage-link");
    toggle.id = "usage-failed";
    toggle.setAttribute("aria-describedby", detail.id);
    section.append(detail, toggle);
    return section;
  }

  function reportHead(loading = false) {
    const head = node("div", "", "usage-head"), heading = node("div");
    heading.append(node("h1", view === "company" ? "Company usage" : "Worker usage"));
    if (view === "workers") {
      const team = named(scopes.teams, filters.team)?.label;
      const worker = named(data.workers, filters.seat)?.name;
      heading.append(node("small", [team, worker].filter(Boolean).join(" / "), "usage-scope"));
    }
    if (!loading) {
      const date = rangeName(data.from, data.to);
      heading.append(node("small", date + " · UTC · USD"));
      const download = button("Export usage", () => {
        if (area.getAttribute("aria-busy") === "true") return;
        const ticket = generation;
        const selection = {from:data.from, to:data.to};
        for (const field of reportScope) selection[field] = filters[field] === "" ? null : filters[field];
        const labels = [data.team ? named(scopes.teams, data.team)?.label : "Company"];
        for (const field of ["seat","profile","purpose","attribution","cost"]) {
          if (filters[field]) labels.push(byId("usage-" + field)?.selectedOptions[0]?.textContent);
        }
        if (filters.missing) labels.push({price:"No price", tokens:"No token count", pending:"Pending"}[filters.missing]);
        if (filters.failed) labels.push("Failures only");
        if (filters.over) labels.push("Above reservation");
        exportUsage({
          api, area, node, button, exactCost, data, date, trigger: download,
          filters: selection, scope: labels.filter(Boolean).join(" / "),
          current: () => generation === ticket, refresh: () => load(null, "usage-export"),
          denied: () => { data = recent = next = null; load(); },
        });
      }, "usage-link");
      download.id = "usage-export";
      download.setAttribute("aria-haspopup", "dialog");
      heading.append(download);
      if (data.profiles.length) {
        const compare = button("Compare statement", () => {
          if (area.getAttribute("aria-busy") === "true") return;
          const ticket = generation;
          compareStatement({
            api, area, node, button, exactCost, date, shift, trigger: compare,
            data, filters, scope: data.team ? named(scopes.teams, data.team)?.label : "Company",
            current: () => generation === ticket,
            denied: () => { data = recent = next = null; load(); },
          });
        }, "usage-link");
        compare.id = "usage-compare";
        compare.setAttribute("aria-haspopup", "dialog");
        heading.append(compare);
      }
      if (view === "company" && scopes.admin) {
        const apps = button("Gateway apps", () => {
          if (area.getAttribute("aria-busy") === "true") return;
          gatewayActivity({api, node, button, parent:area, trigger:apps, from:data.from, to:data.to});
        }, "usage-link");
        apps.id = "usage-gateway";
        apps.setAttribute("aria-haspopup", "dialog");
        heading.append(apps);
      }
    }
    head.append(heading, controls());
    return head;
  }

  function render() {
    const head = reportHead();
    const total = group("total")[0];
    const stats = node("div", "", "usage-stats");
    const hasPrice = total.calls > total.unpriced;
    const measured = total.metered > 0;
    const pending = pendingCount(total);
    const price = [total.reported_calls ? cost(total.reported_nanos) + " reported" : "",
      total.estimated_calls ? cost(total.estimated_nanos) + " estimated" : ""].filter(Boolean).join(" · ") || "Free profile";
    const coverage = integer(total.calls - total.unpriced) + " of " + integer(total.calls) + " priced";
    const counts = integer(total.input_tokens) + " in · " + integer(total.output_tokens) + " out";
    stats.append(
      card("Known spend", hasPrice ? cost(spend(total)) : total.calls ? "Unknown" : "$0.00",
        hasPrice ? (filters.failed ? coverage : price) : total.calls ? "No prices available" : "No requests"),
      card("Measured tokens", measured || !total.calls ? integer(tokens(total)) : "Unknown",
        measured ? counts : "No counts reported"),
      card("Requests", integer(total.calls), filters.failed ? "Failures only"
        : integer(total.failed) + " failed · " + (pending == null ? "Pending unknown" : integer(pending) + " pending")),
      card("Response time", latency(total.p95_ms), "95th percentile")
    );
    if (hasPrice && total.unpriced && !filters.failed) stats.children[0].append(node("small", coverage));
    if (measured && total.metered < total.calls) stats.children[1].append(node("small",
      integer(total.metered) + " of " + integer(total.calls) + " measured"));
    if (total.cached_tokens || total.reasoning_tokens) stats.children[1].append(node("small",
      integer(total.cached_tokens) + " cached · " + integer(total.reasoning_tokens) + " reasoning"));
    if (data.coverage && total.calls) stats.children[2].append(node("small",reserved(data.coverage.reserved_micros) + " reserved"));
    area.replaceChildren(head, stats);
    const summary = node("div", "", "usage-review");
    const allocation = drivers(total);
    if (allocation) summary.append(allocation);
    const exceptions = node("div", "", "usage-exceptions");
    const gaps = missingUsage(total);
    if (gaps) exceptions.append(gaps);
    if (data.failure_costs || filters.failed) exceptions.append(failureSummary(data.failure_costs));
    if (total.over_ceiling || filters.over) {
      const alert = node("div", "", "usage-row usage-alert");
      const explanation = node("div");
      explanation.append(node("strong", total.over_ceiling ? cost(total.excess_nanos) + " above reservations" : "No charges above reservations"),
        node("span", filters.over ? "Excess charges only" : integer(total.over_ceiling) +
          (total.over_ceiling === 1 ? " request" : " requests")));
      const toggle = button(filters.over ? "Clear excess filter" : "Review requests", () => change("over", !filters.over));
      toggle.id = "usage-over";
      toggle.setAttribute("aria-pressed", String(filters.over));
      alert.append(explanation, toggle);
      exceptions.append(alert);
    }
    if (exceptions.childElementCount) summary.append(exceptions);
    if (summary.childElementCount) area.append(summary);
    const analytics = node("div", "", "usage-panels");
    analytics.append(chart(), budgetPanel());
    area.append(analytics, breakdown());
    const foot = node("details", "", "usage-info usage-foot");
    foot.append(node("summary", "How usage is measured"),
      node("p", "Known spend combines reported charges and estimates at each request's rates. Unpriced requests are excluded, not free. Failed calls can still cost money."),
      node("p", "Reserved is the sum of the original limits on these requests. Today's budget also includes unused reservations and ignores report filters."),
      node("p", "Pending requests have no completion record. No price and No token count cover finished calls only and can overlap. A provider may report a charge without token counts, even for a cut-off reply."),
      node("p", "Failed requests include invalid replies, unavailable models and rejections. Their costs are already included above. Each attempt counts separately, even if a later one succeeds."),
      node("p", "The daily average uses the current filters and excludes today. It requires at least two past UTC days, each with recorded requests, final statuses and known costs. It is not a forecast."),
      node("p", "Response time is the 95th percentile of measured calls. Cached tokens are part of input; reasoning tokens are part of output."));
    area.append(foot);
  }

  function chart() {
    const box = node("section", "", "usage-chart");
    box.id = "activity-chart";
    const toolbar = node("div", "", "usage-row"), tabs = node("div", "", "usage-switch");
    toolbar.append(node("h2", "Activity"), tabs);
    tabs.setAttribute("role", "group");
    tabs.setAttribute("aria-label", "Activity metric");
    for (const [key,title] of [["spend","Spend"], ["tokens","Tokens"], ["calls","Requests"]]) {
      const toggle = button(title, () => {
        metric = key;
        box.replaceWith(chart());
        byId("metric-" + key).focus({ preventScroll: true });
      });
      toggle.id = "metric-" + key;
      toggle.setAttribute("aria-pressed", String(metric === key));
      tabs.append(toggle);
    }
    box.append(toolbar);
    const times = group("time");
    const totalsOnly = metric === "calls" && times.some(row => pendingCount(row) == null);
    const byTime = new Map(times.map(row => [row.key, row]));
    const hours = data.from === data.to;
    const length = hours ? 24 : 1 + (Date.parse(data.to) - Date.parse(data.from)) / 86400000;
    const points = Array.from({ length }, (_, i) => {
      const key = hours ? String(i).padStart(2, "0") : shift(data.from, i);
      const row = byTime.get(key);
      const count = row?.calls || 0;
      const pair = totalsOnly ? [count] : !row ? [0, 0] : metric === "tokens" ? [row.input_tokens, row.output_tokens] :
        metric === "spend" ? [row.reported_nanos, row.estimated_nanos] : [count - row.failed - row.pending, row.failed + row.pending];
      return { label: hours ? key + ":00" : dayName(key), pair, count, pending:row ? pendingCount(row) : 0,
        finished: row && metric !== "calls" ? finishedMissing(row, metric) : 0,
        prices: [row?.reported_calls, row?.estimated_calls], free: row?.free_calls,
        missing: metric === "tokens" ? count - (row?.metered || 0) : metric === "spend" ? row?.unpriced || 0 : 0 };
    });
    const categories = totalsOnly ? ["Requests"] :
      { tokens: ["Input", "Output"], spend: ["Reported", "Estimated"], calls: ["Successful", "Failed or pending"] }[metric];
    const fmt = metric === "spend" ? cost : integer;
    const legend = node("div", "", "usage-legend");
    for (const label of categories) legend.append(node("span", label));
    const max = Math.max(...points.map(p => p.pair[0] + (p.pair[1] ?? 0)));
    const bars = node("div", "", "usage-bars");
    const inspect = node("output", "", "usage-readout");
    const values = p => {
      if (!p.count) return ["No requests"];
      const labels = p.missing === p.count ? [] : categories.flatMap((c,i) =>
        metric === "spend" && !p.prices[i] ? [] : [c + " " + fmt(p.pair[i])]);
      if (metric === "spend" && p.free) labels.push(integer(p.free) + " free");
      if (p.finished == null && p.missing) labels.push(integer(p.missing) + (metric === "spend" ? " without a price" : " without counts"));
      if (p.finished) labels.push(integer(p.finished) + (metric === "spend" ? " unpriced" : " unmeasured"));
      if (p.pending && metric !== "calls") labels.push(integer(p.pending) + " pending");
      return labels;
    };
    const show = p => {
      inspect.replaceChildren(node("b", p.label));
      for (const value of values(p)) inspect.append(node("span", value));
    };
    const selected = points.findLast(p => p.count) || points.at(-1);
    bars.setAttribute("role", "group");
    bars.setAttribute("aria-label", "Activity by " + (hours ? "hour" : "day") + ". Use left and right arrows to inspect values.");
    for (const p of points) {
      const bar = node("button", "", "usage-bar");
      bar.type = "button";
      bar.tabIndex = p === selected ? 0 : -1;
      bar.onkeydown = event => {
        const buttons = bars.querySelectorAll("button");
        const target = { ArrowRight: bar.nextElementSibling, ArrowLeft: bar.previousElementSibling,
          Home: buttons[0], End: buttons[buttons.length - 1] }[event.key];
        if (target?.tagName !== "BUTTON") return;
        event.preventDefault();
        target.focus();
      };
      bar.setAttribute("aria-label", p.label + ": " + values(p).join(", "));
      bar.onmouseenter = bar.onclick = () => show(p);
      bar.onfocus = () => {
        bars.querySelector("button[tabindex='0']").tabIndex = -1;
        bar.tabIndex = 0;
        show(p);
      };
      for (const value of p.pair) {
        const segment = node("span");
        segment.style.height = (max ? 100 * value / max : 0) + "%";
        bar.append(segment);
      }
      bars.append(bar);
    }
    const axis = node("div", "", "usage-row usage-axis");
    axis.append(node("span", points[0].label));
    if (max) axis.append(node("span", "Peak " + fmt(max)));
    axis.append(node("span", points.at(-1).label));
    show(selected);
    box.append(legend, bars, axis, inspect);
    const pace = metric === "spend" && observedPace(data, times, group("total")[0]);
    if (pace) {
      const summary = node("div", "", "usage-pace");
      summary.append(node("b", pace.daily ? pace.daily + " daily average" : pace.reason),
        node("small", pace.daily ? integer(pace.days) + " days through " + dayName(pace.end) : pace.detail));
      box.append(summary);
    }
    if (!max) {
      const total = group("total")[0];
      const message = !total.calls ? "No model requests in this period." :
        metric === "spend" && total.unpriced < total.calls ? "Known spend is $0.00." :
        "No measured " + metric + " in this period.";
      if (!total.calls) bars.replaceChildren();
      bars.append(node("p", message, "usage-empty"));
      legend.hidden = true;
      axis.hidden = inspect.hidden = !total.calls;
    }
    return box;
  }

  return { clear, connect, open, permissions: () => scopes || connect() };
}
