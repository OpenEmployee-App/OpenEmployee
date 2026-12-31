const labels = {
  "browser.handoff_created": "Employee paused for private sign-in",
  "browser.private_step": "Private sign-in · contents hidden",
  "browser.handoff_returned": "Sign-in checked, control returned",
  "browser.navigation_blocked": "Private navigation stopped",
  "browser.handoff_expired": "Sign-in expired",
  "browser.handoff_revoked": "Sign-in stopped by reviewer",
  "browser.handoff_uncertain": "Sign-in needs an independent check",
  "browser.handoff_reviewed": "Result check recorded, task still paused",
  "browser.inspection_queued": "Portal inspection requested",
  "browser.matched": "Approved form recognized",
  "browser.needs_review": "Portal change needs review",
  "artifact.published": "File published",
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

export function taskActivity(node, events, title = "Recent activity") {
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
  history.append(node("summary", title), list);
  history.hidden = !list.childElementCount;
  return history;
}

export function browserSignIn({api, node, current, task, pendingRequests, refresh}) {
  const panel = node("section", "", "private-sign-in");
  const heading = node("h4", "Private sign-in");
  const body = node("div"), status = node("p");
  const path = "/tasks/" + task.id + "/browser-handoffs";
  panel.setAttribute("aria-label", "Private sign-in");
  panel.hidden = true;
  heading.tabIndex = -1;
  status.setAttribute("role", "status");
  panel.append(heading, status, body);
  let revision = 0;
  const showing = visit => current() && panel.isConnected && visit === revision;
  function button(text, action, style = "secondary") {
    const control = node("button", text, style);
    control.type = "button";
    control.onclick = action;
    return control;
  }
  async function write(visit, route, data) {
    if (!showing(visit) || pendingRequests.has(task.id)) return;
    const check = ++revision;
    body.replaceChildren();
    status.textContent = "Saving…";
    heading.focus();
    const request = api(route, {method:"POST", body:JSON.stringify(data)});
    pendingRequests.set(task.id, request);
    let confirmed = false;
    try {
      await request;
      confirmed = true;
    } catch {
      // A lost response may already have paused the employee. Read before another change.
    } finally {
      if (pendingRequests.get(task.id) === request) pendingRequests.delete(task.id);
    }
    if (!showing(check)) return;
    if (confirmed) await refresh();
    else {
      status.textContent = "The change wasn’t confirmed. Check the current task before trying again.";
      body.append(button("Check status", refresh));
    }
  }
  async function show() {
    const visit = ++revision;
    try {
      const result = await api(path);
      if (!showing(visit)) return;
      const {options, handoff, events} = result;
      if (result.task_id !== task.id || result.seat_id !== task.seat_id || result.task_revision !== task.revision) return;
      if (!options && !handoff && !events.some(item => item.event.startsWith("browser."))) return;
      panel.hidden = false;
      const actions = node("div", "", "request-choices");
      if (options || handoff) {
        const target = handoff || options;
        const origin = node("strong", target.origin);
        const time = node("time", new Date(target.expires_at).toLocaleString());
        time.dateTime = target.expires_at;
        const destination = node("p");
        destination.append(origin, " · ", target.expired ? "Expired " : "Expires ", time);
        body.append(destination);
      }
      if (handoff) {
        const route = "/browser-handoffs/" + handoff.id;
        if (handoff.state === "reconciliation") {
          status.textContent = "Submission uncertain. Check the original portal without signing in again.";
          body.append(node("p", "Publish a redacted result check in Task files, then select its exact revision. This does not restart the task."));
          const page = await api("/tasks/" + task.id + "/files");
          if (!showing(visit)) return;
          const select = node("select"), label = node("label", "Published result check");
          select.append(new Option("Choose the file you verified", ""));
          for (const file of page.items || []) {
            if (["team","requester"].includes(file.audience) && file.seat_id === task.seat_id) {
              select.append(new Option(file.label + " · " + file.id, file.id));
            }
          }
          if (select.options.length > 1) {
            label.append(select);
            body.append(label);
            const verify = button("Record result check", () => {
              if (select.value) write(visit, route + "/reconcile", {task_revision:task.revision, artifact_id:select.value});
            });
            verify.disabled = true;
            select.onchange = () => { verify.disabled = !select.value; };
            actions.append(verify);
          }
        } else {
          status.textContent = handoff.expired ? "Sign-in expired. Stop it to review the task."
            : handoff.state === "pending" ? "Employee paused. Waiting for the assigned person."
            : "Employee paused. The assigned person controls the private browser.";
          if (handoff.is_assigned && handoff.state === "pending" && !handoff.expired) {
            body.append(node("p", "Open this request on your managed workstation. Never paste a password or code into the task."),
              node("p", "Task: " + task.id), node("p", "Sign-in request: " + handoff.id));
          }
          actions.append(button("Stop private sign-in", () => write(visit, route + "/revoke", {})));
        }
      } else if (options) {
        body.append(node("p", options.role + " · " + options.capability + " · " + options.resource),
          node("p", "Pause this task and sign in on your managed workstation. Sign-in never approves a business action."));
        actions.append(button("Request private sign-in", () => write(visit, path, {
          id:crypto.randomUUID(), task_id:task.id, seat_id:task.seat_id, task_revision:task.revision,
          assigned_human:options.assigned_human, origin:options.origin, grant_digest:options.grant_digest,
          expires_at:options.expires_at, state:"pending"
        })));
      } else heading.textContent = "Portal activity";
      actions.append(button("Check status", refresh, "quiet"));
      body.append(actions, taskActivity(node, events, "Browser activity · past 7 days"));
    } catch (error) {
      if (!showing(visit)) return;
      panel.hidden = [401,403,404].includes(error.status);
      status.textContent = "Private sign-in status is unavailable. Check before continuing.";
      body.replaceChildren(button("Check status", refresh));
    }
  }
  queueMicrotask(() => { if (current() && panel.isConnected) show(); });
  return panel;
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
