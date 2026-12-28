const groups = [["identity", "Identity"], ["work", "Task activity"], ["company", "Company activity"]];
const title = key => groups.find(([value]) => value === key)?.[1] || "All categories";
const short = number => "#" + number;
const span = scope => short(scope.first_seq) + " through " + short(scope.last_seq) + " / " + title(scope.class);

export function retention({ node, request, supervision, current, expired, date }) {
  const api = "/enterprise/audit/retention";
  const panel = node("details", "", "audit-life"), body = node("div"), status = node("p", "", "notice");
  const reload = button("Refresh retention"), actions = node("div", "", "actions");
  let version = 0, dialog;
  status.setAttribute("role", "status");
  actions.append(reload);
  panel.append(node("summary", "Audit retention and holds"), actions, status, body);
  supervision.append(panel);
  const active = id => id === version && current() && panel.open;
  function button(text, style = "secondary") {
    const item = node("button", text, style);
    item.type = "button";
    return item;
  }
  function label(text, field) {
    const item = node("label", text);
    item.append(field);
    return item;
  }
  function amount(max = 36500) {
    const input = node("input");
    input.type = "number"; input.min = 1; input.max = max; input.step = 1;
    input.placeholder = "Keep indefinitely";
    return input;
  }
  function reference() {
    const field = node("input");
    field.required = true; field.maxLength = 64; field.pattern = "[a-zA-Z0-9_.\\/\\-]+";
    field.placeholder = "e.g. CASE-481"; field.title = "Use an opaque reference, without spaces or sensitive information.";
    return field;
  }
  function note(text, problem = false) {
    status.classList.toggle("error", problem);
    status.textContent = text;
  }
  function failure(err, id) {
    if (!active(id)) return;
    dialog?.close();
    if ([401, 402, 403].includes(err.status)) {
      body.replaceChildren();
      ++version;
      expired();
      return;
    }
    note(err.status === 422 ? "Check the reference and limits. A hold needs at least one retained event in its scope."
      : err.status === 409 ? "This review has expired or the rules changed. Refresh and review again."
      : "The change could not be confirmed. Refresh before retrying.", true);
    status.tabIndex = -1;
    status.focus();
  }
  function send(revision, change) {
    return request(api, { method: "POST", body: JSON.stringify({ revision, change }) });
  }
  function review(id, revision, heading, summary, change, accept, done, reason) {
    if (!active(id)) return;
    dialog?.close();
    const box = dialog = node("dialog", "", "usage-dialog retention-dialog");
    box.setAttribute("aria-label", heading);
    const form = node("form"), cancel = button("Back"), save = button(accept, "");
    save.type = "submit";
    const controls = node("div", "", "actions");
    controls.append(cancel, save);
    cancel.onclick = () => box.close();
    if (reason) form.append(label("Release reference", reason));
    form.append(controls);
    box.append(node("h3", heading), ...summary.map(s => node("p", s)), form);
    box.onclose = () => box.remove();
    panel.append(box);
    form.onsubmit = async e => {
      e.preventDefault();
      if (!active(id) || save.disabled) return;
      cancel.disabled = save.disabled = true;
      box.oncancel = e => e.preventDefault();
      try {
        const result = await send(revision, reason ? { ...change, reference: reason.value } : change);
        box.close();
        if (active(id)) await load(done(result));
      } catch (err) { failure(err, id); }
    };
    box.showModal();
    (reason || cancel).focus();
  }

  function rules(id, policy) {
    const form = node("form"), fields = node("div", "", "lifetimes"), inputs = {};
    const ref = reference(), submit = button("Review retention");
    submit.type = "submit";
    for (const [key, name] of groups) {
      inputs[key] = amount();
      inputs[key].value = policy[key + "_days"] ?? "";
      fields.append(label(name + " (days)", inputs[key]));
    }
    form.append(node("h3", "Retention periods"), node("p", "Leave a field blank to keep that category indefinitely. Task activity includes all task events. Identity includes other sign-in and directory events."), fields, label("Policy reference", ref), submit);
    form.onsubmit = e => {
      e.preventDefault();
      const change = { action: "policy", reference: ref.value };
      const summary = groups.map(([key, name]) => {
        const days = change[key + "_days"] = Number(inputs[key].value) || null;
        return name + ": " + (days ? days.toLocaleString() + " days" : "keep indefinitely");
      });
      summary.push("This applies to existing audit copies. After one hour, old records that are not held or awaiting delivery may be removed permanently from audit export.");
      review(id, policy.revision, "Change retention?", summary, change, "Save retention", () => "Retention policy saved.");
    };
    return form;
  }

  function createHold(id, policy, stats) {
    const form = node("form"), fields = node("div", "", "lifetimes");
    const category = node("select"), from = amount(Number.MAX_SAFE_INTEGER), through = amount(Number.MAX_SAFE_INTEGER);
    category.add(new Option("All categories", ""));
    for (const [key, name] of groups) category.add(new Option(name, key));
    from.required = through.required = true;
    from.placeholder = stats.first_seq || "First event";
    through.placeholder = stats.last_seq || "Last event";
    const ref = reference(), actor = node("input"), task = node("input");
    for (const field of [actor, task]) {
      field.placeholder = "Optional";
      field.pattern = "[A-Fa-f0-9]{8}([\\-][A-Fa-f0-9]{4}){3}[\\-][A-Fa-f0-9]{12}";
      field.title = "Enter a full identifier including hyphens.";
    }
    fields.append(label("First event", from), label("Last event", through), label("Category", category));
    const narrow = node("details"), match = node("div", "", "lifetimes");
    match.append(label("Actor ID", actor), label("Task ID", task));
    narrow.append(node("summary", "Limit to an actor or a task"), match);
    const submit = button("Review hold");
    submit.type = "submit";
    form.append(node("h3", "Preserve evidence"), node("p", "Choose events or enter their numbers. Include both ends of the range. A hold covers matching audit copies without granting new access."));
    if (!policy.review_required) {
      const picker = node("details"), items = node("div", "", "life-events");
      const older = button("Earlier events");
      let before, ticket = 0;
      picker.append(node("summary", "Find event numbers"), items, older);
      async function records() {
        const seq = ++ticket;
        older.hidden = true;
        items.setAttribute("aria-busy", "true");
        try {
          const rows = await request("/enterprise/audit?limit=20" + (before ? "&before=" + before : ""));
          if (!picker.open || seq !== ticket || !active(id)) return;
          for (const row of rows) {
            const heading = short(row.seq) + " / " + row.event;
            const item = node("article");
            item.append(node("strong", heading), node("small", date(row.at) + " / " + title(row.class)));
            const buttons = node("div", "", "actions");
            for (const [caption, start, end] of [["Just this event",true,true],["Start here",true,false],["End here",false,true]]) {
              const choose = button(caption);
              choose.setAttribute("aria-label", caption + " " + short(row.seq));
              choose.onclick = () => {
                if (start) from.value = row.seq;
                if (end) through.value = row.seq;
                if (start && end) category.value = row.class;
                (start ? from : through).focus();
              };
              buttons.append(choose);
            }
            item.append(buttons);
            items.append(item);
          }
          if (!items.childElementCount) items.append(node("p", "No retained events."));
          before = rows.at(-1)?.seq;
          older.hidden = rows.length < 20;
        } catch (err) {
          if (picker.open && seq === ticket) failure(err, id);
        } finally {
          if (seq === ticket) items.removeAttribute("aria-busy");
        }
      }
      picker.ontoggle = () => {
        if (picker.open) records();
        else { ++ticket; items.replaceChildren(); before = null; }
      };
      older.onclick = records;
      form.append(picker);
    }
    form.append(fields, narrow, label("Case reference", ref), submit);
    form.onsubmit = e => {
      e.preventDefault();
      const change = { action: "hold", reference: ref.value, first_seq: Number(from.value), last_seq: Number(through.value),
        class: category.value || null, actor_id: actor.value || null, task_id: task.value || null };
      if (change.first_seq > change.last_seq) { note("The first event must not follow the last one.", true); from.focus(); return; }
      review(id, policy.revision, "Place a hold?", describe(change).concat(
        "This preserves retained events until a reviewed release. Events that already expired cannot be recovered."),
        change, "Place hold", response => "Hold placed on " + response.result.records + " current records.");
    };
    return form;
  }
  function describe(hold) {
    const lines = [hold.reference + " / " + span(hold)];
    if (hold.actor_id) lines.push("Actor: " + hold.actor_id);
    if (hold.task_id) lines.push("Task: " + hold.task_id);
    return lines;
  }

  function listItem(hold, policy, id) {
    const item = node("article", "", "report-entry");
    item.append(node("strong", hold.reference), node("p", span(hold)));
    for (const extra of describe(hold).slice(1)) item.append(node("small", extra));
    item.append(node("small", "Placed " + date(hold.placed_at) + " by " + hold.placed_by));
    if (hold.released_at) {
      item.append(node("small", "Released " + date(hold.released_at) + " / " + hold.release_reference + " by " + hold.released_by));
    } else if (!policy.review_required) {
      const open = button("Review release");
      open.onclick = async () => {
        open.disabled = true;
        try {
          const { result } = await send(policy.revision, { action: "review", hold: hold.id });
          const lines = describe(hold);
          lines.push(result.records + " records currently match. Other holds and delivery obligations stay in effect.",
            "The next cleanup may permanently remove eligible audit copies.",
            (result.expires_at ? "Confirm before " + new Date(result.expires_at).toUTCString() : "Confirm within five minutes") +
            ". If the active license changes, review the hold again.");
          review(id, policy.revision, "Release this hold?", lines, { action: "release", review: result.review, hold: hold.id },
            "Release hold", () => "Hold released. Other protections still apply.", reference());
        } catch (err) { failure(err, id); }
        finally { open.disabled = false; }
      };
      item.append(open);
    }
    return item;
  }

  function display(id, { policy, summary: stats, holds, next_before }) {
    const totals = node("div", "", "totals");
    for (const [key, name] of [["retained","Retained"],["held","On hold"],["eligible","Eligible to expire"],["awaiting_delivery","Past term, unsent"],["retired","Expired"]]) {
      const item = node("div");
      item.append(node("span", name, "eyebrow"), node("strong", stats[key].toLocaleString()));
      totals.append(item);
    }
    body.append(totals, node("p", "Retention affects Enterprise audit copies only. It does not remove work history, receipts, backups or copies already delivered."));
    if (stats.last_seq) body.append(node("p", "Retained events: " + short(stats.first_seq) + " to " + short(stats.last_seq) + ". Counts can overlap."));
    if (policy.review_required) {
      const box = node("form", "", "restore-lock"), ref = reference(), confirm = button("Review resumption");
      confirm.type = "submit";
      box.append(node("strong", "Review required after restore"),
        node("p", "Export, delivery, hold release and cleanup are stopped. Verify changes since the backup, including missing holds and deletions, before resuming."),
        label("Restore review reference", ref), confirm);
      box.onsubmit = e => {
        e.preventDefault();
        review(id, policy.revision, "Resume audit operations?", ["Confirm the restored evidence and receiver obligations have been reconciled. Cleanup may begin immediately."],
          { action: "reconcile", reference:ref.value }, "Confirm resumption", () => "Audit operations resumed.");
      };
      body.append(box);
    }
    if (policy.reference) {
      body.append(node("p", "Policy: " + policy.reference + ". " + (!stats.owner_active ? "Cleanup paused. A current administrator must save the policy again." :
        policy.last_at ? "Last cleanup check: " + date(policy.last_at) + "." : "No cleanup has run yet.")));
    }
    const forms = node("div", "", "life-forms");
    forms.append(rules(id, policy), createHold(id, policy, stats));
    const bar = node("div", "", "actions"), released = button("Released holds"), open = button("Active holds");
    const list = node("div"), more = button("More holds");
    let before = next_before, past = false, ticket = 0;
    bar.append(open, released);
    open.disabled = true;
    body.append(forms, bar, list, more);
    function render(items, append) {
      if (!append) list.replaceChildren();
      list.append(...items.map(hold => listItem(hold, policy, id)));
      if (!list.childElementCount) list.append(node("p", past ? "No released holds." : "No active holds."));
      more.hidden = !before;
    }
    render(holds, false);
    async function show(previous, append = false) {
      const requestId = ++ticket;
      more.hidden = true;
      if (!append) list.replaceChildren();
      try {
        const data = await request(api + "?released=" + previous + (append ? "&before=" + before : ""));
        if (!active(id) || requestId !== ticket) return;
        if (data.policy.revision !== policy.revision) return load("The policy or holds changed. Showing current information.");
        before = data.next_before;
        past = previous;
        open.disabled = !past;
        released.disabled = past;
        render(data.holds, append);
      } catch (err) { failure(err, id); }
    }
    released.onclick = () => show(true);
    open.onclick = () => show(false);
    more.onclick = () => show(past, true);
  }

  async function load(message = "") {
    const id = ++version;
    dialog?.close();
    body.replaceChildren();
    note("Checking retention...");
    try {
      const data = await request(api);
      if (!active(id)) return;
      display(id, data);
      note(message);
    } catch (err) { failure(err, id); }
  }
  reload.onclick = () => load();
  panel.ontoggle = () => {
    if (panel.open) load();
    else { ++version; dialog?.close(); body.replaceChildren(); note(""); }
  };
}
