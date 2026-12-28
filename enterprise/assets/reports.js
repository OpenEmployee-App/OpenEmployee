const metrics = [["overdue", "Overdue promises"], ["approvals", "Awaiting approval"], ["uncertain", "To reconcile"]];
const weekdays = ["Daily", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const clock = minute => [Math.floor(minute / 60), minute % 60].map(n => String(n).padStart(2, "0")).join(":");
const cadence = rule => (rule.weekday ? "Every " + weekdays[rule.weekday] : "Daily") + " at " + clock(rule.minute_utc) + " UTC";
const metric = key => metrics.find(item => item[0] === key)?.[1] || key;

export function reports({ node, request, supervision, current, expired, date }) {
  const base = "/enterprise/supervision/reports";
  const panel = node("details", "", "supervision-reports"), controls = node("div", "", "actions");
  const scope = node("select"), refresh = button("Refresh reports");
  const notice = node("p", "", "notice"), settings = node("section"), entries = node("section");
  const more = button("Earlier reports");
  const active = () => current() && panel.open;
  let generation = 0, before;
  function label(text, input) {
    const l = node("label", text);
    l.append(input);
    return l;
  }
  function button(text, style = "secondary") {
    const b = node("button", text, style);
    b.type = "button";
    return b;
  }
  const scopeName = () => scope.selectedOptions[0]?.textContent;
  notice.setAttribute("role", "status");
  controls.append(label("Report scope", scope), refresh);
  panel.append(node("summary", "Reports and alerts"), controls, notice, settings, entries, more);
  supervision.append(panel);

  function fail(error, n) {
    if (n !== generation || !active()) return;
    if ([401, 402, 403].includes(error.status)) {
      settings.replaceChildren();
      entries.replaceChildren();
      scope.replaceChildren();
      expired();
      return;
    }
    notice.classList.add("error");
    notice.textContent = error.status === 409 ? "The schedule or receiver has changed. Refresh and review it again." :
      "Could not confirm the schedule. Refresh reports before trying again.";
  }

  function card(report) {
    const entry = node("article", "", "report-entry");
    const title = report.scheduled_for ? "Scheduled report" :
      report.raised.length ? "Threshold alert" : report.cleared.length ? "Recovered" : "Opening report";
    const h = node("div", "", "report-line");
    h.append(node("strong", title), node("small", date(report.observed_at)));
    entry.append(h);
    if (report.intervals > 1) entry.append(node("p", "One current snapshot covers " + report.intervals +
      " missed times since " + date(report.scheduled_for) + "."));
    if (report.raised.length) entry.append(node("p", "Reached: " + report.raised.map(metric).join(", "), "raised"));
    if (report.cleared.length) entry.append(node("p", "Back below: " + report.cleared.map(metric).join(", ")));
    const summary = node("dl");
    for (const [key, name] of metrics) {
      const group = node("div");
      group.append(node("dt", name), node("dd", report.counts[key].toLocaleString()));
      summary.append(group);
    }
    entry.append(summary);
    const delivery = {
      local: "Work Desk only", pending: "Delivery pending", accepted: "Receiver accepted",
      withheld: "Delivery withheld"
    }[report.state];
    const note = node("small", delivery);
    if (report.destination) {
      const reasons = { sending: "Sending", unavailable: "Receiver unavailable", rejected: "Rejected",
        throttled: "Rate limited", unconfirmed: "No confirmation", invalid_receipt: "Invalid receipt",
        access_denied: "Access denied" };
      note.textContent += " / " + report.attempts + (report.attempts === 1 ? " attempt" : " attempts");
      if (reasons[report.last_result]) note.textContent += " / " + reasons[report.last_result];
      if (report.accepted_at) note.textContent += " / " + date(report.accepted_at);
      if (report.attempts && report.next_attempt) note.textContent += " / Retry after " + date(report.next_attempt);
      note.title = "Receiver " + report.destination;
    }
    entry.append(note);
    return entry;
  }

  async function choices(path, n) {
    const result = [];
    let after;
    do {
      const data = await request(path + (after ? "?after=" + encodeURIComponent(after) : ""));
      if (!active() || n !== generation) return [];
      result.push(...data.items);
      after = data.next_after;
    } while (after);
    return result;
  }

  function configure(rule, destinations, canSend, n) {
    const selected = scope.value, name = scopeName();
    const form = node("form"), cadenceInputs = node("div", "", "report-fields");
    const days = node("select"), time = node("input"), destination = node("select");
    weekdays.forEach((day, i) => days.add(new Option(i ? "Every " + day : day, String(i))));
    days.value = String(rule?.weekday || 0);
    time.type = "time";
    time.value = clock(rule?.minute_utc ?? 540);
    time.required = true;
    cadenceInputs.append(label("Frequency", days), label("Report time (UTC)", time));
    const warning = node("p", "Alert when a count reaches the level below. Leave a field blank to turn off that alert. You will also see when it drops back below the level.");
    const limits = node("div", "", "report-fields"), inputs = {};
    for (const [key, text] of metrics) {
      const field = node("input");
      field.type = "number";
      field.min = 1;
      field.max = 1000000;
      field.step = 1;
      field.placeholder = "Off";
      field.value = rule?.[key] ?? "";
      inputs[key] = field;
      limits.append(label(text, field));
    }
    destination.add(new Option("Work Desk only", ""));
    for (const dest of destinations.filter(d => d.enabled))
      destination.add(new Option((dest.format === "splunk_hec" ? "Splunk" : "HTTPS") + " / " + dest.id, dest.id));
    if (rule?.destination && ![...destination.options].some(d => d.value === rule.destination)) {
      const unavailable = new Option("Unavailable / " + rule.destination, rule.destination);
      unavailable.disabled = true;
      destination.add(unavailable);
    }
    destination.value = rule?.destination || "";
    const limitsText = data => metrics.map(([key, text]) => text + ": " + (data[key] || "off")).join(" / ");
    const deliveryText = data => data.destination ? "Also send aggregate counts to receiver " + data.destination : "Work Desk only";
    const edit = button("Review schedule", "");
    edit.type = "submit";
    const controls = node("div", "", "actions");
    controls.append(edit);
    const review = node("section", "", "report-review");
    review.hidden = true;
    if (rule?.enabled) {
      const pause = button("Pause schedule");
      pause.onclick = () => confirm(false);
      controls.append(pause);
    }
    const h = node("h3", !rule ? "Create a schedule" : rule.enabled ? "Active schedule" : "Paused schedule");
    const preview = node("p", !rule ? "Choose when to receive aggregate counts. Reports never contain employee names, task details or files." :
      cadence(rule) + ". " + (rule.enabled ? "Next report: " + date(rule.next_report) + "." : "No new checks or deliveries."));
    if (rule?.active.length && rule.enabled) preview.append(node("strong", " Alerting: " + rule.active.map(metric).join(", "), "raised"));
    form.append(cadenceInputs, warning, limits, label("Delivery", destination));
    if (!canSend || destination.options.length === 1) {
      form.append(node("small", canSend ? "Configure an audit receiver to enable external reports." :
        "Delivery needs the operator credential key. You can still schedule Work Desk reports."));
    }
    form.append(controls);
    settings.replaceChildren(h, preview, form, review);
    function confirm(enabled) {
      const [hours, minutes] = time.value.split(":").map(Number);
      const data = { revision: rule?.revision || 0, enabled };
      for (const [key] of metrics) data[key] = enabled ? Number(inputs[key].value) || null : rule[key];
      Object.assign(data, enabled ? { weekday: Number(days.value) || null, minute_utc: hours * 60 + minutes,
        destination: destination.value || null } :
        { weekday: rule.weekday, minute_utc: rule.minute_utc, destination: rule.destination });
      if (enabled && data.destination && (!canSend || destination.selectedOptions[0].disabled)) {
        notice.textContent = "Choose an available receiver or Work Desk only.";
        destination.focus();
        return;
      }
      form.hidden = true;
      review.hidden = false;
      review.replaceChildren(node("strong", (enabled ? "Review schedule for " : "Pause reporting for ") + name));
      if (enabled) review.append(node("p", cadence(data)), node("p", limitsText(data)), node("p", deliveryText(data)));
      if (rule) review.append(node("p", "Pending reports will be withheld. An existing send may already have reached its receiver."));
      if (enabled) review.append(node("p", "An opening report will be recorded on the next check."));
      const buttons = node("div", "", "actions");
      const cancel = button("Back"), approve = button(enabled ? "Save schedule" : "Confirm pause", "");
      cancel.onclick = () => { review.hidden = true; form.hidden = false; edit.focus(); };
      approve.onclick = async () => {
        if (generation !== n || !active() || scope.value !== selected) return;
        approve.disabled = cancel.disabled = true;
        try {
          await request(base + "/" + selected, { method: "PUT", body: JSON.stringify(data) });
          if (generation === n && active()) await load(enabled ? "Schedule saved." : "Schedule paused.");
        } catch (error) { fail(error, n); }
      };
      buttons.append(cancel, approve);
      review.append(buttons);
      cancel.focus();
    }
    form.onsubmit = event => { event.preventDefault(); confirm(true); };
  }

  async function load(message = "", earlier = false) {
    const n = earlier ? generation : ++generation;
    if (!earlier) {
      entries.replaceChildren();
      settings.replaceChildren();
      before = null;
    }
    more.hidden = true;
    notice.classList.remove("error");
    notice.textContent = "Loading reports...";
    try {
      if (!scope.options.length) {
        const teams = await choices(base + "/teams", n);
        if (!active() || n !== generation) return;
        scope.add(new Option("Entire company", "company"));
        for (const t of teams.sort((a, b) => a.label.localeCompare(b.label)))
          scope.add(new Option(t.label + " / " + t.id.slice(0, 8), t.id));
      }
      const data = await request(base + "/" + scope.value + (before ? "?before=" + before : ""));
      if (!active() || n !== generation) return;
      if (!earlier) {
        const destinations = data.can_send ? await choices("/enterprise/audit/destinations", n) : [];
        if (!active() || n !== generation) return;
        configure(data.rule, destinations, data.can_send, n);
        if (data.rule) entries.append(node("h3", "Report history"));
        if (data.rule && !data.reports.length) entries.append(node("p", "No reports recorded. Refresh after the first check."));
      }
      entries.append(...data.reports.map(card));
      before = data.next_before;
      more.hidden = !before;
      notice.textContent = message;
    } catch (error) { fail(error, n); }
  }
  panel.ontoggle = () => {
    if (panel.open) load();
    else {
      ++generation;
      scope.replaceChildren();
      settings.replaceChildren();
      entries.replaceChildren();
      notice.textContent = "";
    }
  };
  scope.onchange = refresh.onclick = () => load();
  more.onclick = () => load("", true);
}
