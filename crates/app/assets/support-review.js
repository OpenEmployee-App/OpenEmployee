const exact = (value, keys) => value && typeof value === "object" && !Array.isArray(value)
  && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
const number = id => Number.isSafeInteger(id) && id > 0;
const uuid = id => typeof id === "string" && /^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(id);
const stamp = value => typeof value === "string"
  && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)$/.test(value)
  && Number.isFinite(Date.parse(value));

// Never fold unfamiliar arguments into the public-reply summary.
export function zendeskReply({capability, target, arguments:args}) {
  if (capability !== "support.case.reply" || !exact(target, ["connection","resource"])
      || !uuid(target.connection) || typeof target.resource !== "string"
      || !/^[1-9]\d*\/[1-9]\d*$/.test(target.resource)
      || !exact(args, ["workflow","updated_stamp","body"]) || !stamp(args.updated_stamp)
      || typeof args.body !== "string" || !args.body || args.body.trim() !== args.body
      || new TextEncoder().encode(args.body).length > 2048 || args.body.includes("  ")
      || /[\p{Bidi_Control}\p{Cc}\u200b-\u200d\u2028\u2029{}<>@\[\]*\x60]/u.test(args.body)) return;
  const w = args.workflow;
  if (!exact(w, ["agent_id","requester_id","public_audience_verified"])
      || !number(w.agent_id) || !number(w.requester_id) || w.agent_id === w.requester_id
      || w.public_audience_verified !== true) return;
  const [organization, ticket] = target.resource.split("/");
  if (!number(Number(organization)) || !number(Number(ticket))) return;
  return {organization, ticket, requester:w.requester_id, agent:w.agent_id, body:args.body, version:args.updated_stamp};
}

export function verifiedZendeskReply(receipt) {
  const e = receipt.evidence;
  if (receipt.zendesk_reply !== true || receipt.verified !== true
      || !exact(e, ["ticket","requester_id","agent_id","public","comment_id","audit_id","body_sha256","updated_stamp","applied_attempt"])
      || !exact(e.ticket, ["id","organization_id","updated_at"]) || !stamp(e.ticket.updated_at) || !stamp(e.updated_stamp)
      || ![e.ticket.id,e.ticket.organization_id,e.requester_id,e.agent_id,e.comment_id,e.audit_id].every(number)
      || e.agent_id === e.requester_id || Date.parse(e.ticket.updated_at) < Date.parse(e.updated_stamp)
      || e.public !== true || !uuid(e.applied_attempt) || e.applied_attempt !== receipt.attempt_id
      || typeof e.body_sha256 !== "string" || !/^[a-f0-9]{64}$/.test(e.body_sha256)) return;
  return e;
}

// A reviewed pairing of two independent records. Never infer a customer
// identity, send a reply or mark a task complete from the message.
export function supportReview({api, node, current, task, receipts}) {
  const box = node("details", "", "mail-evidence support-review");
  const title = node("summary", "Customer confirmation");
  const status = node("p", "", "notice");
  status.setAttribute("role", "status");
  status.tabIndex = -1;
  const panel = node("div");
  box.append(title, status, panel);
  const url = "/tasks/" + encodeURIComponent(task.id) + "/support-review";
  const stamp = value => new Date(value).toLocaleString();
  const button = (name, click) => {
    const control = node("button", name, "secondary");
    control.type = "button";
    control.onclick = click;
    return control;
  };
  let turn = 0;
  async function read(before = "", save = null) {
    const ticket = ++turn;
    const active = () => turn === ticket && box.open && box.isConnected && current();
    const focused = panel.contains(document.activeElement);
    panel.replaceChildren();
    status.classList.remove("error");
    if (!active()) { status.textContent = ""; return; }
    status.textContent = save ? "Recording review..." : "Checking both sources...";
    if (focused) status.focus();
    try {
      const item = await api(url + (before ? "?before=" + encodeURIComponent(before) : ""),
        save ? {method:"POST", body:JSON.stringify(save)} : {});
      if (!active()) return;
      const t = item.ticket, m = item.message;
      if (item.case_task !== task.id || item.revision !== task.revision ||
          !receipts.some(r => r.attempt_id === t.attempt && r.verified) ||
          (save && (!item.checked_at || m?.task_id !== save.mail_task || item.digest !== save.digest))) {
        throw new Error("Refresh required");
      }
      status.textContent = "";
      panel.append(node("strong", t.label + " / Ticket #" + t.number + " / " + t.status),
        node("p", "Organization " + t.organization + " · Checked " + stamp(t.observed_at)));
      if (!m) {
        panel.append(node("p", "No eligible reply between the start of this task and the latest ticket check."));
        return;
      }
      panel.append(node("strong", m.subject || "(No subject)"),
        node("p", m.mailbox + " · " + stamp(m.received_at)),
        node("p", "Unverified sender: " + (m.unverified_sender || "Unknown")),
        node("pre", m.excerpt || "No excerpt available."));
      if (item.checked_at) {
        status.textContent = "Reviewer confirmed the match on " + stamp(item.checked_at) + ".";
        return;
      }
      const actions = node("div", "", "mail-controls");
      if (item.digest) {
        const form = node("form");
        const check = text => {
          const label = node("label"), input = node("input");
          input.type = "checkbox";
          input.required = true;
          label.append(input, document.createTextNode(" " + text));
          const line = node("p");
          line.append(label);
          form.append(line);
          return input;
        };
        const sender = check("I verified the sender independently and matched this reply to organization " +
          t.organization + ", ticket #" + t.number + ".");
        const fix = check("The customer confirms the fix in this reply.");
        const submit = node("button", "Record confirmation");
        submit.type = "submit";
        actions.append(submit);
        form.append(actions);
        form.onsubmit = event => {
          event.preventDefault();
          if (active() && sender.checked && fix.checked) read("", {
            mail_task:m.task_id, digest:item.digest, checked_sender_and_case:true, confirmed_fix:true
          });
        };
        panel.append(form);
      } else {
        panel.append(node("p", "This message lacks complete sender or reply details."), actions);
      }
      if (item.older) actions.append(button("Earlier reply", () => read(m.task_id)));
      if (before) actions.append(button("Most recent reply", () => read()));
    } catch (error) {
      if (!active()) return;
      panel.replaceChildren();
      status.classList.add("error");
      if (save && error.status === 409) {
        status.textContent = "This reply could not be confirmed for this ticket.";
        panel.append(button("Review available replies", () => read()));
        return;
      }
      status.textContent = [401,403,404,409].includes(error.status)
        ? "The case, reply or access changed. Refresh the task."
        : save ? "Save not confirmed. Check the current record before trying again."
          : "Could not confirm both sources. Refresh the task.";
      if (![401,403,404].includes(error.status)) panel.append(button("Check current record", () => read()));
    } finally {
      if (focused && active() && document.activeElement === status && !status.textContent) title.focus();
    }
  }
  box.ontoggle = () => read();
  return box;
}
