import { icon } from "./workspace.js";
import { roundDates } from "./rounds.js";

// datetime-local supplies a wall clock, not an instant. Try the UTC offsets
// on either side of the date and require exactly one round-tripping match.
function instant(value, zone) {
  const format = new Intl.DateTimeFormat("en-CA", {
    timeZone: zone, calendar: "gregory", numberingSystem: "latn", hourCycle: "h23",
    year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit"
  });
  const clock = ms => {
    const fields = Object.fromEntries(format.formatToParts(ms).map(part => [part.type, part.value]));
    return Date.UTC(+fields.year, fields.month - 1, +fields.day, +fields.hour, +fields.minute);
  };
  const wanted = Date.parse(value + "Z");
  const possible = new Set();
  for (const hours of [-36, 0, 36]) {
    const sample = wanted + hours * 3600000;
    const candidate = wanted - (clock(sample) - sample);
    if (clock(candidate) === wanted) possible.add(candidate);
  }
  if (!possible.size) throw new Error("This local time does not exist. Choose a time after the clock change.");
  if (possible.size > 1) throw new Error("This local time occurs twice. Choose an unambiguous time.");
  return new Date(possible.values().next().value);
}

function shift(value, days) {
  const wall = new Date(value + "Z");
  wall.setUTCDate(wall.getUTCDate() + days);
  return wall.toISOString().slice(0, 16);
}

const templates = [
  {
    title: "Morning check-in", summary: "Next Monday to Friday at 9 AM",
    day: 1, cadence: "daily", count: 5, start: "09:00", check: "10:00", due: "11:00"
  },
  {
    title: "Friday roundup", summary: "Four Fridays at 2 PM",
    day: 5, cadence: "weekly", count: 4, start: "14:00", check: "15:30", due: "17:00"
  }
];

// Calendar arithmetic starts from the operator's business date, even if
// the browser is on the other side of the international date line.
function businessDate(timeZone) {
  const format = new Intl.DateTimeFormat("en-CA", {
    timeZone, calendar: "gregory", numberingSystem: "latn",
    year: "numeric", month: "2-digit", day: "2-digit"
  });
  const parts = Object.fromEntries(format.formatToParts(Date.now()).map(p => [p.type, p.value]));
  return Date.UTC(+parts.year, parts.month - 1, +parts.day);
}

function nextWeekday(timeZone, weekday) {
  const today = businessDate(timeZone);
  const days = (weekday - new Date(today).getUTCDay() + 7) % 7 || 7;
  return new Date(today + days * 86400000).toISOString().slice(0, 10);
}

// Continue after the last reserved period. Skip elapsed dates in the
// business zone, moving all three local times together across midnight.
function nextSeries(draft) {
  const step = draft.cadence === "weekly" ? 7 : 1;
  const elapsed = (businessDate(draft.zone) - Date.parse(draft.last_period + "T00:00Z")) / 86400000;
  const days = step * Math.max(1, Math.floor(elapsed / step) + 1);
  return [draft.start, draft.check, draft.due].map(value => shift(value, days));
}

// Offset calendar days before conversion so the meeting stays at the same
// local time across daylight transitions. The server approves the final dates.
function calendar(start, check, due, zone, cadence, count) {
  const days = cadence === "daily" ? 1 : 7;
  return Array.from({ length: count }, (_, i) => {
    const dates = [start, check, due].map(value => shift(value, i * days));
    const [at, review, cutoff] = dates.map(value => instant(value, zone));
    if (at >= review || review >= cutoff || dates[2] >= shift(start, (i + 1) * days)) {
      throw new Error("Set the start before the check and the deadline before the following round.");
    }
    return { at, review, cutoff };
  });
}

export function roundPlanner({ api, node, byId, saved, scheduled, reveal, back }) {
  const root = byId("round-plan"), encoder = new TextEncoder();
  let version = 0;
  const button = (text, click, style = "secondary") => {
    const control = node("button", text, style);
    control.type = "button";
    control.onclick = click;
    return control;
  };
  const field = (label, control) => {
    const wrapper = node("label", label);
    wrapper.append(control);
    return wrapper;
  };
  const input = (options = {}) => Object.assign(node("input"), { required: true, ...options });
  const group = (...controls) => {
    const row = node("div", "", "round-fields");
    row.append(...controls);
    return row;
  };
  const select = (title, choices) => {
    const picker = node("select");
    picker.required = true;
    picker.add(new Option(title, ""));
    for (const choice of choices) {
      const option = new Option(choice.title, choice.id);
      option.disabled = !!choice.paused;
      picker.add(option);
    }
    return picker;
  };
  function clear() {
    version++;
    root.hidden = true;
    root.replaceChildren();
  }
  function dismissible(status) {
    const dismiss = button("Dismiss", () => {
      if (!dismiss.isConnected) return;
      clear();
      byId("round-heading").focus();
    });
    root.replaceChildren(status, dismiss);
    dismiss.focus();
  }
  function action(task, current) {
    const plan = button("Plan a team round", async () => {
      if (!current()) return;
      const ticket = ++version;
      // reveal closes the task dialog, so its current() check ends here.
      // A new task inspection or session clears this planner's generation.
      const active = () => ticket === version && !root.hidden;
      const cancel = () => {
        if (!active()) return;
        clear();
        back(task.id);
      };
      const top = node("div", "", "round-header"), title = node("h2", "Plan a team round");
      title.tabIndex = -1;
      const heading = node("div");
      heading.append(title, node("p", task.title, "round-parent"));
      top.append(heading, button("Cancel", cancel));
      const status = node("p", "Checking which teammates are available...", "notice");
      status.setAttribute("role", "status");
      const body = node("div");
      root.hidden = false;
      reveal();
      root.replaceChildren(top, body, status);
      title.focus();
      try {
        const options = await readOptions(task);
        if (!active()) return;
        status.textContent = "";
        build(task, options, body, status, active, top);
      } catch (error) {
        if (!active()) return;
        status.textContent = error.message;
        status.classList.add("error");
        if ([401, 403, 404].includes(error.status)) dismissible(status);
      }
    }, "round-start secondary");
    return plan;
  }
  async function readOptions(task, source) {
    const path = "/tasks/" + encodeURIComponent(task.id) + "/round-options";
    const result = await api(path + (source ? "?reuse=" + encodeURIComponent(source) : ""));
    if (result.seat_id !== task.seat_id || result.revision !== task.revision) {
      throw Object.assign(new Error("This task changed. Reopen it to plan a round."), {status:409});
    }
    return result;
  }
  function build(task, options, body, status, active, top) {
    const roster = options.seats.filter(s => s.id !== task.seat_id);
    const limit = Math.min(32, roster.filter(s => !s.paused).length);
    if (!options.duties.length || !limit) {
      body.append(node("p", "Choose a task with a matching duty and at least one teammate you can assign work to."));
      return;
    }
    const names = new Map();
    for (const seat of roster) names.set(seat.name, (names.get(seat.name) || 0) + 1);
    const choices = roster.map(s => ({
      ...s, title: s.name + " / " + s.role + (names.get(s.name) > 1
        ? " / " + s.id : "") + (s.paused ? " / Paused" : "")
    }));
    const form = node("form"), ids = [];
    const key = hint => {
      const value = input({ maxLength: 80, placeholder: hint });
      ids.push(value);
      return value;
    };
    const project = key("shipping"), period = key("2027-W01"), item = key("dispatch-81");
    const outcome = input({ maxLength: 220, placeholder: "Confirm every shipment was picked up" });
    const duty = select("Choose a duty", options.duties.map(d => ({ id: d.id, title: d.title + " / " + d.id })));
    const zone = input({ value: Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC", maxLength: 80 });
    const zones = node("datalist");
    zones.id = "round-zones";
    for (const name of ["UTC", ...(Intl.supportedValuesOf?.("timeZone") || [])]) zones.append(new Option(name, name));
    zone.setAttribute("list", zones.id);
    const check = input({ type: "datetime-local" }), due = input({ type: "datetime-local" });
    const frequency = node("select");
    frequency.add(new Option("Once, assign now", "once"));
    frequency.add(new Option("Daily", "daily"));
    frequency.add(new Option("Weekly", "weekly"));
    const start = input({ type: "datetime-local" });
    const repeats = input({ type: "number", min: "2", max: "52", value: "4" });
    const repeatFields = group(field("First start", start), field("Number of rounds", repeats));
    const periodField = field("Period", period);
    const timingHint = node("small");
    timingHint.setAttribute("aria-live", "polite");
    const presets = node("div", "", "round-presets");
    presets.setAttribute("role", "group");
    presets.setAttribute("aria-label", "Fill in schedule times");
    const timeFields = [frequency, start, repeats, check, due];
    function businessZone() {
      const timeZone = zone.value.trim();
      try {
        if (timeZone !== "UTC" && !timeZone.includes("/")) throw new Error();
        new Intl.DateTimeFormat(undefined, { timeZone });
        return timeZone;
      } catch {
        invalid(zone, "Use a time zone such as America/New_York or UTC.");
      }
    }
    for (const template of templates) {
      const use = button("", () => {
        const timeZone = businessZone();
        if (!timeZone) return;
        const date = nextWeekday(timeZone, template.day) + "T";
        frequency.value = template.cadence;
        repeats.value = template.count;
        start.value = date + template.start;
        check.value = date + template.check;
        due.value = date + template.due;
        for (const control of timeFields) control.setCustomValidity("");
        frequency.onchange();
        for (const option of presets.children) option.setAttribute("aria-pressed", String(option === use));
      });
      use.append(node("strong", template.title), node("small", template.summary));
      use.setAttribute("aria-pressed", "false");
      presets.append(use);
    }
    frequency.onchange = () => {
      const recurring = frequency.value !== "once";
      periodField.hidden = period.disabled = recurring;
      repeatFields.hidden = start.disabled = repeats.disabled = !recurring;
      timingHint.textContent = {
        daily: "Daily includes weekends. Each start date becomes the period.",
        weekly: "Repeats on the same local weekday. Each start date becomes the period.",
        once: "At check time, missing evidence is flagged for your attention."
      }[frequency.value];
    };
    frequency.onchange();
    const rows = new Map(), participants = node("div", "", "round-reports");
    const add = button("Add a teammate", () => addReport(true));
    add.prepend(icon("plus"));
    const count = node("small");
    const shortage = node("small", "", "round-warning");
    shortage.setAttribute("role", "status");
    function updateRoster() {
      const taken = new Set(Array.from(rows.values(), r => r.seat.value).filter(Boolean));
      let index = 0;
      for (const [row, report] of rows) {
        row.querySelector("legend").textContent = "Assignment " + ++index;
        report.remove.disabled = rows.size <= 1;
        for (const [position, choice] of choices.entries()) {
          const option = report.seat.options[position + 1];
          option.disabled = choice.paused || (taken.has(choice.id) && report.seat.value !== choice.id);
        }
      }
      add.disabled = rows.size >= limit;
      count.textContent = taken.size + " of " + limit + " selected";
      shortage.hidden = rows.size <= limit;
      shortage.textContent = shortage.hidden ? "" : "Only " + limit +
        " available for " + rows.size + " assignments. Remove an assignment or try again later.";
    }
    function addReport(focus, draft) {
      if (!draft && rows.size >= limit) return;
      const row = node("fieldset"), seat = select("Choose a teammate", choices);
      const question = input({ maxLength: 220, placeholder: "Did the carrier collect the order?" });
      const evidence = Object.assign(node("textarea"), { rows: 1, maxLength: 512, required: true,
        placeholder: "A dated pickup receipt from the carrier" });
      if (draft) {
        question.value = draft.question;
        evidence.value = draft.evidence;
      }
      const remove = button("", () => {
        rows.delete(row);
        row.remove();
        updateRoster();
        add.focus();
      }, "icon-button");
      remove.setAttribute("aria-label", "Remove teammate");
      remove.title = "Remove teammate";
      remove.append(icon("close"));
      seat.onchange = updateRoster;
      row.append(node("legend"), field("Teammate", seat), field("Question", question),
        field("Evidence needed", evidence), remove);
      rows.set(row, { seat, question, evidence, remove });
      participants.append(row);
      updateRoster();
      if (focus) seat.focus();
    }
    const scope = node("section"), timing = node("section"), assignments = node("section");
    const heading = (symbol, text) => {
      const title = node("h3", text);
      title.prepend(icon(symbol));
      return title;
    };
    scope.append(heading("checked", "Outcome"));
    if (options.draft) {
      const draft = options.draft;
      outcome.value = draft.outcome;
      duty.value = draft.duty;
      project.value = draft.project;
      item.value = draft.work_item;
      zone.value = draft.zone;
      frequency.value = draft.cadence;
      repeats.value = draft.count;
      [start.value, check.value, due.value] = nextSeries(draft);
      frequency.onchange();
      // Preserve every question, even if fewer seats are available now.
      for (const report of draft.reports) addReport(false, report);
      scope.append(node("small", "New draft. Check the dates and choose teammates for each assignment.", "round-draft"));
    } else {
      addReport(false);
      if (options.recent_schedules.length) {
        const recent = node("details", "", "round-reuse");
        const picker = select("Choose a schedule", options.recent_schedules.map(plan => ({
          id: plan.id, title: plan.work_item + " / " + plan.last_period + " / " + plan.outcome
        })));
        picker.required = false;
        const detail = node("small");
        detail.setAttribute("aria-live", "polite");
        const use = button("Use as draft", async () => {
          if (!active() || !form.isConnected || form.inert || !picker.value) return;
          if (edited && !window.confirm("Replace your unsaved plan with this schedule?")) return;
          form.inert = true;
          status.classList.remove("error");
          status.textContent = "Checking schedule and teammates...";
          try {
            const fresh = await readOptions(task, picker.value);
            if (!active() || !form.isConnected) return;
            status.textContent = "";
            body.replaceChildren();
            build(task, fresh, body, status, active, top);
            body.querySelector("input")?.focus();
          } catch (error) {
            if (!active()) return;
            status.classList.add("error");
            status.textContent = error.message;
            if ([401, 403, 404, 409].includes(error.status)) return dismissible(status);
            form.inert = false;
            use.focus();
          }
        });
        let edited = false;
        picker.onchange = () => {
          const source = options.recent_schedules.find(s => s.id === picker.value);
          use.disabled = !source;
          detail.textContent = source ? source.outcome + " (" + source.count + " " + source.cadence +
            " rounds, " + source.state + "). Choose teammates again." : "Use a recent plan for this manager.";
        };
        picker.onchange();
        form.addEventListener("input", event => { if (event.target !== picker) edited = true; });
        form.addEventListener("click", event => {
          if (event.target.closest(".round-presets, .round-reports button") || add.contains(event.target)) edited = true;
        });
        const row = group(field("Previous schedule", picker), use);
        recent.append(node("summary", "Reuse a schedule"), row, detail);
        scope.append(recent);
      }
    }
    scope.append(field("Round outcome", outcome), field("Duty", duty),
      group(field("Project", project), field("Work item", item), periodField),
      node("small", "Reuse IDs for the same work to prevent duplicates. Use letters, numbers, dots, hyphens or underscores."));
    timing.append(heading("commitments", "Schedule"), presets,
      group(field("Frequency", frequency), field("Business time zone", zone)), zones, repeatFields,
      group(field("Next check", check), field("Due", due)), timingHint);
    const people = heading("people", "Assignments");
    people.append(count);
    const review = node("button", "Review assignments");
    review.append(icon("arrow"));
    const actions = group(add, review);
    actions.classList.add("round-footer");
    assignments.append(people, shortage, participants,
      node("small", "Teammates receive only their own question, evidence request and deadline. The original task stays private."),
      actions);
    form.append(scope, timing, assignments);
    body.append(form);
    const invalid = (control, message) => {
      control.setCustomValidity(message);
      control.reportValidity();
    };
    form.oninput = event => {
      event.target.setCustomValidity?.("");
      for (const control of [start, check, due, zone]) control.setCustomValidity("");
      if (timeFields.includes(event.target) || event.target === zone) {
        for (const option of presets.children) option.setAttribute("aria-pressed", "false");
      }
    };
    form.onsubmit = event => {
      event.preventDefault();
      if (!active() || !form.isConnected) return;
      for (const control of ids) {
        if (control.disabled) continue;
        if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/.test(control.value)) {
          return invalid(control, "Start with a letter or number. Use up to 80 letters, numbers, dots, hyphens or underscores.");
        }
      }
      for (const control of [outcome, ...Array.from(rows.values()).flatMap(r => [r.question, r.evidence])]) {
        if (!control.value.trim()) return invalid(control, "Enter a value.");
        if (/\p{Cc}/u.test(control.value.trim())) return invalid(control, "Use one line without control characters.");
        if (encoder.encode(control.value.trim()).length > control.maxLength) {
          return invalid(control, "Shorten this field to " + control.maxLength + " UTF-8 bytes or fewer.");
        }
      }
      const timeZone = businessZone();
      if (!timeZone) return;
      let first, last;
      try { first = instant(check.value, timeZone); }
      catch (error) { return invalid(check, error.message); }
      try { last = instant(due.value, timeZone); }
      catch (error) { return invalid(due, error.message); }
      if (first <= new Date()) return invalid(check, "The next check must be in the future.");
      if (last <= first) return invalid(due, "The due time must be after the next check.");
      const recurring = frequency.value !== "once";
      let dates;
      if (recurring) {
        try {
          dates = calendar(start.value, check.value, due.value, timeZone, frequency.value, repeats.valueAsNumber);
        } catch (error) { return invalid(start, error.message); }
        const until = dates[0].at.getTime() - Date.now();
        if (until <= 0 || until > 366 * 86400000) return invalid(start, "Start within the next 366 days.");
      }
      const reports = Array.from(rows.values(), row => ({
        seat_id: row.seat.value, question: row.question.value.trim(), evidence: row.evidence.value.trim()
      }));
      const payload = {
        revision: task.revision, project: project.value, period: period.value, work_item: item.value,
        duty: duty.value, outcome: outcome.value.trim(), zone: timeZone, check_at: first.toISOString(),
        due_at: last.toISOString(), reports
      };
      const preview = node("div", "", "round-preview"), title = node("h3", "Review assignments");
      if (recurring) {
        delete payload.period;
        Object.assign(payload, { cadence: frequency.value, count: dates.length, start_at: dates[0].at.toISOString() });
      }
      title.tabIndex = -1;
      const stamp = date => date.toLocaleString(undefined, { timeZone, dateStyle: "medium", timeStyle: "short" });
      const description = node("div", "", "round-instruction");
      description.append(node("strong", payload.outcome), node("small",
        options.duties.find(d => d.id === payload.duty).title));
      preview.append(title, description);
      const timeline = node("div", "", "round-review-calendar");
      const intro = node("div", "", "round-header");
      const impact = node("p", "", "round-impact");
      if (recurring) {
        intro.append(node("strong", dates.length + " " + payload.cadence + " rounds"), node("small", timeZone));
        timeline.append(intro, roundDates(node, dates.map(date => ({
          start_at: date.at, check_at: date.review, due_at: date.cutoff
        })), timeZone));
        const total = dates.length * reports.length;
        impact.append(node("strong", "Up to " + total + " assignments. "),
          "Each round adds a manager task and a commitment. You handle escalations, even after this task closes.",
          node("small", "A round that hasn't started by check time is skipped. Missing evidence can hold the next round."));
      } else {
        intro.append(node("strong", "Assign now"), node("small", timeZone));
        timeline.append(intro, node("span", "Check " + stamp(first)), node("span", "Due " + stamp(last)));
        impact.textContent = "You handle escalations. This creates a commitment and " + reports.length +
          (reports.length === 1 ? " assignment." : " assignments.");
      }
      const identity = node("details");
      identity.append(node("summary", "Work and employee IDs"),
        node("p", "Project: " + payload.project + " / Work item: " + payload.work_item +
          " / Duty: " + payload.duty + (payload.period ? " / Period: " + payload.period : "")),
        node("p", "Responsible AI employee: " + task.seat_id), node("p", "Your employee ID: " + options.owner_id));
      const roster = node("div", "", "round-roster");
      for (const report of reports) {
        const employee = choices.find(c => c.id === report.seat_id);
        identity.append(node("p", employee.name + ": " + report.seat_id));
        const card = node("article");
        card.append(node("strong", employee.title),
          node("p", report.question), node("small", "Evidence needed: " + report.evidence));
        roster.append(card);
      }
      const edit = button("Edit plan", () => {
        if (!active() || !edit.isConnected || edit.disabled) return;
        status.textContent = "";
        body.replaceChildren(form);
        outcome.focus();
      });
      const request = crypto.randomUUID();
      let retry = false;
      const send = button(recurring ? "Authorize schedule" : "Assign now", async () => {
        if (!active() || !send.isConnected || send.disabled) return;
        if (!retry && (recurring ? dates[0].at : first) <= new Date()) {
          status.classList.add("error");
          status.textContent = "The first time has passed. Edit the plan to choose a future time.";
          return;
        }
        send.disabled = edit.disabled = true;
        top.querySelector("button").disabled = true;
        status.classList.remove("error");
        status.textContent = recurring ? "Saving schedule..." : "Recording assignments...";
        let round;
        try {
          round = await api("/tasks/" + encodeURIComponent(task.id) + (recurring ? "/round-schedules" : "/rounds"), {
            method: "POST", body: JSON.stringify(payload), headers: { "Idempotency-Key": request }
          });
        } catch (error) {
          if (!active()) return;
          top.querySelector("button").disabled = false;
          status.classList.add("error");
          status.textContent = error.message;
          if ([401, 403, 404].includes(error.status)) {
            dismissible(status);
          } else if (!error.status || error.status >= 500) {
            retry = true;
            status.textContent = recurring ? "The response was lost. Retry to confirm this exact schedule."
              : "The response was lost. Check saved rounds before retrying these exact assignments.";
            send.textContent = recurring ? "Retry same schedule" : "Retry same assignments";
            send.disabled = false;
          } else {
            edit.disabled = false;
          }
          return;
        }
        if (!active()) return;
        clear();
        if (recurring) scheduled(round);
        else saved(round);
      }, "");
      const actions = group(edit, send);
      actions.classList.add("round-footer");
      preview.append(roster, timeline, identity, impact, actions);
      body.replaceChildren(preview);
      title.focus();
    };
  }
  return { clear, action };
}
