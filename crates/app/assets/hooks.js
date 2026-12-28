const eventNames = {
  "task.assigned":"Task assigned", "task.waiting":"Task waiting", "task.held":"Task on hold",
  "task.revised":"Task revised", "task.canceled":"Task canceled", "task.outcome_proposed":"Result ready",
  "task.outcome_verified":"Result verified", "task.manually_closed":"Task closed by a person",
  "task.human_review_requested":"Review requested", "effect.waiting_approval":"Approval needed",
  "effect.uncertain":"Action needs confirmation", "effect.reconciled":"Action reconciled",
  "commitment.recorded":"Commitment made", "commitment.fulfilled":"Commitment fulfilled",
  "artifact.published":"File published"
};
const readable = value => value.slice(0, 1).toUpperCase() + value.slice(1).replaceAll("_", " ");
const eventName = name => eventNames[name] || readable(name.replaceAll(".", " "));

export async function eventHooks({ api, node, button, input, field, form, page, run, active, selected,
  reload, distinguish, focus }) {
  const base = "/hooks";
  const post = (url, data) => api(url, { method: "POST", body: JSON.stringify(data) });
  const utc = time => new Date(time).toISOString().replace("T", " ").slice(0, 19) + " UTC";
  const { items, events, admin } = await api(base);
  if (!active()) return;
  if (!items.length && !admin) {
    page.append(node("p", "No destinations for your teams. A company administrator can register one."));
    return;
  }
  const suggested = items.find(h => h.state === "active" && h.counts.failed)
    || items.find(h => h.state === "active") || items.find(h => h.state === "paused") || items[0];
  const id = selected ?? suggested?.id;
  if (items.length) {
    const picker = node("select");
    const names = distinguish(items.map(h => [h.id, h.label + " / " + h.seat]));
    for (const [value, text] of names) picker.add(new Option(text, value));
    if (admin) picker.add(new Option("Register a destination", ""));
    picker.value = id;
    picker.onchange = () => reload(picker.value);
    const control = node("div", "", "hook-picker");
    control.append(field("Destination", picker));
    if (admin && id) control.append(button("New destination", () => reload("")));
    page.append(control);
    if (selected !== undefined) focus(picker);
  }
  const hook = items.find(h => h.id === id);
  if (hook) await inspect(hook);
  else if (id) page.append(node("p", "This destination is no longer available. Choose another."));
  else if (admin) await register();

  async function register() {
    const seats = (await api("/seats")).items.filter(s => ["supervised", "autonomous"].includes(s.mode));
    if (!active()) return;
    if (!seats.length) {
      page.append(node("p", "Deploy a supervised or autonomous worker before registering a destination."));
      return;
    }
    const id = crypto.randomUUID(), seat = node("select");
    seat.required = true;
    seat.add(new Option("Choose a worker", ""));
    for (const [value, text] of distinguish(seats.map(s => [s.id, s.name + " / " + readable(s.mode)]))) {
      seat.add(new Option(text, value));
    }
    const label = input("text", { required: true, maxLength: 160 });
    const endpoint = input("url", { required: true, maxLength: 1024, placeholder: "https://example.org/status" });
    const receiver = input("text", { required: true, maxLength: 64, pattern: "[a-fA-F0-9]{64}", spellcheck: false });
    const expires = input("datetime-local", { required: true, step: 1 });
    const choices = node("fieldset"), list = node("div", "", "local-list");
    const checks = events.map(name => {
      const check = input("checkbox", { value: name });
      list.append(field(eventName(name), check));
      return check;
    });
    choices.append(node("legend", "Status changes to send"), list);
    const editor = form(async () => {
      const selectedEvents = checks.filter(c => c.checked).map(c => c.value);
      if (!selectedEvents.length) throw new Error("Select at least one status change.");
      const created = await post(base, {
        id, label: label.value.trim(), seat_id: seat.value, endpoint: endpoint.value.trim(),
        receiver_key: receiver.value.trim(), events: selectedEvents, expires_at: new Date(expires.value + "Z").toISOString()
      });
      if (active()) await reload(created.id, "Registered. Configure the receiver with the sender key before activation.");
    });
    editor.append(field("Destination name", label), field("Worker", seat),
      field("Receiver URL", endpoint), node("small", "HTTPS only, except on localhost. Do not include credentials or query parameters."),
      field("Receiver public key / Ed25519, 64 hex digits", receiver), field("Expires / UTC", expires), choices,
      node("p", "Registration starts paused. The worker, address, keys, expiry and event selection are fixed. Register a new destination to change them."),
      button("Register paused destination"));
    page.append(node("p", "Send status changes for one worker. Notifications contain IDs and times, never task text or files."), editor);
  }

  async function inspect(hook) {
    const url = base + "/" + hook.id;
    async function update(path, body, message) {
      try {
        await post(path, body);
      } catch (error) {
        if (error.status && error.status < 500 && error.status !== 409) throw error;
        // An activation or retry can succeed even if its reply is lost.
        message = error.status === 409
          ? "Change not applied. Check the current status and receiver settings."
          : "No confirmation received. Check the latest status before trying again.";
      }
      if (active()) await reload(hook.id, message);
    }
    const action = (caption, operation, message) => button(caption, () => run(() =>
      update(url + "/" + operation, { expected_revision: hook.revision }, message)));
    const overview = node("div", "", "hook-overview");
    const status = node("span", readable(hook.state), "hook-state");
    status.dataset.state = hook.state;
    overview.append(status, node("strong", hook.team === hook.seat ? hook.seat : hook.team + " / " + hook.seat),
      node("small", (hook.state === "expired" ? "Expired " : "Expires ") + utc(hook.expires_at)));
    page.append(overview);
    const connection = node("details", "", "hook-detail");
    connection.append(node("summary", "Receiver settings and keys"), node("small", hook.endpoint),
      node("p", hook.events.map(eventName).join(", ")));
    const keys = node("dl", "", "hook-keys");
    for (const [label, value] of [["Hook ID", hook.id], ["Worker ID", hook.seat_id],
      ["Sender public key", hook.sender_key], ["Receiver public key", hook.receiver_key]]) {
      keys.append(node("dt", label), node("dd", value));
    }
    connection.append(keys);
    if (hook.state === "paused") {
      const reason = { not_activated:"Ready to connect.", restore:"Paused after restore.",
        permission_lost:"Paused after an access change." }[hook.reason] || "Delivery paused.";
      page.append(node("p", reason + " Check the IDs and sender key at the receiver. Verification sends no task data. Only new changes will be sent."),
        action("Verify and activate", "activate", "Receiver verified. Delivery is active."));
    } else if (hook.state === "active") {
      const pause = node("details", "", "hook-detail");
      pause.append(node("summary", "Pause delivery"), node("p", "Pausing cancels queued deliveries. Requests already sent may still arrive."),
        action("Confirm pause", "pause", "Delivery paused. Pending notifications were canceled."));
      connection.append(pause);
    } else if (hook.state === "expired") {
      page.append(node("p", "Registration expired. Register a new destination to resume delivery."));
    }
    if (admin && hook.state !== "revoked") {
      const revoke = node("details", "", "hook-detail");
      revoke.append(node("summary", "Revoke destination"), node("p", "Permanently remove this signing key and cancel queued notifications. This cannot be undone."),
        action("Permanently revoke " + hook.label, "revoke", "Destination revoked."));
      connection.append(revoke);
    }
    const stats = node("div", "", "local-stats hook-stats");
    for (const [key, title] of [["pending", "In queue"], ["verified", "Verified"], ["failed", "Failed"], ["canceled", "Canceled"]]) {
      const stat = node("div", "", "usage-stat");
      stat.append(node("span", title, "eyebrow"), node("strong", hook.counts[key].toLocaleString()));
      stats.append(stat);
    }
    const log = node("section");
    const title = node("h3", "Recent deliveries");
    title.tabIndex = -1;
    page.append(stats, connection, title, log);
    await deliveries();

    async function deliveries(cursor = "", paging = false) {
      const { items: rows, next_before: next } = await api(url + "/deliveries" + (cursor ? "?before=" + cursor : ""));
      if (!active()) return;
      log.replaceChildren();
      if (paging) focus(title);
      if (!rows.length) log.append(node("p", "No visible deliveries."));
      for (const row of rows) {
        const msg = row.event;
        const panel = node("details", "", "hook-detail hook-delivery");
        const label = node("summary"), state = node("span", readable(row.state), "hook-state");
        state.dataset.state = row.state;
        label.append(node("strong", eventName(msg.event)), state, node("time", utc(msg.occurred_at)));
        panel.append(label, node("small", "Event #" + msg.sequence + " / Attempts: " + row.attempts
          + (row.status ? " / HTTP " + row.status : "")));
        const reason = {
          rejected:"The receiver declined the notification. Check its settings before retrying.",
          unverified_receipt:"The receiver did not send a valid receipt.",
          transport:"No confirmation received. The notification may have arrived.",
          receiver_busy:"The receiver was unavailable.",
          restore:"Canceled when the backup was restored.",
          permission_lost:"Access changed before delivery was confirmed.",
          lease_expired:"The previous delivery attempt timed out."
        }[row.reason];
        if (reason) panel.append(node("p", reason));
        if (row.next_attempt) panel.append(node("small", "Next attempt: " + utc(row.next_attempt)));
        const details = node("details", "", "hook-evidence");
        details.append(node("summary", row.receipt ? "Verified receipt and signed message"
          : row.attempt_id ? "Last signed attempt" : "Delivery details"), node("small", "Task " + msg.task_id));
        if (row.attempt_id) {
          const proof = node("pre", JSON.stringify(row, null, 2), "hook-proof");
          proof.tabIndex = 0;
          details.append(proof);
        }
        panel.append(details);
        if (hook.state === "active" && row.state === "failed" && row.revision === hook.revision) {
          panel.append(button("Retry failed delivery", () => run(() =>
            update(url + "/deliveries/" + msg.delivery_id + "/retry", {
              expected_revision: hook.revision, expected_attempts: row.attempts
            }, "Retry queued with the same delivery ID."))));
        }
        log.append(panel);
      }
      if (cursor) log.append(button("Newest deliveries", () => run(() => deliveries("", true))));
      if (next) log.append(button("Older deliveries", () => run(() => deliveries(next, true))));
    }
  }
}
