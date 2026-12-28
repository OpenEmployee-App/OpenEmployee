const path = "/chat-setup/zoho-cliq";
export const zohoId = "[1-9][0-9]{0,31}";

async function fingerprint(value) {
  try {
    const der = Uint8Array.from(atob(value), c => c.charCodeAt(0));
    const key = await crypto.subtle.importKey("spki", der,
      {name:"RSASSA-PKCS1-v1_5", hash:"SHA-256"}, false, ["verify"]);
    const {modulusLength, publicExponent} = key.algorithm;
    if (modulusLength < 2048 || modulusLength > 4096 || publicExponent.join(".") !== "1.0.1") return null;
    const digest = await crypto.subtle.digest("SHA-256", der);
    return Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("");
  } catch { return null; }
}

export function cliqSetup({ api, node, button, field, form, input, post, active, reload, teams }) {
  const panel = node("details", "", "hook-detail cliq-setup");
  const cli = node("details", "", "chat-guide");
  cli.append(node("summary", "Register a separate private bot"),
    node("p", "This optional CLI bot has no handlers or channels. It cannot receive requests."),
    node("code", "openemployee chat-setup zoho-cliq --help", "hook-proof"));
  panel.append(node("summary", "Zoho Cliq"), node("h3", "Connect a request channel"),
    node("p", "Use /openemployee in a US webhook extension. Only linked employees can start tasks. Test signed delivery before rollout."), cli);
  if (!window.isSecureContext || !crypto.subtle || !teams.length) {
    panel.append(node("p", teams.length ? "Open Work Desk over HTTPS to set up Cliq." : "Add a team before connecting Cliq."));
    return {panel, clear:() => {}};
  }
  const team = node("select");
  team.required = true;
  team.add(new Option("Select a team", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const label = input("text", {required:true, maxLength:80, placeholder:"Operations"});
  const origin = input("url", {required:true, maxLength:320, placeholder:"https://desk.example.org", spellcheck:false});
  if (location.protocol === "https:") origin.value = location.origin;
  const id = () => input("text", {required:true, inputMode:"numeric", pattern:zohoId, maxLength:32, placeholder:"Numeric ID"});
  const org = id(), extension = id();
  const chat = input("text", {required:true, autocomplete:"off", pattern:"CT_" + zohoId + "_" + zohoId,
    maxLength:68, spellcheck:false, placeholder:"CT_123456789_1234"});
  const key = input("text", {required:true, autocomplete:"off", spellcheck:false, maxLength:1024, placeholder:"Base64 public key"});
  const connection = crypto.randomUUID();
  const callback = node("code", "", "hook-proof");
  const endpoint = value => value + "/api/v1/ingress/zoho-cliq/" + connection;
  function address() {
    let url;
    try { url = new URL(origin.value); } catch { /* Show only complete public origins. */ }
    const host = url?.hostname ?? "";
    const valid = url?.protocol === "https:" && url.origin === origin.value && !url.port &&
      host.includes(".") && !host.endsWith(".localhost") && !/^[0-9.]+$/.test(host) &&
      host.length <= 253 && host.split(".").every(s => /^[a-z0-9-]{1,63}$/.test(s) && !s.startsWith("-") && !s.endsWith("-"));
    origin.setCustomValidity(origin.value && !valid ? "Enter an HTTPS domain without a port, path or trailing slash." : "");
    callback.hidden = !valid;
    callback.textContent = valid ? endpoint(origin.value) : "";
  }
  origin.addEventListener("input", address);
  address();
  const review = node("section", "", "chat-confirmation");
  review.setAttribute("aria-live", "polite");
  let version = 0;
  function clear() {
    version++;
    review.replaceChildren();
  }
  function wipe() {
    key.value = "";
    clear();
  }
  window.addEventListener("pagehide", wipe, {once:true});
  const setup = form(async () => {
    clear();
    const ticket = version;
    const current = () => active() && ticket === version && panel.open && panel.isConnected;
    const plan = {id:connection, label:label.value.trim(), team_id:team.value, origin:origin.value,
      organization_id:org.value, extension_id:extension.value, chat_id:chat.value, public_key:key.value.trim()};
    const hash = await fingerprint(plan.public_key);
    if (!current()) return;
    if (!hash) {
      wipe();
      throw new Error("Use the active RSA public key from Cliq Connectors. Do not paste a private key or token.");
    }
    const result = await post(path + "/preview", plan);
    if (!current()) return;
    const audience = endpoint(plan.origin);
    if (!result.digest || result.review?.audience !== audience || result.review.command !== "openemployee" ||
        result.review.reply !== "none" || result.review.key_sha256 !== hash || result.review.region !== "US" ||
        !Object.keys(plan).every(k => result.review.plan?.[k] === plan[k])) {
      throw new Error("The Cliq review does not match this extension. Check the settings and try again.");
    }
    const facts = node("dl", "", "hook-keys");
    for (const [name,value] of [["Connection", plan.label], ["Team", team.selectedOptions[0].text],
      ["Organization", plan.organization_id], ["US extension", plan.extension_id], ["Chat ID", plan.chat_id],
      ["Key SHA-256", hash], ["Webhook URL", audience]]) facts.append(node("dt", name), node("dd", value));
    const save = form(async () => {
      if (!current() || !save.isConnected) return;
      save.remove();
      try { await post(path, {plan, digest:result.digest}); } catch { /* Check committed settings below. */ }
      if (!current()) return;
      const apps = await api("/chat-setup/intake").catch(() => null);
      if (!current()) return;
      const record = apps?.items?.find(a => a.id === connection && a.provider === "zoho_cliq");
      if (!record || record.cliq_digest !== result.digest || record.team_id !== plan.team_id || record.label !== plan.label ||
          record.realm !== plan.organization_id || record.cliq_chat !== plan.chat_id ||
          record.cliq_extension !== plan.extension_id || record.audience !== audience) {
        throw new Error("Receiver not confirmed. Check the saved Cliq extension in Chat apps before trying again.");
      }
      await reload("Cliq receiver saved. Set the webhook URL and link an employee.", {cliq:connection});
    });
    const submit = button("Save Cliq receiver");
    save.append(submit);
    review.append(node("h3", "Review Cliq receiver"), facts,
      node("p", "Verify the fingerprint with your Cliq admin. The extension needs consent to share the user and chat IDs. Saving here does not install it."), save);
    setTimeout(() => { if (current() && submit.isConnected) submit.focus(); }, 0);
  });
  setup.addEventListener("input", clear);
  setup.addEventListener("change", clear);
  panel.addEventListener("toggle", () => { if (!panel.open) wipe(); });
  setup.append(field("Cliq connection name", label), field("Team for Zoho Cliq", team),
    field("Cliq callback origin", origin),
    node("small", "Use the URL below when creating the extension. Keep this page open until saved."), callback,
    field("Zoho organization ID", org),
    field("Cliq extension ID", extension), field("Channel chat ID", chat),
    node("small", "Use the chat ID beginning with CT_, not the numeric channel ID."),
    field("Cliq public key", key), node("small", "Use the active public key from Connectors. Never paste a private key."),
    button("Review Cliq receiver"));
  panel.append(setup, review);
  return {panel, clear() { wipe(); window.removeEventListener("pagehide", wipe); }};
}
