const path = "/chat-setup/line-works";

export function lineWorks({ node, button, input, field, form, active, post, reload, saveReceiver, teams, key, status }) {
  const panel = node("details", "", "hook-detail line-works");
  panel.append(node("summary", "LINE WORKS"),
    node("p", "Receive private text from linked employees in one domain. Each request is checked against the selected members and active directory accounts."));
  if (!window.isSecureContext || !key || !status) {
    panel.append(node("p", !key ? "Configure the server credential key first." : !status
      ? "Receiver status is unavailable. Refresh before making changes." : "Open Work Desk over HTTPS to connect LINE WORKS."));
    return { panel, clear() {} };
  }
  const password = maxLength => input("password", { required: true, minLength: 16, maxLength, autocomplete: "off", spellcheck: false });
  const tokenFields = [];
  for (const row of status.items) {
    const item = node("article", "", "chat-registration");
    item.append(node("strong", row.label), node("small", "Domain " + row.domain_id + " / Bot " + row.bot_id),
      node("code", row.audience, "hook-proof"),
      node("p", "Last 24 hours: " + row.received + " accepted, " + row.pending + " pending, " + row.unconfirmed + " unconfirmed."));
    if (row.unconfirmed) item.append(node("p", "Check member access and token validity. Messages left unconfirmed will not create tasks.", "usage-alert"));
    const token = password(8192);
    tokenFields.push(token);
    const replace = form(async () => {
      if (!active() || !panel.open) { token.value = ""; return; }
      const body = { revision: row.revision, read_token: token.value };
      token.value = "";
      try {
        const receipt = await post(path + "/" + row.connection + "/reader", body);
        if (receipt.revision !== row.revision + 1) throw new Error("Refresh to check the read token revision.");
        if (active()) await reload("Read token saved. New checks will use the replacement.", { lineWorks: row.connection });
      } finally { body.read_token = ""; }
    });
    replace.append(field("New read token for " + row.label, token), button("Replace read token"));
    item.append(replace);
    panel.append(item);
  }

  const label = input("text", { required: true, maxLength: 80, placeholder: "Operations desk" });
  const team = node("select");
  team.add(new Option("All teams", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const origin = input("url", { required: true, autocomplete: "off", spellcheck: false,
    value: location.protocol === "https:" ? location.origin : "", placeholder: "https://desk.example.org" });
  const id = input("text", { required: true, value: crypto.randomUUID(), maxLength: 36, autocomplete: "off", spellcheck: false,
    pattern: "[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}" });
  const number = () => input("text", { required: true, inputMode: "numeric", pattern: "[1-9][0-9]{0,15}", autocomplete: "off" });
  const bot = number(), domain = number();
  const target = node("code", "", "hook-proof");
  const review = node("section", "", "chat-confirmation");
  review.setAttribute("aria-live", "polite");
  const secret = password(512), reader = password(8192);
  let generation = 0;
  function clear() {
    secret.value = reader.value = "";
    for (const field of tokenFields) field.value = "";
    if (review.dataset.pending) return;
    generation++;
    review.replaceChildren();
  }
  function endpoint() {
    try {
      const site = new URL(origin.value);
      if (site.protocol === "https:" && site.origin === origin.value && !site.port && site.hostname.includes(".")
          && !/^[0-9.]+$/.test(site.hostname) && id.validity.valid && !/^0+(?:-0+)+$/.test(id.value)) {
        return site.origin + "/api/v1/ingress/line-works/" + id.value;
      }
    } catch { /* The origin is still being entered. */ }
    return "";
  }
  function invalidate() {
    clear();
    target.textContent = endpoint() || "Enter a public HTTPS origin and a connection ID to see the callback URL.";
  }
  const setup = form(async () => {
    if (setup.hidden) return;
    clear();
    const expected = endpoint();
    if (!expected) throw new Error("Check the callback origin and connection ID.");
    const plan = { id: id.value, label: label.value.trim(), origin: origin.value,
      team_id: team.value || null, domain_id: Number(domain.value), bot_id: Number(bot.value) };
    if (![plan.bot_id, plan.domain_id].every(Number.isSafeInteger)) throw new Error("Check both numeric IDs.");
    const version = generation;
    const current = () => active() && panel.open && version === generation;
    const result = await post(path + "/preview", plan);
    if (!current()) return;
    if (!result.review?.plan || !Object.keys(plan).every(k => plan[k] === result.review.plan[k])
        || result.review.audience !== expected || result.review.scope !== "line_works.selected_private_requests.v1"
        || !/^[a-f0-9]{64}$/.test(result.digest)) throw new Error("The review does not match this bot. Check the details again.");
    const facts = node("dl", "", "hook-keys");
    for (const [title, value] of [["Name", plan.label], ["Team", team.selectedOptions[0].text],
      ["Domain", plan.domain_id], ["Bot", plan.bot_id], ["Callback", expected]]) {
      facts.append(node("dt", title), node("dd", String(value)));
    }
    const save = form(async () => {
      if (!current() || !save.isConnected) { clear(); return; }
      const body = { plan, digest: result.digest, bot_secret: secret.value, read_token: reader.value };
      secret.value = reader.value = "";
      return saveReceiver({ path, body, save, setup, review, fields:facts, label, current,
        provider:"LINE WORKS", kind:"line_works",
        accepted: saved => saved?.digest === result.digest && saved.review?.audience === expected,
        confirmed: () => reload("Receiver saved. Check selected members in LINE WORKS, then link the employee.", { lineWorks: plan.id }) });
    });
    save.append(field("Bot Secret", secret), field("Directory read token", reader),
      node("small", "Use separate bot.read and user.read access. Replace the token before it expires. Do not enter a refresh token or private key."),
      button("Save LINE WORKS receiver"));
    review.append(node("h3", "Review LINE WORKS receiver"), facts, save);
    setTimeout(() => { if (current()) secret.focus(); }, 0);
  });
  setup.append(field("LINE WORKS connection name", label), field("Team for LINE WORKS", team),
    field("LINE WORKS callback origin", origin), field("LINE WORKS connection ID", id),
    node("small", "Use this URL for private text callbacks. Keep the same connection ID when returning to setup."), target,
    field("Primary domain ID", domain), field("LINE WORKS bot ID", bot),
    node("small", "Use a single-domain bot restricted to selected members with group invitations disabled. LINE WORKS does not resend failed callbacks."),
    button("Review LINE WORKS receiver"));
  setup.addEventListener("input", invalidate);
  setup.addEventListener("change", invalidate);
  panel.addEventListener("toggle", () => { if (!panel.open) clear(); });
  panel.append(node("h3", "Connect a bot"), setup, review);
  invalidate();
  return { panel, clear };
}
