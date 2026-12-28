const path = "/chat-setup/mattermost";

export function mattermostSetup({ node, button, input, field, form, run, active, post, reload, saveReceiver, teams, catalog, selected }) {
  const panel = node("details", "", "hook-detail mattermost-setup");
  panel.open = Boolean(selected);
  panel.append(node("summary", "Mattermost"), node("h3", "Mattermost requests"),
    node("p", "Read new plain-text requests in linked, one-to-one bot chats. No group posts, edits, thread replies, attachments, outgoing messages or approvals."));
  const token = input("password", { required: true, maxLength: 4096, autocomplete: "off" });
  const review = node("section");
  let revision = 0, connection;
  function clear() {
    token.value = "";
    if (review.dataset.pending) return;
    revision++;
    review.replaceChildren();
  }
  function focus(el) {
    el.tabIndex = -1;
    setTimeout(() => { if (el.isConnected && active() && panel.open) el.focus(); }, 0);
  }
  panel.ontoggle = () => { if (!panel.open) clear(); };
  if (!catalog) {
    panel.append(node("p", "Cannot load Mattermost receivers. Refresh Administration."));
    return { panel, clear };
  }
  const failure = {
    authority: "Access or audience changed. Verify both accounts, memberships and requester permission.",
    backlog: "Message history is incomplete or too large. Review missing work in Mattermost.",
    conflict: "The provider returned inconsistent evidence. Review the affected conversation.",
    restore: "This receiver was restored from a backup. Reconcile work and access first.",
    unavailable: "The last read was unavailable. It will retry without advancing the checkpoint."
  };
  for (const app of catalog.items) {
    const row = node("article", "", "chat-registration");
    const title = node("strong", app.label);
    row.append(title, node("small", app.server), node("small", "Mattermost team: " + app.remote_team),
      node("small", "Bot: " + app.bot_id), node("small", "Connection: " + app.connection));
    if (!app.enabled) row.append(node("p", "Revoked"));
    else if (!app.routes.length) row.append(node("p", "Select this connection under Connect a conversation to assign a direct channel."));
    else for (const route of app.routes) {
      const status = node("details", "", "hook-detail");
      status.append(node("summary", (route.failure ? "Check channel " : "Channel ") + route.conversation),
        node("small", "Mattermost user: " + route.actor),
        node("small", route.cursor_ms ? "Checked through " + new Date(route.cursor_ms).toLocaleString() : "Waiting for the first poll"));
      if (route.failure) status.append(node("p", failure[route.failure]));
      if (route.failure && route.failure !== "unavailable") {
        status.append(node("p", "Restarting skips all earlier messages, including any missed requests. Follow up on them separately."),
          button("Restart with new messages only", () => run(async () => {
            if (!confirm("Skip the backlog for this channel and restart from now?")) return;
            await post(path + "/" + app.connection + "/restart", {
              conversation: route.conversation, revision: route.revision, skip_backlog: true
            });
            if (active()) await reload("Mattermost channel restarted.", { mattermost: app.connection });
          })));
      }
      row.append(status);
    }
    panel.append(row);
    if (selected === app.connection) focus(title);
  }
  if (!window.isSecureContext || !catalog.credential_key || !teams.length) {
    panel.append(node("p", "To register a receiver, open the Work Desk over HTTPS, set the server credential key and create an OpenEmployee team."));
    return { panel, clear };
  }
  const label = input("text", { required: true, maxLength: 80 });
  const server = input("url", { required: true, maxLength: 2048, placeholder: "https://chat.example.org" });
  const team = node("select");
  team.required = true;
  team.add(new Option("Choose the worker's team", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const identifier = () => input("text", { required: true, pattern: "[a-z0-9]{26}", spellcheck: false, autocomplete: "off" });
  const remote = identifier(), bot = identifier();
  const setup = form(async () => {
    if (setup.hidden) return;
    clear();
    const ticket = revision;
    const current = () => active() && panel.open && ticket === revision;
    connection ||= crypto.randomUUID();
    const expected = { id: connection, label: label.value.trim(), team_id: team.value,
      approved_server: server.value.trim(), remote_team: remote.value, bot_id: bot.value };
    const result = await post(path + "/preview", expected);
    if (!active() || ticket !== revision) return;
    const plan = result.review.plan;
    if (!plan || !/^[a-f0-9]{64}$/.test(result.digest) || result.review.scope !== "mattermost.private_requests.v1" ||
      !Object.entries(expected).every(([key, value]) => plan[key] === value)) {
      throw new Error("Mattermost settings changed. Check the server and review again.");
    }
    const title = node("h3", "Review " + plan.label);
    const summary = node("dl", "", "hook-keys");
    for (const [key, value] of [["Connection", plan.id], ["Server", plan.approved_server], ["Bot ID", plan.bot_id],
      ["Mattermost team", plan.remote_team], ["Worker team", team.selectedOptions[0].text]]) {
      summary.append(node("dt", key), node("dd", value));
    }
    const save = form(async () => {
      if (ticket !== revision || !save.isConnected) return;
      const body = { plan, digest: result.digest, bot_token: token.value.trim() };
      token.value = "";
      return saveReceiver({ path, body, save, setup, review, fields:summary, label, current,
        provider:"Mattermost", kind:"mattermost",
        accepted: saved => saved?.connection === plan.id,
        confirmed: () => reload("Mattermost receiver saved. Link the existing direct conversation.", { mattermost: plan.id }) });
    });
    save.append(node("p", "Only approve a server you trust with this bot token. OpenEmployee verifies the bot and team there, then stores the token encrypted for polling."),
      field("Mattermost bot token", token), button("Verify and save Mattermost receiver"));
    review.append(title, summary, save);
    focus(title);
  });
  function edited() {
    connection = undefined;
    clear();
  }
  setup.addEventListener("input", edited);
  setup.addEventListener("change", edited);
  setup.append(field("Mattermost connection name", label), field("Approved Mattermost server", server),
    node("small", "Use the exact HTTPS base without a trailing slash, query or fragment."),
    field("Worker team for Mattermost", team), field("Mattermost team ID", remote), field("Mattermost bot user ID", bot),
    button("Review Mattermost receiver"));
  panel.append(node("h3", "Add a Mattermost receiver"),
    node("p", "Use an existing bot with ordinary user privileges. Start the Mattermost poller on your OpenEmployee deployment to receive requests."),
    setup, review);
  return { panel, clear };
}
