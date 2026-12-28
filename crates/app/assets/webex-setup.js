const path = "/chat-setup/webex";
export const webexIdPattern = "[A-Za-z0-9_\\-]{1,256}";
const validId = new RegExp("^" + webexIdPattern + "$");
const uncertain = state => state === "pending" || state === "uncertain";

function callback(plan) {
  return plan.origin + "/api/v1/ingress/webex/" + plan.id;
}

function publicOrigin(raw) {
  try {
    const url = new URL(raw);
    return url.protocol === "https:" && raw === url.origin && !url.port && url.hostname.includes(".") &&
      !url.hostname.endsWith(".") && !/^[0-9.]+$/.test(url.hostname);
  } catch { return false; }
}

export function webexSetup({ node, button, input, field, form, run, active, link, post, reload, teams, catalog, selected }) {
  const panel = node("details", "", "hook-detail webex-setup");
  panel.open = Boolean(selected);
  panel.append(node("summary", "Webex"), node("h3", "Webex direct messages"),
    node("p", "Receive work requests from linked employees in one-to-one bot chats. Group spaces, outgoing messages and chat approvals are unavailable."));
  if (!catalog) {
    panel.append(node("p", "Could not load Webex registrations. Refresh Administration before setting up a webhook."));
    return { panel, clear() {} };
  }
  let revision = 0;
  const credential = () => input("password", { required: true, autocomplete: "off", maxLength: 4096, spellcheck: false });
  const lookupToken = credential();
  const createToken = credential();
  function clear() {
    revision++;
    lookupToken.value = createToken.value = "";
  }
  function focus(el) {
    setTimeout(() => { if (active() && el.isConnected && panel.open) el.focus(); }, 0);
  }
  function note(parent, text, error = false) {
    const message = node("p", text, error ? "notice error" : "notice");
    message.setAttribute("role", error ? "alert" : "status");
    message.tabIndex = -1;
    parent.replaceChildren(message);
    focus(message);
  }
  const states = {
    pending: "Registration pending. Check its status before making any changes.",
    uncertain: "Registration unconfirmed. Do not create another webhook.",
    ready: "Ready for incoming messages. Select this connection under Connect a conversation.",
    rejected: "Webex rejected registration. Check the bot and settings before starting again.",
    revoked: "Revoked. This connection is no longer available for intake."
  };
  for (const { plan, state, webhook_id } of catalog.items) {
    const article = node("article", "", "chat-registration");
    const heading = node("strong", plan.label);
    heading.tabIndex = -1;
    article.append(heading, node("p", states[state] || "Registration status unavailable."),
      node("small", "Employee organization: " + plan.org_id), node("small", "Bot person: " + plan.bot_id),
      node("small", "Connection: " + plan.id));
    if (webhook_id) article.append(node("small", "Webhook ID: " + webhook_id));
    article.append(node("small", "Callback: " + callback(plan)));
    if (uncertain(state)) {
      const result = node("div");
      article.append(node("p", "Check the existing webhook in Webex. This only reads its status and never repeats creation."),
        button("Check Webex registration", () => run(async () => {
          try {
            await post(path + "/" + encodeURIComponent(plan.id) + "/reconcile");
            if (active()) await reload("Check the updated Webex registration status.", { webex: plan.id });
          } catch {
            if (active()) note(result, "Still unconfirmed. Check the webhook in Webex and refresh Administration. Do not repeat creation.", true);
          }
        })), result);
    }
    panel.append(article);
    if (selected === plan.id) focus(heading);
  }
  panel.append(node("h3", "Connect a Webex bot"),
    link("Register a bot in My Webex Apps", "https://developer.webex.com/my-apps"),
    node("p", "Use the bot's person ID, which differs from the developer app ID. Verify your employees' Webex organization separately. It may differ from the bot's organization."));
  if (!window.isSecureContext || !crypto.randomUUID) {
    panel.append(node("p", "Open the Work Desk over HTTPS to set up Webex."));
    return { panel, clear };
  }
  const label = input("text", { required: true, maxLength: 80, placeholder: "Operations bot" });
  const team = node("select");
  team.setAttribute("aria-label", "Team for Webex");
  team.add(new Option("All teams", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const identifier = () => input("text", { required: true, autocomplete: "off", spellcheck: false, pattern: webexIdPattern,
    title: "Use 1 to 256 letters, digits, underscores or hyphens." });
  const bot = identifier(), org = identifier();
  const origin = input("url", { required: true, placeholder: "https://desk.example.org",
    value: publicOrigin(location.origin) ? location.origin : "" });
  const lookup = node("details", "", "hook-detail webex-lookup");
  const lookupStatus = node("div"), review = node("section", "", "webex-review");
  function reset() {
    clear();
    review.replaceChildren();
    lookupStatus.replaceChildren();
    const raw = origin.value.trim().replace(/\/$/, "");
    origin.setCustomValidity(!raw || publicOrigin(raw) ? "" : "Use the public HTTPS origin without a port, path, query or fragment.");
    label.setCustomValidity(label.value && !label.value.trim() ? "Enter a connection name." : "");
  }
  // Do not keep a credential in a request object or display a provider's
  // error payload in the page. Verification and creation use separate forms.
  function submitToken(url, control, body = {}) {
    body.bot_token = control.value.trim();
    control.value = "";
    try { return post(url, body); }
    finally { body.bot_token = ""; }
  }
  const identify = form(async () => {
    const response = submitToken(path + "/identity", lookupToken);
    reset();
    const ticket = revision;
    try {
      const result = await response;
      if (!active() || ticket !== revision) return;
      if (typeof result.bot_id !== "string" || !validId.test(result.bot_id)) throw new Error();
      bot.value = result.bot_id;
      note(lookupStatus, "Bot person ID filled in. Verify the employee organization separately.");
    } catch {
      if (active() && ticket === revision) note(lookupStatus, "Could not verify a Webex bot. Check the bot token or enter an independently verified person ID.", true);
    }
  });
  identify.append(field("Bot token for lookup", lookupToken), button("Look up bot person ID"));
  lookup.append(node("summary", "Find the bot person ID"),
    node("p", "Optional: ask Webex for this bot's identity. This read-only check clears the token. Enter it again after reviewing the webhook."), identify, lookupStatus);
  lookup.ontoggle = () => { if (!lookup.open) lookupToken.value = ""; };
  panel.ontoggle = () => { if (!panel.open) reset(); };
  const attempted = new Set();
  const fields = { label, team_id: team, org_id: org, bot_id: bot, origin };
  const preview = form(async () => {
    reset();
    const ticket = revision;
    const snapshot = Object.entries(fields).map(([key, control]) => [key, control.value.trim()]);
    const current = () => active() && preview.isConnected && ticket === revision &&
      snapshot.every(([key, value]) => fields[key].value.trim() === value);
    const request = { id: crypto.randomUUID(), ...Object.fromEntries(snapshot) };
    request.team_id ||= null;
    request.origin = request.origin.replace(/\/$/, "");
    const key = request.bot_id + ":" + request.org_id;
    const prior = catalog.items.find(({ plan, state }) =>
      plan.bot_id === request.bot_id && plan.org_id === request.org_id && (uncertain(state) || state === "ready"));
    if (prior || attempted.has(key)) {
      note(review, prior?.state === "ready" ? "This bot already receives messages for that organization. Connect a conversation above."
        : "Check the existing registration before trying again. Refresh Administration and look for the webhook. Do not repeat creation while its status is uncertain.", true);
      return;
    }
    try {
      const response = await post(path + "/preview", request);
      if (!current()) return;
      const { plan, webhook } = response.review;
      if (!plan || Object.keys(plan).length !== Object.keys(request).length ||
          !Object.entries(request).every(([name, value]) => plan[name] === value) ||
          typeof response.digest !== "string" || !response.digest ||
          webhook?.targetUrl !== callback(plan) || webhook.resource !== "messages" ||
          webhook.event !== "created" || webhook.filter !== "roomType=direct" || !webhook.name) {
        throw new Error();
      }
      const heading = node("h3", "Review Webex webhook");
      heading.tabIndex = -1;
      const details = node("dl", "", "hook-keys");
      for (const [name, value] of [
        ["Connection", plan.label + " / " + plan.id], ["Team", team.selectedOptions[0].text],
        ["Employee organization ID", plan.org_id], ["Bot person ID", plan.bot_id],
        ["Webhook name", webhook.name], ["Callback URL", webhook.targetUrl],
        ["Event", webhook.resource + " / " + webhook.event], ["Filter", webhook.filter]
      ]) details.append(node("dt", name), node("dd", value));
      review.append(heading, details);
      if (!catalog.credential_key) {
        review.append(node("p", "Set the server credential key before registering a Webex webhook."));
        focus(heading);
        return;
      }
      const create = form(async () => {
        if (!current() || !create.isConnected || attempted.has(key)) {
          createToken.value = "";
          return;
        }
        attempted.add(key);
        try {
          const saved = await submitToken(path, createToken, { plan, digest: response.digest });
          if (!current()) return;
          if (saved.connection !== plan.id) throw new Error();
          await reload("Review the Webex registration status before linking a direct room.", { webex: plan.id });
        } catch {
          if (current()) note(review, "Creation was not confirmed. Refresh Administration and check the registration in Webex before proceeding. Do not submit another creation request.", true);
        }
      });
      create.append(node("p", "This sends a registration request to Webex for new direct messages. OpenEmployee keeps the bot token encrypted on the server to read each reported message from Webex."),
        field("Webex bot token", createToken), node("small", "Enter the token for the bot shown above. A lookup token is never reused."),
        button("Create Webex webhook"));
      review.append(create);
      focus(heading);
    } catch {
      if (current()) note(review, "Could not verify this Webex preview. Check the IDs, callback origin and team, then review again.", true);
    }
  });
  preview.addEventListener("input", reset);
  preview.addEventListener("change", reset);
  preview.append(field("Webex connection name", label), field("Team for Webex", team),
    field("Employee organization ID", org), field("Bot person ID", bot), field("Webex callback origin", origin),
    node("small", "Use your public HTTPS origin without a port or path. Previewing does not contact Webex."),
    button("Review Webex webhook"));
  panel.append(lookup, preview, review);
  return { panel, clear };
}
