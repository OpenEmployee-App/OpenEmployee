const clock = new Intl.DateTimeFormat(undefined, {hour:"numeric",minute:"2-digit",second:"2-digit"});
const time = at => clock.format(new Date(at));
const date = at => new Date(at).toLocaleDateString(undefined,{month:"short",day:"numeric",year:"numeric"});
const purposes = {browser:"Browser work", code:"Code execution", desktop:"Desktop work",
  viewer:"Private preview", service:"Background service"};
const provider = {libvirt:"Linux", windows_attached:"Attached Windows session",
  windows_provisioned:"Windows", simulated:"Simulation"};

function duration(seconds) {
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return [minutes && minutes + (minutes === 1 ? " minute" : " minutes"),
    rest && rest + (rest === 1 ? " second" : " seconds")].filter(Boolean).join(" ");
}

function condition(record) {
  const attached = record.provider === "windows_attached";
  const busy = record.purposes.length > 0;
  const observed = Date.parse(record.observed_at);
  if (record.retired_until) {
    const expired = Date.parse(record.retired_until) <= observed;
    if (expired && record.archive_cleanup) {
      const notes = {
        pending: "The restore window closed. The controller still needs to confirm cleanup.",
        blocked: "Cleanup is on hold. Review open work, promises, and computer access.",
        manual: "An administrator needs to check the retained workspace. No cleanup was confirmed.",
        disposed: "The simulated disk was removed. Shared files and work history follow their own retention rules."
      };
      if (notes[record.archive_cleanup])
        return ["Archive expired", notes[record.archive_cleanup], record.archive_cleanup === "disposed" ? "quiet" : "warning"];
    }
    return expired
      ? ["Archive expired","The restore window closed on " + date(record.retired_until) + ". Contact an administrator about retained work.","warning"]
      : ["Archived","An administrator can restore this employee in a paused state before " +
          date(record.retired_until) + " at " + time(record.retired_until) + ".","quiet"];
  }
  if (!record.state) return ["Not started","No computer is assigned yet. Tasks that use connected apps can run without one.","quiet"];
  if (record.controller_connected !== true) {
    const prior = {running:"in use or ready", off:attached ? "released" : "asleep", starting:"starting", stopping:"stopping"};
    return ["Controller offline","Current state unknown. Last reported " + (prior[record.state] || "unavailable") +
      ". Ask an administrator to check the connection, then refresh.","warning"];
  }
  if (record.host_check_required) {
    const pending = record.state === "off" ? "" : attached
      ? "Session release is not confirmed. " : "Shutdown is not confirmed. ";
    return ["Host check required",pending + "Ask an administrator to check the workspace host, then refresh. Previous visits won’t resume.","warning"];
  }
  if (record.retry_after) {
    const when = Date.parse(record.retry_after) > observed ? "It can retry after " + time(record.retry_after) + "." : "A retry is due.";
    return ["Needs attention","The controller could not confirm " +
      (record.state === "starting" ? "startup. " : "shutdown. ") + when +
      " If this continues, contact an administrator.","warning"];
  }
  if (record.waiting_for_capacity)
    return ["Waiting for capacity","There is no room to start this computer yet. OpenEmployee checks again automatically. No need to resubmit the request.","waiting"];
  if (record.state === "off") {
    if (busy) return ["Waiting to start","A request is pending. Check again to see when the computer starts.","waiting"];
    return attached
      ? ["Released","OpenEmployee has released the Windows session. The company manages the computer's power.","quiet"]
      : ["Asleep",record.paused || record.disabled || record.release_pending
        ? "No active requests." : "No active requests. The computer starts when approved work needs it.","quiet"];
  }
  if (record.state === "starting")
    return ["Starting", "The controller is preparing the computer. Check again shortly.", "waiting"];
  if (record.state === "stopping")
    return [attached ? "Releasing session" : "Stopping",busy
      ? "A new request is waiting for this step to finish." : "Wait for the controller to confirm completion.","waiting"];
  if (record.state !== "running") return ["Status unavailable","Refresh to check the latest state.","warning"];
  if (busy) return ["Busy","The computer stays available while these requests are active."];
  if (!record.warm_seconds || (record.idle_until && Date.parse(record.idle_until) <= observed))
    return ["Running","Idle and ready " + (attached ? "to release the session." : "to sleep.") + " Refresh for confirmation."];
  const idle = record.idle_until
    ? "Idle. It can " + (attached ? "release the session" : "sleep") + " at " + time(record.idle_until) +
      ", or sooner if another computer needs space."
    : "No active requests. The controller has not recorded the idle time yet.";
  return ["Running", idle];
}

function employee(record) {
  if (record.retired_until) return "";
  if (record.disabled) return "This employee is disabled. Ask an administrator to review access.";
  if (record.release_pending) return "This employee is waiting for release approval.";
  if (record.paused) return "This employee is paused. Review open work before resuming from AI employees.";
  return "";
}

// Reinserting the summary during a toggle drops keyboard focus.
function clearContent(panel) {
  while (panel.childElementCount > 1) panel.lastElementChild.remove();
}

// Opening or refreshing this panel never reserves capacity. Remove old
// measurements before each read and discard responses after navigation.
function snapshot({api, node, seat, current, onChange}) {
  const card = node("section","","computer-card");
  card.setAttribute("aria-label","Computer for " + seat.name);
  const status = node("div","","computer-body");
  status.setAttribute("role","status");
  status.setAttribute("aria-atomic","true");
  const refresh = node("button","Refresh status","secondary");
  refresh.type = "button";
  refresh.setAttribute("aria-label","Refresh computer status for " + seat.name);
  const checked = node("time");
  const footer = node("div","","computer-footer");
  footer.append(checked, refresh);
  card.append(status,footer);
  async function load() {
    if (!current() || !card.isConnected || refresh.getAttribute("aria-disabled")==="true") return;
    refresh.setAttribute("aria-disabled","true");
    status.textContent = "Checking computer...";
    checked.textContent = "";
    try {
      const record = await api("/workspaces/" + encodeURIComponent(seat.id) + "/status");
      if (!current() || !card.isConnected) return;
      onChange?.(record);
      const [label, reason, tone] = condition(record);
      const heading = node("div","","computer-heading");
      const state = node("strong",label);
      state.dataset.tone = tone || "active";
      heading.append(state);
      const kind = provider[record.provider];
      if (kind) heading.append(node("span",kind,"computer-kind"));
      status.replaceChildren(heading);
      const pause = employee(record);
      if (pause) status.append(node("p", pause, "computer-pause"));
      if (record.provider === "simulated") status.append(node("p","Practice only. This is a simulated computer.","computer-practice"));
      status.append(node("p",reason));
      if (record.purposes.length && !record.host_check_required) {
        const requests = node("div","","computer-reasons");
        requests.append(node("small",record.state === "running" && record.controller_connected ? "Keeping it awake" : "Active requests"));
        const list = node("ul");
        for (const purpose of record.purposes) list.append(node("li",purposes[purpose] || "Other work"));
        requests.append(list);
        status.append(requests);
      }
      if (record.warm_seconds != null && !record.retired_until && !record.host_check_required)
        status.append(node("small",record.warm_seconds ? "Idle period: up to " + duration(record.warm_seconds) + "."
          : "No idle period. Compute can stop as soon as requests end."));
      if (record.retired_until && record.state == null)
        status.append(node("small","No computer was assigned."));
      else if (record.retired_until && record.state !== "off")
        status.append(node("small","Restore is unavailable until shutdown is confirmed."));
      checked.dateTime = record.observed_at;
      checked.textContent = "Checked " + time(record.observed_at);
    } catch (error) {
      if (!current() || !card.isConnected) return;
      const lost = [401,403,404].includes(error.status);
      if (lost) onChange?.(null);
      status.replaceChildren(node("strong","Status unavailable"),node("p",lost
        ? "Check that you still have owner access. Refresh the employee list to see current permissions."
        : "The computer could not be checked. Refresh to try again."));
    } finally {
      refresh.removeAttribute("aria-disabled");
    }
  }
  refresh.onclick = load;
  return {card, load};
}

export function computerPanel({api, node, seat, onChange}) {
  const panel = node("details","","computer-panel");
  const summary = node("summary","Computer status");
  summary.setAttribute("aria-label","Computer status for " + seat.name);
  panel.append(summary);
  panel.ontoggle = () => {
    clearContent(panel);
    if (!panel.open) return;
    const item = snapshot({api, node, seat, onChange, current:()=>panel.open && panel.isConnected});
    panel.append(item.card);
    item.load();
  };
  return panel;
}

function proofRow(node, job) {
  const states = {
    queued:"Waiting to start", running:"Running", done:"Finished", failed:"Failed",
    uncertain:"Result needs review", unconfirmed:"Result not confirmed", fenced:"Stopped before completion",
    matched:"Values match", different:"Values differ"
  };
  const row = node("li");
  const excel = job.result?.operation === "excel.compare";
  const label = excel ? "Spreadsheet comparison" : job.project_id ? "Project command" : "Code job";
  const head = node("div","","computer-heading");
  head.append(node("strong",label), node("span",states[job.state] || "Check result","badge"));
  row.append(head);
  if (["uncertain","unconfirmed"].includes(job.state)) row.append(node("p","Check the result before repeating this work."));
  if (excel) row.append(node("p",job.result.sheet + ": " + job.result.left_cell + " and " + job.result.right_cell));
  if (job.package_ids.length) {
    const count = job.package_ids.length;
    row.append(node("p", count + (count === 1 ? " approved package" : " approved packages")));
  }
  const record = node("details","","computer-record");
  record.append(node("summary","Technical details"),node("p","Job: " + job.id));
  if (job.project_id) record.append(node("p","Project: " + job.project_id));
  if (job.package_ids.length) record.append(node("p","Package IDs: " + job.package_ids.join(", ")));
  if (job.result) record.append(node("pre",JSON.stringify(job.result,null,2)));
  row.append(record);
  return row;
}

function closureReview({node, job, active, close}) {
  const box = node("div","","computer-closure");
  const review = node("button","Review task closure","secondary");
  review.type = "button";
  box.append(review);
  review.onclick = () => {
    if (!active() || !review.isConnected) return;
    const form = node("form");
    const explanation = node("p","The computer has stopped. Closing this task won’t repeat the work or verify a result. Open commitments stay open.");
    explanation.id = "closure-summary-" + job.id;
    const reason = node("label","Reason for closing");
    const note = node("textarea");
    note.required = true;
    note.autocomplete = "off";
    note.dir = "auto";
    note.rows = 3;
    const hint = node("small","","error");
    hint.setAttribute("role","status");
    hint.id = "closure-hint-" + job.id;
    note.setAttribute("aria-describedby",explanation.id + " " + hint.id);
    reason.append(note,hint);
    const confirm = node("label","","computer-confirm");
    const check = node("input");
    check.type = "checkbox";
    check.required = true;
    confirm.append(check,"I checked the work and couldn’t verify the result.");
    const actions = node("div","","computer-actions");
    const cancel = node("button","Cancel","secondary");
    cancel.type = "button";
    cancel.onclick = () => {
      box.replaceChildren(review);
      review.focus();
    };
    const submit = node("button","Close without a result");
    submit.type = "submit";
    actions.append(cancel,submit);
    const valid = () => {
      const text = note.value.trim();
      const tooLong = new TextEncoder().encode(text).length > 2000;
      hint.textContent = tooLong ? "Shorten your reason to 2,000 bytes or less." : "";
      note.setAttribute("aria-invalid",String(tooLong));
      submit.disabled = tooLong || !text || !check.checked;
      return !submit.disabled;
    };
    form.oninput = valid;
    form.onsubmit = event => {
      event.preventDefault();
      if (!active() || !form.isConnected || !valid()) return;
      const {task_revision, computer_generation} = job.closure_review;
      close(job.id,{task_revision,computer_generation,note:note.value.trim(),confirm_unverified:true});
    };
    form.append(explanation,reason,confirm,actions);
    box.replaceChildren(form);
    valid();
    note.focus();
  };
  return box;
}

export function workspaceEvidence({api, node, task, current, seat, close}) {
  const panel = node("details","","computer-evidence");
  const summary = node("summary","Workspace evidence");
  panel.append(summary);
  let generation = 0;
  panel.ontoggle = async () => {
    const ticket = ++generation;
    clearContent(panel);
    if (!panel.open) return;
    const active = () => current() && panel.open && panel.isConnected && ticket === generation;
    let invalid = false;
    const proof = node("div","Checking task records...");
    const heading = node("h4","Work on this task");
    panel.append(heading,proof);
    function showComputer() {
      const employee = seat || {id:task.seat_id,name:"this AI employee"};
      const view = snapshot({api, node, seat:employee, current:active, onChange:record => {
        if (!record) {
          ++generation;
          const focused = panel.contains(document.activeElement);
          clearContent(panel);
          const notice = node("p","Reopen the task to check your access.","notice error");
          notice.tabIndex = -1;
          notice.setAttribute("role","alert");
          panel.append(notice);
          if (focused) notice.focus();
        } else if (record.state !== "off" || record.purposes.length || record.retry_after) {
          invalid = true;
          for (const control of panel.querySelectorAll(".computer-closure")) {
            const focused = control.contains(document.activeElement);
            const notice = node("p","The computer changed. Reopen the evidence to check if this task can still be closed.","notice");
            notice.tabIndex = -1;
            notice.setAttribute("role","status");
            control.replaceWith(notice);
            if (focused) notice.focus();
          }
        }
      }});
      heading.before(node("h4",seat ? seat.name + "'s computer" : "Employee computer"),
        node("p","Current status across all tasks for this AI employee."),view.card);
      return view.load();
    }
    const status = seat?.can_inspect_workspace ? showComputer() : null;
    try {
      const records = await api("/tasks/" + encodeURIComponent(task.id) + "/workspace-proof");
      if (!active()) return;
      // A restored owner can receive a fresh review before the directory refreshes.
      if (records.some(job => job.closure_review)) {
        await (status || showComputer());
        if (!active()) return;
      }
      if (!records.length) proof.replaceChildren(node("p","No code or spreadsheet jobs recorded for this task."));
      else {
        const list = node("ul","","entries");
        for (const job of records) {
          const row = proofRow(node,job);
          const grant = job.closure_review;
          if (!invalid && task.state === "waiting" && job.state === "uncertain" && grant &&
              Number.isSafeInteger(grant.task_revision) && grant.task_revision > 0 &&
              grant.task_revision === task.revision && Number.isSafeInteger(grant.computer_generation) &&
              grant.computer_generation > 0) {
            row.append(closureReview({node,job,active,close}));
          }
          list.append(row);
        }
        proof.replaceChildren(list);
      }
    } catch (error) {
      if (!active()) return;
      clearContent(panel);
      panel.append(node("p",[401,403,404].includes(error.status)
        ? "You no longer have access to this evidence. Reopen the task to check your access."
        : "Could not load task evidence. Close and reopen this section to try again.","notice error"));
    }
  };
  return panel;
}
