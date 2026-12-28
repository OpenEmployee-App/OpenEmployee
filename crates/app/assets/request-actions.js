// The server names available actions. A stale page never decides whether an
// existing request can still change or a new assignment is necessary.
export function requestActions({api, node, current, result, pendingRequests, taskState, icon, employee, open, saved}) {
  const {task, request_actions:actions} = result;
  const panel = node("div", "", "request-actions");
  const links = node("div", "", "request-links");
  const choices = node("div", "", "request-choices");
  const button = (label, click, style = "quiet") => {
    const el = node("button", label, style);
    el.type = "button";
    el.onclick = click;
    return el;
  };
  const seen = new Set();
  function linkButton(link) {
    const label = link.original ? "Original request" : link.conflicting_evidence ? "Conflicting evidence reported" : "Follow-up";
    const caption = actions.links.length > 1 && !link.original
      ? (link.conflicting_evidence ? "Dispute" : "Follow-up") + " · " + link.task_id.slice(-8) : label;
    const visit = button(caption, () => open(link.task_id), "quiet request-link");
    seen.add(link.task_id);
    visit.setAttribute("aria-label", "Open " + caption.toLowerCase() + " · " + seen.size);
    visit.append(taskState(link.state), icon("next"));
    if (link.conflicting_evidence && !link.original) visit.prepend(icon("review"));
    return visit;
  }
  links.append(...actions.links.map(linkButton));
  let cursor = actions.next_before;
  if (cursor) {
    const more = button("Earlier follow-ups", async () => {
      if (!current() || more.getAttribute("aria-disabled") === "true") return;
      more.setAttribute("aria-disabled", "true");
      try {
        const page = await api("/tasks/" + task.id + "/follow-ups?before=" + encodeURIComponent(cursor));
        if (!current()) return;
        if (!page.links.length || page.links.some(link => seen.has(link.task_id))) {
          open(task.id);
          return;
        }
        const earlier = page.links.map(linkButton);
        more.before(...earlier);
        cursor = page.next_before;
        if (!cursor) more.remove();
        if (links.isConnected) earlier[0].focus();
      } catch (error) {
        if (!current()) return;
        const unavailable = [401,403,404].includes(error.status);
        const retry = button("Refresh task", () => open(task.id), "secondary");
        const target = unavailable ? document.getElementById("detail") : links;
        if (unavailable) target.replaceChildren();
        else more.remove();
        target.append(node("p", unavailable ? "The task or your access changed."
          : "Could not load earlier follow-ups.", "notice error"), retry);
        retry.focus();
      } finally {
        more.removeAttribute("aria-disabled");
      }
    });
    links.append(more);
  }
  const specs = {
    edit: ["Edit request", "Save changes", "The employee will restart from your updated instructions.", "Request updated."],
    cancel: ["Cancel request", "Confirm cancellation", "Cancel this request? The employee will stop working on it.", "Request canceled."],
    close: ["Close task", "Close without verification", "Open commitments stay due. Closing does not confirm the outcome.", "Task closed without verification."],
    follow: ["Request follow-up", "Assign follow-up", "Only your new instructions go to the employee. The original task stays as it is.", "Follow-up assigned."]
  };
  function action(kind) {
    const trigger = button(specs[kind][0], () => edit(kind,trigger), kind === "close" ? "secondary" : "quiet");
    trigger.dataset.action = kind;
    return trigger;
  }
  if (actions.edit) choices.append(action("edit"));
  if (actions.cancel) choices.append(action("cancel"));
  if (actions.follow_up) choices.append(action("follow"));
  panel.append(links,choices);

  function edit(kind, trigger) {
    if (!current() || pendingRequests.has(task.id)) return;
    const [heading, submit, hint, success] = specs[kind];
    const form = node("form", "", "request-editor");
    const input = node("input"), note = node("textarea"), conflict = node("input");
    const editing = kind === "edit", follow = kind === "follow";
    const key = follow ? crypto.randomUUID() : null;
    const title = node("h4", heading);
    title.id = "request-editor-title";
    form.setAttribute("aria-labelledby",title.id);
    form.append(title,node("small", hint));
    const field = (text, el) => {
      const label = node("label",text);
      label.append(el);
      form.append(label);
    };
    if (editing || follow) {
      Object.assign(input, {required:true, autocomplete:"off", maxLength:220, value:editing ? task.title : ""});
      if (follow && employee) form.append(node("strong","Assign to " + employee));
      field("Task title", input);
    }
    if (kind !== "cancel") {
      Object.assign(note, {required:true, rows:4, maxLength:kind === "close" ? 2000 : 16384,
        value:editing ? result.instructions || "" : ""});
      field(kind === "close" ? "Reason for closing" : "Instructions", note);
    }
    if (follow) {
      conflict.type = "checkbox";
      const flag = node("label", "", "request-conflict");
      flag.append(conflict,"New evidence conflicts with the original result");
      form.append(flag);
    }
    const back = button(kind === "cancel" ? "Keep request" : "Back", () => {
      if (pendingRequests.has(task.id)) return;
      panel.replaceChildren(links,choices);
      trigger.focus();
    }, "secondary");
    const save = node("button", submit);
    save.type = "submit";
    const row = node("div", "", "request-buttons");
    row.append(back,save);
    const status = node("p", "", "notice");
    status.setAttribute("role","status");
    status.tabIndex = -1;
    form.append(row,status);
    panel.replaceChildren(form);
    (kind === "cancel" ? back : kind === "close" ? note : input).focus();
    form.onsubmit = async event => {
      event.preventDefault();
      if (!current() || pendingRequests.has(task.id) || save.disabled) return;
      const title = input.value.trim(), instructions = note.value.trim();
      for (const el of [input,note]) {
        if (!el.required) continue;
        const value = el.value.trim();
        if (!value || new TextEncoder().encode(value).length > el.maxLength) {
          status.textContent = !value ? "Enter a value." : "Shorten this field to continue.";
          el.focus();
          return;
        }
      }
      const body = {revision:task.revision};
      if (follow) Object.assign(body,{title,instructions,seat_id:task.seat_id,conflicting_evidence:conflict.checked});
      else if (editing) Object.assign(body,{kind:"revise",title,input:{request:instructions}});
      else if (kind === "close") Object.assign(body,{kind,note:instructions});
      else body.kind = kind;
      for (const el of form.elements) el.disabled = true;
      status.textContent = "Saving…";
      status.focus();
      const write = api("/tasks/" + encodeURIComponent(task.id) + (follow ? "/follow-ups" : "/change"),
        {method:"POST",headers:follow ? {"Idempotency-Key":key} : {},body:JSON.stringify(body)});
      pendingRequests.set(task.id, write);
      let response;
      try {
        response = await write;
      } catch (error) {
        if (!current()) return;
        const denied = [401,403,404].includes(error.status);
        status.textContent = denied ? "The task or your access changed."
          : error.status === 409 ? "The task changed. Check the current request before editing."
          : "Could not confirm the change. Check this task before submitting again.";
        status.classList.add("error");
        const check = button("Check task", () => open(task.id), "secondary");
        if (denied) document.getElementById("detail").replaceChildren(status,check);
        else form.replaceChildren(status,check);
        status.focus();
        return;
      } finally {
        if (pendingRequests.get(task.id) === write) pendingRequests.delete(task.id);
      }
      if (current()) await saved(follow ? response.id : task.id, success);
    };
  }
  return {panel,close:actions.close ? action("close") : null};
}
