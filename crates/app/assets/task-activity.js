const labels = {
  "task.assigned": "Task assigned",
  "task.routed": "Assignment routed",
  "task.procedure_watch": "Idle check found a changed procedure",
  "task.commitment_watch": "Idle check found a commitment due for follow-up",
  "task.revised": "Request updated",
  "task.transferred": "Assignment transferred",
  "task.waiting": "Scheduled to resume",
  "task.canceled": "Task canceled",
  "task.manually_closed": "Closed without verification",
  "task.outcome_verified": "Outcome verified",
  "task.claimed": "Work picked up",
  "task.held": "Work put on hold",
  "task.yielded": "Paused for another task",
  "task.corrected": "Correction recorded",
  "task.retry_requested": "Another attempt requested",
  "task.report_retry_requested": "New report requested from existing proof",
  "task.help_requested": "Help requested",
  "task.human_review_requested": "Human review requested",
  "task.outcome_proposed": "Outcome ready for review",
  "lease.expired": "Work session expired",
  "effect.proposed": "Action proposed",
  "effect.waiting_approval": "Approval requested",
  "effect.approved": "Action approved",
  "effect.previewed": "Previewed without sending",
  "effect.dispatch_journaled": "Attempt recorded",
  "effect.rejected": "Action not sent",
  "effect.uncertain": "Action could not be confirmed",
  "effect.reconciliation_requested": "Result check requested",
  "effect.reconciled": "Result confirmed by checking the original",
  "effect.verified": "Action verified"
};

export function taskActivity(node, events) {
  const history = node("details", "", "task-activity");
  const list = node("ol");
  let day = "";
  for (const {event, at} of events) {
    if (!Object.hasOwn(labels, event)) continue;
    const date = new Date(at);
    const localDay = date.toLocaleDateString(undefined, {dateStyle:"long"});
    const time = node("time", date.toLocaleTimeString(undefined, {timeStyle:"medium"}));
    time.dateTime = at;
    time.title = date.toLocaleString();
    time.setAttribute("aria-label", time.title);
    const row = node("li");
    if (localDay !== day) {
      day = localDay;
      row.append(node("strong", day));
    }
    const step = node("div");
    step.append(node("span", labels[event]), time);
    row.append(step);
    list.append(row);
  }
  history.append(node("summary", "Recent activity"), list);
  history.hidden = !list.childElementCount;
  return history;
}

export function taskDiagnostics({api, node, current, task, employee}) {
  const panel = node("details", "", "run-diagnostics");
  const heading = node("summary", "Run diagnostics");
  const capture = node("div"), notice = node("p"), saved = node("p");
  const path = "/seats/" + task.seat_id + "/diagnostics";
  const trace = "/tasks/" + task.id + "/diagnostics?seat=" + task.seat_id;
  const download = node("button", "Download task events", "secondary");
  notice.setAttribute("role", "status");
  saved.setAttribute("role", "status");
  download.type = "button";
  panel.append(heading, notice, capture,
    node("p", "Download the last 500 captured events for this task. Event names and times only."), download, saved);
  let visit = 0, expiry, request = 0;
  const open = id => current() && panel.isConnected && panel.open && id === visit;
  function button(text, action, style = "secondary") {
    const control = node("button", text, style);
    control.type = "button";
    control.onclick = action;
    return control;
  }
  async function read(id, message = "") {
    const check = ++request;
    clearTimeout(expiry);
    capture.replaceChildren();
    notice.textContent = "Checking capture...";
    try {
      const {active} = await api(path);
      if (!open(id) || request !== check) return;
      notice.textContent = message;
      const name = employee || "this AI employee";
      const actions = node("div", "", "capture-actions");
      if (active) {
        const end = new Date(active.expires_at);
        const until = node("time", end.toLocaleString(undefined, {dateStyle:"medium", timeStyle:"medium"}));
        until.dateTime = active.expires_at;
        const label = node("p", "Capturing all tasks for " + name + " until ");
        label.append(until, ".");
        capture.append(label);
        actions.append(button("Stop capture", () => change(id, check, active)));
        expiry = setTimeout(() => {
          if (open(id) && check === request) read(id);
        }, Math.max(1000, end - Date.now()));
      } else {
        const label = node("label", "Duration");
        const duration = node("select");
        for (const minutes of [1, 5, 10, 15, 30]) {
          duration.append(new Option(minutes + (minutes === 1 ? " minute" : " minutes"), minutes));
        }
        duration.value = "5";
        label.append(duration);
        capture.append(node("p", "Capture events for all tasks handled by " + name + "."));
        actions.append(label, button("Start capture", () => change(id, check, null, Number(duration.value)), ""));
      }
      actions.append(button("Refresh status", () => read(id), "quiet"));
      capture.append(actions);
    } catch (error) {
      if (!open(id) || request !== check) return;
      if ([403,404].includes(error.status)) {
        notice.textContent = message ? "Capture controls are no longer available." : "";
        return;
      }
      notice.textContent = "Capture status is unavailable. Check it before making another change.";
      capture.append(button("Check capture status", () => read(id)));
    }
  }
  async function change(id, check, active, minutes) {
    if (!open(id) || request !== check) return;
    const change = ++request;
    clearTimeout(expiry);
    capture.replaceChildren();
    notice.textContent = active ? "Stopping capture..." : "Starting capture...";
    heading.focus();
    let message;
    try {
      await api(path, active
        ? {method:"DELETE", headers:{"If-Match":'"' + active.id + '"'}}
        : {method:"POST", headers:{"If-None-Match":"*"}, body:JSON.stringify({minutes})});
      message = active ? "Capture stopped. Earlier events remain available." : "Capture started.";
    } catch (error) {
      message = error.status === 412 ? "Capture changed. Check the new status."
        : "The change wasn't confirmed. Check the current status below.";
    }
    if (open(id) && request === change) await read(id, message);
  }
  download.onclick = async () => {
    const id = visit;
    if (!open(id) || download.disabled) return;
    download.disabled = true;
    saved.textContent = "Checking task events...";
    try {
      let tag;
      const report = await api(trace, {}, headers => { tag = headers.get("ETag"); });
      if (!open(id)) return;
      if (!tag || report.task_id !== task.id || !Array.isArray(report.events)) throw new Error();
      await api(trace, {method:"HEAD", headers:{"If-Match":tag}});
      if (!open(id)) return;
      if (!report.events.length) {
        saved.textContent = "No events captured for this task on this AI employee.";
        return;
      }
      const link = node("a");
      link.href = URL.createObjectURL(new Blob([JSON.stringify(report)], {type:"application/json"}));
      link.download = "run-diagnostics.json";
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 30000);
      saved.textContent = "Task events downloaded.";
    } catch (error) {
      if (open(id)) saved.textContent = [403,404].includes(error.status)
        ? "Task events are no longer available. Check the assignment and source access."
        : "Could not verify these events. Try downloading again.";
    } finally {
      if (open(id)) download.disabled = false;
    }
  };
  panel.ontoggle = () => {
    ++visit;
    clearTimeout(expiry);
    download.disabled = false;
    notice.textContent = saved.textContent = "";
    capture.replaceChildren();
    if (panel.open) read(visit);
  };
  return panel;
}
