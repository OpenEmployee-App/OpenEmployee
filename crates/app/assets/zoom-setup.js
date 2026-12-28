const path = "/chat-setup/zoom";
export const zoomIdPattern = "[A-Za-z0-9_\\-]{1,128}";
export const zoomJidPattern = zoomIdPattern + "@xmpp\\.zoom\\.us";
const uuid = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";

export function zoomSetup({ node, input, field, button, form, post, active, link, reload, saveReceiver, teams, key }) {
  const panel = node("details", "", "hook-detail zoom-setup");
  panel.append(node("summary", "Zoom Team Chat"),
    node("h3", "Receive private bot commands"),
    node("p", "Use one Zoom bot to route direct requests from linked employees. This receiver cannot post messages, approve work or read chat history."));
  if (!window.isSecureContext || !key) {
    panel.append(node("p", !key ? "Configure the server credential key first." : "Open Work Desk over HTTPS to connect Zoom."));
    return { panel, clear() {} };
  }

  const label = input("text", { required: true, maxLength: 80, placeholder: "Operations desk" });
  const team = node("select");
  team.add(new Option("All teams", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const text = (pattern, maxLength) => input("text", { required: true, pattern, maxLength, spellcheck: false, autocomplete: "off" });
  const id = text(uuid, 36), account = text(zoomIdPattern, 128), bot = text(zoomJidPattern, 141);
  id.value = crypto.randomUUID();
  bot.placeholder = "bot-id@xmpp.zoom.us";
  const origin = input("url", { required: true, autocomplete: "off", spellcheck: false, placeholder: "https://desk.example.org",
    value: location.protocol === "https:" ? location.origin : "" });
  const secret = input("password", { required: true, minLength: 16, maxLength: 256, autocomplete: "off", spellcheck: false });
  const target = node("code", "", "hook-proof");
  const review = node("section", "", "chat-confirmation");
  review.setAttribute("aria-live", "polite");
  let revision = 0;
  function clear() {
    secret.value = "";
    if (review.dataset.pending) return;
    revision++;
    review.replaceChildren();
  }
  function endpoint() {
    try {
      const site = new URL(origin.value);
      if (site.protocol === "https:" && origin.value === site.origin && !site.port && site.hostname.includes(".")
        && !/^[0-9.]+$/.test(site.hostname) && id.validity.valid && !/^0+(?:-0+)+$/.test(id.value)) {
        return site.origin + "/api/v1/ingress/zoom-chat/" + id.value;
      }
    } catch { /* An incomplete origin is normal while editing. */ }
    return "";
  }
  function update() {
    clear();
    target.textContent = endpoint() || "Enter your public HTTPS origin and a connection ID to see the endpoint.";
  }
  function focus(control) {
    setTimeout(() => { if (active() && panel.open && control.isConnected) control.focus(); }, 0);
  }

  const setup = form(async () => {
    if (setup.hidden) return;
    clear();
    const expected = endpoint();
    if (!expected) throw new Error("Check the Zoom callback origin and connection ID.");
    const version = revision;
    const current = () => active() && panel.open && version === revision;
    const plan = { id: id.value, label: label.value.trim(), origin: origin.value, team_id: team.value || null,
      account_id: account.value, bot_jid: bot.value };
    const { review: result, digest } = await post(path + "/preview", plan);
    if (!current()) return;
    if (!result?.plan || !Object.keys(plan).every(k => plan[k] === result.plan[k]) ||
        result.audience !== expected || result.event !== "bot_notification" || !/^[a-f0-9]{64}$/.test(digest)) {
      throw new Error("Could not verify the Zoom setup preview. Check the registration details.");
    }
    const facts = node("dl", "", "hook-keys");
    for (const [title, value] of [
      ["Connection", plan.label], ["Team", team.selectedOptions[0].text], ["Zoom account", plan.account_id],
      ["Bot JID", plan.bot_jid], ["Bot endpoint", expected]
    ]) facts.append(node("dt", title), node("dd", value));
    const save = form(async () => {
      if (!current() || !save.isConnected) { secret.value = ""; return; }
      const body = { plan, digest, webhook_secret: secret.value };
      secret.value = "";
      return saveReceiver({ path, body, save, setup, review, fields:facts, label, current,
        provider:"Zoom", kind:"zoom_chat",
        accepted: saved => saved?.digest === digest && saved.review?.audience === expected,
        confirmed: () => reload("Zoom receiver saved. Complete installation in Zoom and verify both links below.", { zoom: plan.id }) });
    });
    save.append(field("Zoom webhook secret token", secret), node("small", "Use the secret token from Features > Access. Do not enter a client secret or OAuth token."),
      button("Save Zoom receiver"));
    review.append(node("h3", "Review Zoom receiver"), facts, node("p", "OpenEmployee encrypts this secret to verify signed requests. Saving does not install the app in Zoom."), save);
    focus(secret);
  });
  setup.addEventListener("input", update);
  setup.addEventListener("change", update);
  panel.addEventListener("toggle", () => { if (!panel.open) clear(); });
  setup.append(field("Zoom connection name", label), field("Team for Zoom", team), field("Zoom callback origin", origin),
    field("Zoom connection ID", id), node("small", "Keep this ID with your manifest. For an existing callback, enter the ID at the end of its URL."),
    node("p", "Use this bot endpoint in your Zoom Team Chat subscription:"), target,
    link("Open Zoom App Marketplace", "https://marketplace.zoom.us/"),
    field("Zoom account ID", account), field("Bot JID", bot),
    node("small", "Use the exact bot JID from Features > Surface > Chat Subscription."), button("Review Zoom receiver"));
  panel.append(setup, review);
  update();
  return { panel, clear };
}
