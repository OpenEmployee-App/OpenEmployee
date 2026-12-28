const path = "/chat-setup/rocket-chat";
export const rocketId = "[a-zA-Z0-9]{8,64}";

export function rocketChat({ api, node, button, field, form, input, post, active, reload, teams }) {
  const panel = node("details", "", "hook-detail rocket-setup");
  panel.append(node("summary", "Rocket.Chat"), node("h3", "Connect a request channel"),
    node("p", "Receive !openemployee commands from linked employees. Requests are visible to channel members."));
  if (!window.isSecureContext || !crypto.subtle || !teams.length) {
    panel.append(node("p", teams.length ? "Open Work Desk over HTTPS to set up Rocket.Chat." : "Add a team before connecting Rocket.Chat."));
    return {panel, clear:() => {}};
  }
  const team = node("select");
  team.required = true;
  team.add(new Option("Select a team", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const label = input("text", {required:true, maxLength:80, placeholder:"Operations"});
  const url = example => input("url", {required:true, placeholder:example, autocomplete:"off", spellcheck:false, maxLength:320});
  const site = url("https://chat.example.org"), origin = url("https://desk.example.org");
  if (location.protocol === "https:") origin.value = location.origin;
  const id = () => input("text", {required:true, autocomplete:"off", spellcheck:false, pattern:rocketId,
    placeholder:"8 to 64 letters or digits", maxLength:64});
  const channel = id(), account = id();
  const token = input("password", {required:true, autocomplete:"off", pattern:"[0-9a-f]{64}", maxLength:64,
    placeholder:"64 lowercase hex characters"});
  const connection = crypto.randomUUID();
  const review = node("section", "", "chat-confirmation");
  review.setAttribute("aria-live","polite");
  let version = 0;
  function clear() {
    version++;
    review.replaceChildren();
  }
  function wipe() {
    token.value = "";
    clear();
  }
  window.addEventListener("pagehide", wipe, {once:true});
  const setup = form(async () => {
    clear();
    const ticket = version;
    const current = () => active() && ticket === version && panel.open && panel.isConnected;
    const plan = {id:connection, label:label.value.trim(), team_id:team.value, origin:origin.value,
      server_origin:site.value, channel_id:channel.value.trim(), post_as_id:account.value.trim()};
    const secret = token.value;
    token.value = "";
    if (JSON.stringify(plan).includes(secret)) throw new Error("Keep the Rocket.Chat token out of connection details.");
    const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(secret));
    plan.token_sha256 = Array.from(new Uint8Array(bytes), byte => byte.toString(16).padStart(2,"0")).join("");
    if (!current()) return;
    const result = await post(path + "/preview", plan);
    if (!current()) return;
    const audience = plan.origin + "/api/v1/ingress/rocket-chat/" + connection;
    if (!result.digest || result.review?.audience !== audience || result.review?.trigger !== "!openemployee" ||
        result.review.reply !== "none" || !Object.keys(plan).every(k => result.review.plan?.[k] === plan[k])) {
      throw new Error("Check the Rocket.Chat settings and review the channel again.");
    }
    const facts = node("dl", "", "hook-keys");
    for (const [name,value] of [["Connection", plan.label], ["Team", team.selectedOptions[0].text],
      ["Workspace", plan.server_origin], ["Channel ID", plan.channel_id], ["Post as", plan.post_as_id],
      ["Webhook URL", audience]]) facts.append(node("dt", name), node("dd", value));
    const save = form(async () => {
      if (!current() || !save.isConnected) return;
      save.remove();
      try { await post(path, {plan, digest:result.digest}); } catch { /* Read the committed settings below. */ }
      if (!current()) return;
      const apps = await api("/chat-setup/intake").catch(() => null);
      if (!current()) return;
      const record = apps?.items?.find(a => a.id === connection && a.provider === "rocket_chat");
      if (!record || record.rocket_digest !== result.digest || record.team_id !== plan.team_id ||
          record.realm !== plan.server_origin || record.rocket_channel !== plan.channel_id ||
          record.rocket_post_as !== plan.post_as_id || record.audience !== audience) {
        throw new Error("Receiver not confirmed. Check the saved Rocket.Chat channel in Chat apps before trying again.");
      }
      await reload("Rocket.Chat receiver saved. Configure the outgoing integration and link an employee.", {rocket:connection});
    });
    const submit = button("Save Rocket.Chat receiver");
    save.append(submit);
    review.append(node("h3", "Review Rocket.Chat receiver"), facts,
      node("p", "This saves a local receiver. It cannot install an integration, send messages or grant employee access."), save);
    setTimeout(() => { if (current() && submit.isConnected) submit.focus(); }, 0);
  });
  setup.addEventListener("input", clear);
  setup.addEventListener("change", clear);
  panel.addEventListener("toggle", () => { if (!panel.open) wipe(); });
  setup.append(field("Rocket.Chat connection name", label), field("Team for Rocket.Chat", team),
    field("Rocket.Chat workspace URL", site), field("Rocket.Chat callback origin", origin),
    field("Rocket.Chat channel ID", channel), field("Post as user ID", account),
    field("Outgoing webhook token", token),
    node("small", "Use a dedicated random token, not a password or API token. Only its checksum is sent during setup."),
    button("Review Rocket.Chat receiver"));
  panel.append(setup, review);
  return {panel, clear() { wipe(); window.removeEventListener("pagehide", wipe); }};
}
