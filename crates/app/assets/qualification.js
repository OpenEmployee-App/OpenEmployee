const when = value => new Date(value).toLocaleString();
const kinds = { duty: "Duty", decision: "Decision", time_commitment: "Time commitment",
  project: "Project", exception: "Exception" };
const historyPath = seat => "/seats/" + seat + "/qualifications";
const reportPath = id => "/qualifications/" + id;
const count = (n, word) => n.toLocaleString() + " " + word + (n === 1 ? "" : "s");
function dollars(value, precision = 9) {
  // Keep exact decimal prices even above the browser's safe integer range.
  const digits = String(value).padStart(precision + 1, "0");
  const fraction = digits.slice(-precision).replace(/0+$/, "").padEnd(2, "0");
  return "$" + BigInt(digits.slice(0, -precision)).toLocaleString("en-US") + "." + fraction;
}
function elapsed(seconds) {
  if (seconds >= 86400) return count(Math.floor(seconds / 86400), "day") + " " + Math.floor(seconds % 86400 / 3600) + " hr";
  if (seconds >= 3600) return Math.floor(seconds / 3600) + " hr " + Math.floor(seconds % 3600 / 60) + " min";
  if (seconds >= 60) return Math.floor(seconds / 60) + " min " + Math.floor(seconds % 60) + " sec";
  return seconds.toLocaleString(undefined, { maximumFractionDigits: 3 }) + " sec";
}

export function qualificationDesk({ api, byId, node, inspect }) {
  const root = byId("qualification"), panel = byId("qualification-panel"), status = byId("qualification-status");
  let generation = 0, seats = [], seat, busy = false;
  const post = (path, data) => api(path, { method: "POST", body: JSON.stringify(data) });
  const input = attributes => Object.assign(node("input"), attributes);
  const minutes = (value = "") => input({ type: "number", min: 0, max: 525600, required: true, value });
  function button(label, click) {
    const control = node("button", label, "secondary");
    control.type = "button";
    control.onclick = click;
    return control;
  }
  function field(label, control) {
    const element = node("label", label, control.type === "checkbox" ? "observe-check" : "");
    if (control.type === "checkbox") element.prepend(control);
    else element.append(control);
    return element;
  }
  function select(options) {
    const control = node("select");
    for (const [id, label] of options) control.add(new Option(label, id));
    return control;
  }
  function clearPanel() {
    generation++;
    panel.replaceChildren();
    status.textContent = "";
    busy = panel.inert = false;
  }
  function clear() {
    root.hidden = true;
    root.open = false;
    seats = [];
    seat = undefined;
    clearPanel();
  }
  function connect(directory) {
    seats = directory.filter(s => s.can_review_qualification);
    if (!seats.length) return clear();
    root.hidden = false;
    if (!seats.some(s => s.id === seat)) {
      clearPanel();
      seat = seats[0].id;
      if (root.open) history();
    }
  }
  root.ontoggle = () => { if (root.open) history(); else clearPanel(); };
  async function run(action) {
    if (busy || !root.open) return;
    const ticket = ++generation;
    const current = () => ticket === generation && root.open;
    busy = panel.inert = true;
    status.classList.remove("error");
    status.textContent = "Checking the observation...";
    try {
      const message = await action(current);
      if (current()) status.textContent = message || "";
    } catch (error) {
      if (!current()) return;
      if ([401, 403, 404].includes(error.status)) panel.replaceChildren();
      status.classList.add("error");
      status.textContent = error.message;
      if (!panel.childElementCount) panel.append(button("Reload observations", () => history()));
    } finally {
      if (ticket === generation) busy = panel.inert = false;
    }
  }
  function heading(text, ...tools) {
    const row = node("div", "", "observe-row"), title = node("h3", text);
    title.tabIndex = -1;
    row.append(title, ...tools);
    panel.replaceChildren(row);
    requestAnimationFrame(() => { if (title.isConnected && root.open) title.focus({ preventScroll: true }); });
  }
  function history(before) {
    return run(async current => {
      const data = await api(historyPath(seat) + (before ? "?before=" + before : ""));
      if (!current()) return;
      const picker = select(seats.map(s => [s.id, s.name + " / " + s.mode]));
      picker.value = seat;
      picker.onchange = () => { seat = picker.value; history(); };
      heading("Observation periods", field("AI employee", picker), button("Refresh", () => history()));
      const list = node("ul", "", "entries");
      for (const item of data.items) {
        const row = node("li"), state = !item.ended_at ? "Open" : item.coverage_complete ? "Covered at close" : "Incomplete";
        row.append(button(when(item.started_at) + " / " + item.mode, () => view(item.id)),
          node("span", state + (item.stale ? " / configuration changed" : ""), "badge"));
        list.append(row);
      }
      if (list.children.length) panel.append(list);
      else if (!before) {
        const intro = node("div", "", "observe-intro");
        intro.append(node("strong", "No observation periods yet"),
          node("p", "Track a full work cycle, such as a month of billing. You’ll review a completed task for each responsibility and record how much help was needed."));
        panel.append(intro);
      } else panel.append(node("p", "No older observations."));
      if (data.next) panel.append(button("Older periods", () => history(data.next)));
      if (before) panel.append(button("Latest periods", () => history()));
      const create = button("New observation", () => start(data));
      create.classList.remove("secondary");
      panel.append(create);
    });
  }
  function renderItem(parent, item, checks) {
    parent.append(node("strong", kinds[item.kind || "duty"] + " / " + item.id), node("p", item.description));
    if (Array.isArray(checks)) {
      const list = node("ul");
      for (const check of checks) list.append(node("li", check));
      parent.append(list);
    }
  }
  function start(data) {
    const worker = seats.find(s => s.id === seat);
    heading("Observe " + worker.name, button("Cancel", () => history()));
    const form = node("form"), duties = node("div", "", "observe-duties"), extras = node("div");
    const days = input({ type: "number", min: 1, max: 366, value: 30, required: true });
    const allowance = minutes(0), limits = node("div", "", "observe-row");
    limits.append(field("Minimum days", days), field("Maximum time spent correcting work (minutes)", allowance));
    for (const duty of data.duties) {
      const entry = node("article");
      renderItem(entry, duty, duty.evidence);
      duties.append(entry);
    }
    const rows = new Map(), reserved = new Set(data.duties.map(d => d.id));
    let serial = 0;
    const add = button("Add a responsibility", () => {
      let id;
      do { id = "additional-" + ++serial; } while (reserved.has(id));
      const row = node("fieldset"), kind = select(Object.entries(kinds));
      const description = Object.assign(node("textarea"), { required: true, maxLength: 4000, rows: 2 });
      rows.set(id, { kind, description });
      row.append(node("legend", "Additional work " + serial), field("Kind", kind),
        field("What must the worker achieve?", description), button("Remove", () => {
          rows.delete(id);
          row.remove();
          add.disabled = false;
          add.focus();
        }));
      extras.append(row);
      add.disabled = rows.size >= 128;
      kind.focus();
    });
    form.append(node("p", "Choose a typical work cycle. Include time spent correcting work, but leave out routine approvals."),
      limits, duties, node("p", "Add missing duties, recurring time commitments, decisions, projects and exceptions. You cannot change the list after starting."),
      extras, add);
    if (["replay", "shadow"].includes(worker.mode)) {
      form.append(node("p", "This " + worker.mode + " exercise cannot establish job coverage.", "observe-note"));
    }
    form.append(node("button", "Start observation"));
    form.onsubmit = event => {
      event.preventDefault();
      const body = { minimum_days: Number(days.value), maximum_intervention_minutes: Number(allowance.value),
        other_material_work: Array.from(rows, ([id, row]) => ({
          id, kind: row.kind.value, description: row.description.value.trim()
        })) };
      run(async current => {
        const report = await post(historyPath(seat) + "?scope=" + data.scope, body);
        if (current()) await show(current, report);
      });
    };
    panel.append(form);
  }
  function view(id) {
    return run(async current => {
      const report = await api(reportPath(id));
      if (current()) await show(current, report);
    });
  }
  async function show(current, report) {
    const config = report.configuration;
    heading(seats.find(s => s.id === seat).name + " / " + (report.ended_at ? "Closed" : "Observing"),
      button("All periods", () => history()));
    const earliest = new Date(Date.parse(report.started_at) + report.minimum_days * 86400000);
    panel.append(node("small", "Started " + when(report.started_at) + " / " + config.mode +
      " / " + config.role + " / handbook " + (config.handbook_revision || "not adopted")),
      node("p", "Minimum " + report.minimum_days + " days, through " + when(earliest) +
        ". Intervention limit: " + report.maximum_intervention_minutes + " min."));
    const reference = node("details");
    reference.append(node("summary", "Observation and role IDs"), node("p", "Observation: " + report.id),
      node("p", "Role digest: " + config.role_digest), node("p", "Model: " + (config.primary_model || "fixture")));
    panel.append(reference);
    if (report.stale) panel.append(node("p", "The seat configuration has changed. Start a new period to assess current work.", "observe-note"));
    if (["replay", "shadow"].includes(config.mode)) panel.append(node("p", "This exercise cannot establish job coverage.", "observe-note"));
    if (report.ended_at) return closed(report);
    const outcomes = await api(reportPath(report.id) + "/outcomes");
    if (current()) review(report, outcomes);
  }
  function costs(label, data) {
    const card = node("div", "", "observe-cost");
    card.append(node("h5", label), node("span", count(data.calls, "call")));
    if (!data.calls && !data.reservations) {
      card.append(node("p", "No model activity recorded."));
      return card;
    }
    const list = node("dl");
    function stat(title, value) {
      list.append(node("dt", title), node("dd", String(value)));
    }
    if (data.reported) stat("Provider charges", dollars(data.reported_nanos));
    if (data.estimated) stat("Estimated cost", dollars(data.estimated_nanos));
    if (data.free) stat("Free calls", data.free);
    if (data.pending) stat("Still pending", data.pending);
    if (data.unpriced) stat("Price unknown", data.unpriced);
    if (data.failed) stat("Failed calls", data.failed);
    card.append(list);
    if (data.over_ceiling) card.append(node("p", count(data.over_ceiling, "call") + " over the price limit.", "observe-alert"));
    const details = node("details");
    details.append(node("summary", "Budget, time and tokens"),
      node("p", "Budget reserved: " + dollars(data.reserved_micros, 6) + " for " +
        count(data.reservations, "request") + " (" + data.unused + " unused)."));
    if (data.timed) details.append(node("p", "Model time: " + elapsed(data.latency_ms / 1000) + " across " + count(data.timed, "call") + "."));
    else details.append(node("p", "No call durations recorded."));
    if (data.metered) details.append(node("p", data.input_tokens.toLocaleString() + " input and " +
      data.output_tokens.toLocaleString() + " output tokens across " + count(data.metered, "call") + "."));
    else details.append(node("p", "No token counts recorded."));
    card.append(details);
    return card;
  }
  function activity(snapshot, closed) {
    const box = node("section", "", "observe-activity");
    box.setAttribute("aria-label", "Activity during observation");
    if (!snapshot) {
      if (closed) box.append(node("p", "This earlier report has no model cost breakdown."));
      return box;
    }
    const heading = node("div", "", "observe-row");
    heading.append(node("h4", "Period activity"), node("span", elapsed(snapshot.elapsed_seconds) + " observed"));
    box.append(heading, node("p", count(snapshot.corrections, "correction") + " across " +
      count(snapshot.corrected_tasks, "task") + " and " + count(snapshot.manual_closures, "manual closure") + "."));
    if (!snapshot.assigned_cost_complete) box.append(node("p", closed ?
      "Assigned work had pending or unpriced calls at close. Cost evidence is incomplete." :
      "Some assigned calls are pending or missing a price. Closing now will record incomplete coverage.", "observe-alert"));
    if (snapshot.assigned && snapshot.study) {
      const split = node("div", "", "observe-costs");
      split.append(costs("Assigned work", snapshot.assigned), costs("Background study", snapshot.study));
      box.append(split);
      if (snapshot.assigned.calls || snapshot.study.calls) box.append(node("p",
        "USD. Failed calls may still incur charges. Reserved budget is a limit, not a charge.", "observe-caption"));
    } else box.append(node("p", "Team owners and administrators can view model costs.", "observe-caption"));
    return box;
  }
  function closed(report) {
    const result = report.result, checks = new Map(result.checks.map(check => [check.item, check]));
    const gaps = new Set(result.gaps);
    panel.append(node("strong", result.coverage_complete ? "Coverage met at close" : "Coverage incomplete"),
      node("p", "Closed " + when(report.ended_at) + ". " + gaps.size + " of " + report.requirements.length + " items have gaps."),
      node("p", "Recorded help: " + result.intervention_minutes + " min. Routine approvals and dependencies: " +
        (result.normal_dependency_minutes ?? result.checks.reduce((sum, c) => sum + c.normal_dependency_minutes, 0)) +
        " min."));
    panel.append(activity(result.observation, true));
    if (!result.observation && result.reserved_model_micros != null) {
      panel.append(node("p", "Assigned work budget reserved: " + dollars(result.reserved_model_micros, 6) + "."));
    }
    if (!result.period_met) panel.append(node("p", "Closed before the minimum observation period elapsed."));
    if (result.missing_correction_time) {
      panel.append(node("p", "Corrections were recorded without time for the help provided.", "observe-note"));
    } else if (result.time_complete === false) {
      panel.append(node("p", "Time was not recorded for every responsibility. These are partial totals.", "observe-note"));
    }
    if (result.stale_at_close) panel.append(node("p", "The seat configuration changed during observation."));
    if (result.intervention_minutes > report.maximum_intervention_minutes) panel.append(node("p", "Intervention exceeded the limit."));
    for (const item of report.requirements) {
      const row = node("article"), check = checks.get(item.id);
      row.append(node("span", gaps.has(item.id) ? "Gap" : "Covered", "badge"));
      renderItem(row, item, report.outcome_checks[item.id]);
      if (!check?.verified) row.append(node("p", "No verified outcome."));
      if (check) {
        if (check.corrected) row.append(node("p", "A person corrected this task. It cannot show independent completion."));
        if (check.withheld) row.append(node("p", "Source access is required to see this evidence and note."));
        if (check.task_id) row.append(button("Inspect task", () => inspect(check.task_id)));
        if (check.receipt) row.append(node("small", "Receipt: " + check.receipt));
        row.append(node("p", (check.quality_met ? "Quality met" : "Quality unconfirmed") +
          " / " + (check.on_time ? "On time" : "Deadline unconfirmed") +
          " / " + check.intervention_minutes + " min intervention / " + check.normal_dependency_minutes + " min routine"));
        if (check.note) row.append(node("p", check.note));
      }
      panel.append(row);
    }
  }
  function review(report, initial) {
    const form = node("form"), rows = [], choices = new Map();
    const summary = node("p", "", "observe-note"), available = node("small");
    const controls = node("div", "", "observe-row"), snapshot = node("div");
    const endpoint = reportPath(report.id);
    let next, observation;
    const more = button("Load older outcomes", () => load(next));
    function load(cursor) {
      run(async current => {
        const page = await api(endpoint + "/outcomes" + (cursor ? "?before=" + cursor : ""));
        if (current()) populate(page, !cursor);
      });
    }
    function populate(page, reset) {
      observation = page.observation;
      snapshot.replaceChildren(activity(observation, false));
      if (reset) choices.clear();
      for (const row of page.items) choices.set(row.receipt, row);
      next = page.next;
      more.hidden = !next;
      available.textContent = choices.size ? choices.size + " eligible receipts loaded." : "No eligible receipts yet.";
      for (const { proof, quality, onTime } of rows) {
        const selected = proof.value;
        proof.replaceChildren(new Option("No outcome selected", ""));
        for (const [receipt, item] of choices) {
          proof.add(new Option((item.corrected ? "Corrected / " : "") + item.title + " / " + item.capability + " / " + when(item.recorded_at) +
            " / " + receipt.slice(0, 8), receipt));
        }
        proof.value = choices.has(selected) ? selected : "";
        if (!proof.value) quality.checked = onTime.checked = false;
      }
      update();
    }
    function update() {
      let covered = 0, intervention = 0, incomplete = 0, routine = 0;
      const seen = new Set();
      for (const row of rows) {
        const outcome = choices.get(row.proof.value), task = outcome?.task_id;
        const duplicate = task && seen.has(task);
        row.proof.setCustomValidity(duplicate ? "Select a different task for each item." : "");
        row.open.hidden = !task;
        row.quality.disabled = row.onTime.disabled = !task;
        row.warning.hidden = !outcome?.corrected;
        if (task) seen.add(task);
        if (task && !duplicate && !outcome.corrected && row.quality.checked && row.onTime.checked) covered++;
        const touched = !!(task || row.intervention.value || row.normal.value || row.note.value.trim());
        row.intervention.required = row.normal.required = touched;
        if (row.intervention.value === "" || row.normal.value === "") incomplete++;
        intervention += Number(row.intervention.value);
        routine += Number(row.normal.value);
      }
      summary.textContent = covered + " of " + rows.length + " items supported. " + intervention +
        " of " + report.maximum_intervention_minutes + " intervention minutes used. " + routine + " min of routine help." +
        (incomplete ? " Time missing for " + incomplete + " of " + rows.length + " items." : "") +
        (observation?.corrections && !intervention ? " Include time spent correcting work." : "") +
        (observation?.assigned_cost_complete === false ? " Assigned work has incomplete cost evidence." : "");
    }
    controls.append(button("Check for new outcomes", () => load()), more, available);
    panel.append(snapshot, node("h4", "Review responsibilities"), node("p", "Choose a different completed task for each responsibility. Confirm its quality and timing. Corrected tasks and missing evidence remain gaps."),
      node("p", "Count help across the whole period, including corrections and work people took over. Record normal approvals separately. Enter 0 if no time was needed. Leave an unobserved item blank."),
      controls);
    for (const item of report.requirements) {
      const card = node("fieldset"), proof = node("select"), checks = node("div", "", "observe-row");
      const quality = input({ type: "checkbox" }), onTime = input({ type: "checkbox" });
      const open = button("Inspect task", () => inspect(choices.get(proof.value).task_id));
      const intervention = minutes(), normal = minutes(), time = node("div", "", "observe-row");
      const note = Object.assign(node("textarea"), { rows: 2, maxLength: 2000 });
      const warning = node("p", "A person corrected this task. Choose an independent example or leave a gap.", "observe-note");
      proof.onchange = () => { quality.checked = onTime.checked = false; };
      const label = node("legend", kinds[item.kind] + " / " + item.id);
      card.append(label, node("p", item.description));
      const expected = report.outcome_checks[item.id];
      if (Array.isArray(expected)) {
        const list = node("ul");
        for (const check of expected) list.append(node("li", check));
        card.append(list);
      }
      checks.append(field("Quality met", quality), field("On time", onTime));
      time.append(field("Intervention minutes", intervention), field("Routine dependency minutes", normal));
      card.append(field("Completed outcome", proof), open, warning, checks, time, field("Reviewer note", note));
      rows.push({ item, proof, quality, onTime, open, intervention, normal, note, warning });
      form.append(card);
    }
    summary.setAttribute("role", "status");
    form.append(summary, node("small", "Notes and selections are saved when you close the period. Closing early records incomplete coverage."),
      node("button", "Close observation"));
    form.oninput = update;
    form.onchange = update;
    form.onsubmit = event => {
      event.preventDefault();
      update();
      if (!form.reportValidity()) return;
      if (!confirm(summary.textContent + " Close this observation permanently?")) return;
      const evidence = rows.filter(row => row.intervention.required).map(row => ({
        item: row.item.id, receipt: row.proof.value || null,
        quality_met: row.quality.checked, on_time: row.onTime.checked,
        intervention_minutes: Number(row.intervention.value), normal_dependency_minutes: Number(row.normal.value),
        note: row.note.value.trim()
      }));
      run(async current => {
        const saved = await post(endpoint, evidence);
        if (current()) await show(current, saved);
      });
    };
    panel.append(form);
    populate(initial, true);
  }
  return { clear, connect };
}
