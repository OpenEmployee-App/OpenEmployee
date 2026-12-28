export function mailEvidence({ api, node, task }) {
  const box = node("details", "", "mail-evidence");
  const body = node("div");
  body.setAttribute("role", "status");
  box.append(node("summary", "Email evidence"), body);
  let revision = 0;
  box.ontoggle = async () => {
    const ticket = ++revision;
    body.replaceChildren();
    if (!box.open) return;
    const current = () => revision === ticket && box.open && box.isConnected;
    body.textContent = "Checking source access...";
    try {
      const item = await api("/tasks/" + task.id + "/mail-evidence");
      if (!current()) return;
      body.replaceChildren(node("p", "The sender is unverified. This message cannot approve actions.", "badge"),
        node("strong", item.subject || "(No subject)"),
        node("p", "From: " + (item.unverified_sender || "Unknown")),
        node("p", "Received: " + item.received_at),
        node("pre", item.excerpt || "No excerpt available."));
    } catch (error) {
      if (current()) body.replaceChildren(node("p", error.message, "error"));
    }
  };
  return box;
}

export function mailDesk({ api, byId, node }) {
  const panel = byId("mail"), picker = byId("mail-picker"), detail = byId("mail-detail");
  const notice = byId("mail-notice"), refresh = byId("refresh-mail");
  let revision = 0, selection = "", busy = false;
  const date = value => value ? new Date(value).toLocaleString() : "Never";
  const path = id => "/connections/" + id + "/mail-intake";

  function clear() {
    revision++;
    selection = "";
    busy = false;
    refresh.disabled = false;
    panel.hidden = true;
    for (const part of [picker, detail, notice]) part.replaceChildren();
  }

  function say(text, error = false) {
    notice.textContent = text;
    notice.classList.toggle("error", error);
  }

  function field(target, name, control) {
    const label = node("label", name);
    label.append(control);
    target.append(label);
    return control;
  }

  // Load only the current company's first page. A later page appends options
  // without changing the operator's selection or discarding an in-progress form.
  async function choices(container, title, url, describe, changed, initial = "") {
    const select = field(container, title, node("select"));
    const more = node("button", "Load more", "secondary");
    const items = new Map();
    select.required = true;
    select.add(new Option("Choose " + title.toLowerCase(), ""));
    select.onchange = () => changed(items.get(select.value));
    more.type = "button";
    more.hidden = true;
    container.append(more);
    async function load(before) {
      more.disabled = true;
      try {
        const response = await api(url + (before ? "?before=" + before : ""));
        if (!select.isConnected) return;
        for (const item of response.items) {
          if (items.has(item.id)) continue;
          items.set(item.id, item);
          select.add(new Option(describe(item), item.id));
        }
        more.hidden = !response.next_before;
        more.onclick = () => load(response.next_before).catch(error => {
          if (select.isConnected) say(error.message, true);
        });
      } finally { more.disabled = false; }
    }
    await load();
    if (!select.isConnected) return;
    if (!items.size) return false;
    if (items.has(initial)) {
      select.value = initial;
      await changed(items.get(initial));
    }
    return true;
  }

  async function update(item, action, binding, body) {
    if (busy) return;
    const current = ++revision;
    busy = true;
    for (const control of panel.querySelectorAll("input, select, button")) control.disabled = true;
    try {
      const suffix = { enable: "", pause: "/pause", resume: "/resume", remove: "" }[action];
      const target = path(item.id) + (binding ? "/" + binding : "") + suffix;
      await api(target, { method: action === "remove" ? "DELETE" : "POST",
        body: body && JSON.stringify(body) });
      if (current !== revision) return;
      const messages = { enable: "Mailbox enabled.", resume: "Polling resumed.",
        pause: "Polling paused.", remove: "Mailbox access removed." };
      await inspect(item, messages[action]);
    } catch (error) {
      if (current === revision) say(error.message + " Refresh inboxes to check the current binding.", true);
    } finally {
      if (selection === item.id) {
        busy = false;
        refresh.disabled = false;
        for (const control of picker.querySelectorAll("select, button")) control.disabled = false;
      }
    }
  }

  function health(item, status) {
    const box = node("article");
    const heading = node("header", "", "tool-heading"), facts = node("dl", "", "mail-facts");
    const state = !item.enabled ? "Connection revoked" : status.paused ? "Polling paused" :
      status.seat_paused ? "AI employee paused" : "Polling enabled";
    const badge = node("span", state, "badge");
    if (!item.enabled || status.paused || status.seat_paused) badge.classList.add("tool-attention");
    heading.append(node("h3", status.seat_name), badge);
    const fact = (name, value) => {
      const column = node("div");
      column.append(node("dt", name), node("dd", value));
      facts.append(column);
    };
    fact("Duty", status.duty);
    fact("Last successful check", date(status.last_success));
    if (item.enabled && !status.paused && !status.seat_paused) fact("Next check", date(status.next_poll));
    fact("Lookback", status.lookback_hours + " hours");
    fact("Rescans", String(status.resyncs));
    box.append(heading, facts);
    if (status.last_resync) box.append(node("p", "Last rescan: " + date(status.last_resync) +
      ". Check for missed mail before " + date(status.lower_bound) + "."));
    if (item.enabled && !status.paused && !status.seat_paused) {
      if (Date.now() - Date.parse(status.next_poll) > 120000) {
        box.append(node("p", "Check that the mail poller is running.", "error"));
      }
    }
    const reasons = {
      authorization: "Check the approving admin, seat and company rules.",
      unauthorized: "Check the connection credential and mailbox permissions.",
      throttled: "Waiting for the provider's retry window.",
      unavailable: "The provider did not respond in time.",
      invalid_response: "The response could not be verified. The page was not imported.",
      expired_cursor: "The provider's sync position expired. Check the lookback window.",
      page_limit: "20 pages imported. Review the volume before continuing.",
      restore: "Restored from backup. Verify mailbox access before resuming."
    };
    if (status.last_failure) box.append(node("p", reasons[status.last_failure] || "Check the mailbox connection.", "error"));
    const actions = node("div", "", "mail-controls");
    if (item.enabled) {
      const toggle = node("button", status.paused ? "Resume polling" : "Pause polling");
      toggle.onclick = () => update(item, status.paused ? "resume" : "pause", status.id);
      actions.append(toggle);
    }
    const remove = node("button", "Remove access", "secondary");
    remove.onclick = () => {
      if (confirm("Remove access to " + item.label + "? Pending tasks will lose this source, even if you reconnect it.")) {
        update(item, "remove", status.id);
      }
    };
    actions.append(remove);
    box.append(actions);
    detail.append(box);
  }

  async function configure(item) {
    const form = node("form"), options = node("div", "", "mail-destination");
    form.append(options);
    detail.append(node("h3", "Route incoming mail"),
      node("p", "Each message creates a private task. Senders cannot assign work or approve actions."), form);
    const found = await choices(options, "AI employee", path(item.id) + "/choices",
      seat => seat.name + " / " + seat.team, seat => {
        form.replaceChildren(options);
        form.onsubmit = event => event.preventDefault();
        if (!seat) return;
        const duty = field(form, "Duty", node("select"));
        for (const d of seat.duties) duty.add(new Option(d.id, d.id));
        const scope = node("div", "", "mail-scope");
        scope.setAttribute("aria-live", "polite");
        duty.onchange = () => {
          const selected = seat.duties[duty.selectedIndex];
          const proof = node("ul");
          for (const text of selected.evidence) proof.append(node("li", text));
          scope.replaceChildren(node("span", seat.mode, "badge"), node("strong", selected.description),
            node("p", "Required evidence"), proof);
        };
        duty.onchange();
        const hours = field(form, "Lookback in hours (1 to 168)", node("input"));
        Object.assign(hours, { type: "number", min: 1, max: 168, step: 1, required: true, value: 24 });
        const bind = node("button", "Enable intake");
        bind.type = "submit";
        form.append(scope, node("p", "First use and rescans read the entire Inbox within this window. Writes require human review."));
        if (seat.paused) form.append(node("p", "Polling waits for this AI employee to resume."));
        if (!seat.primary_ready) form.append(node("p", "The primary model cannot use this mailbox. Check its access to human.request, mail.message and connection." + item.id.replaceAll("-", "") + ".", "error"));
        form.append(bind);
        form.onsubmit = event => {
          event.preventDefault();
          if (confirm("Enable " + item.label + " for " + seat.name + " / " + duty.value + " with a " + hours.value + "-hour lookback?")) {
            update(item, "enable", null, { seat_id: seat.id, role_digest: seat.role_digest, duty: duty.value, lookback_hours: hours.valueAsNumber });
          }
        };
      });
    if (found === false) form.replaceWith(node("p", "No eligible AI employees. Deploy a role with mail read and intake capabilities on the approved team."));
  }

  async function inspect(item, message) {
    const current = ++revision;
    selection = item?.id || "";
    detail.replaceChildren();
    say("");
    if (!item) return;
    try {
      const state = await api(path(item.id));
      if (current !== revision) return;
      if (state) health(item, state);
      else if (item.enabled) await configure(item);
      else detail.append(node("p", "Connection revoked."));
      if (current === revision) say(message || "");
    } catch (error) { if (current === revision) say(error.message, true); }
  }

  async function connect() {
    const current = ++revision;
    panel.hidden = false;
    picker.replaceChildren();
    detail.replaceChildren();
    say("");
    const found = await choices(picker, "Inbox", "/mail-intake", item =>
      item.label + " / " + (item.provider === "google.gmail" ? "Gmail" : "Microsoft Graph") +
      " / " + (item.team || "Company"), inspect, selection);
    if (current === revision && found === false) {
      const empty = node("div", "", "tool-empty");
      empty.append(node("h3", "No mailboxes connected"),
        node("p", "Register a Microsoft Graph or Gmail connection with read access to a dedicated Inbox."));
      picker.replaceChildren(empty);
    }
  }
  refresh.onclick = () => connect().catch(error => say(error.message, true));
  return { clear, connect };
}
