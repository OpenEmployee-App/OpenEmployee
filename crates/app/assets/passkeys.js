// The only value kept in memory for a passkey sign-in is the CSRF proof.
// Requests use the HttpOnly session cookie and never persist credentials here.
const base = "/api/v1/local/passkeys";
const available = fetch(base + "/available", { cache: "no-store", credentials: "omit" })
  .then(r => r.ok && r.json()).then(info => Boolean(info?.enabled)).catch(() => false);

function ready() {
  if (!window.PublicKeyCredential?.parseCreationOptionsFromJSON ||
      !window.PublicKeyCredential?.parseRequestOptionsFromJSON || !window.isSecureContext) {
    throw new Error("Open this workspace over HTTPS in a current browser to use passkeys.");
  }
}

async function post(path, data = {}, token) {
  const headers = new Headers({ "Content-Type": "application/json" });
  if (token) headers.set("Authorization", "Bearer " + token);
  const r = await fetch(base + path, { method: "POST", headers, body: JSON.stringify(data),
    credentials: "same-origin", cache: "no-store" });
  if (path === "/recover/start" && [401, 403].includes(r.status)) {
    throw new Error("Could not verify that code. Try another saved code. If your invitation expired, ask for a new one.");
  }
  if (!r.ok) throw new Error("Could not verify that request. Sign in again or use a different recovery code.");
  return r.json();
}

function message(error) {
  return error.name === "NotAllowedError" ? "No passkey was confirmed. Try again when you are ready." :
    error.name === "InvalidStateError" ? "This device already has a passkey for this account. Choose another authenticator." :
    error.message;
}

function dialog(node, title) {
  const box = node("dialog", "", "usage-dialog passkey-dialog");
  const heading = node("h2", title);
  box.setAttribute("aria-label", title);
  box.append(heading);
  box.onclose = () => { box.replaceChildren(); box.remove(); };
  document.body.append(box);
  return box;
}

function showCodes(node, codes) {
  const box = dialog(node, "Save your recovery codes");
  box.append(node("p", "Keep these codes somewhere safe, separate from this device. Each code can start one passkey replacement. You will only see this list once."));
  const list = node("textarea");
  list.readOnly = true;
  list.autocomplete = "off";
  list.spellcheck = false;
  list.rows = 8;
  list.setAttribute("aria-label", "Single-use recovery codes");
  list.value = codes.join("\n");
  const copy = node("button", "Select all codes", "secondary");
  copy.onclick = () => { list.focus(); list.select(); };
  const done = node("button", "I saved my codes");
  done.onclick = () => { list.value = ""; box.close(); };
  const row = node("div", "", "usage-actions");
  row.append(copy, done);
  box.append(list, node("p", "All previous sign-ins have ended. Sign in again with your passkey."), row);
  box.oncancel = e => e.preventDefault();
  box.showModal();
}

function enroll(node, submit, reset, recover = false) {
  const box = dialog(node, recover ? "Set up or recover a passkey" : "Add a passkey");
  const reason = recover ? "Enter your private invitation or a recovery code. A code is used when the device prompt opens, even if you cancel. Recovery removes all previous passkeys and codes." :
    "Confirm with your device PIN or biometric check. You will need a passkey for future sign-ins. Adding one signs you out on all devices.";
  const form = node("form");
  const field = (name, type, max) => {
    const label = node("label", name), input = node("input");
    input.type = type;
    input.maxLength = max;
    input.required = true;
    input.autocomplete = "off";
    input.spellcheck = false;
    label.append(input);
    form.append(label);
    return input;
  };
  const label = field("Passkey name", "text", 80);
  label.placeholder = "For example, work laptop";
  const secret = recover ? field("Invitation or recovery code", "password", 90) : null;
  const notice = node("p", "", "notice error");
  notice.setAttribute("role", "alert");
  const actions = node("div", "", "usage-actions"), cancel = node("button", "Cancel", "secondary");
  cancel.type = "button";
  cancel.onclick = () => box.close();
  const confirm = node("button", "Create passkey");
  actions.append(cancel, confirm);
  form.append(notice, actions);
  box.append(node("p", reason), form);
  form.onsubmit = async event => {
    event.preventDefault();
    confirm.disabled = cancel.disabled = true;
    box.oncancel = e => e.preventDefault();
    notice.textContent = "";
    try {
      ready();
      const input = { label: label.value.trim() };
      if (secret) { input.code = secret.value.trim(); secret.value = ""; }
      const start = await submit("start", input);
      const passkey = await navigator.credentials.create({
        publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(start.publicKey)
      });
      const result = await submit("finish", { id: start.id, credential: passkey.toJSON() });
      box.close();
      await reset();
      if (result.recovery_codes.length) showCodes(node, result.recovery_codes);
    } catch (cause) {
      notice.textContent = message(cause);
      if (secret && box.open) secret.focus();
    } finally {
      confirm.disabled = cancel.disabled = false;
      box.oncancel = null;
    }
  };
  box.showModal();
}

export function setupPasskeys({ byId, node, connect }) {
  const login = byId("passkey-login");
  const error = byId("signin-error");
  const reset = () => connect("");
  async function signIn(oidc, active = () => true) {
    login.disabled = true;
    error.textContent = "";
    try {
      ready();
      const start = await post("/login/start");
      if (!active()) return;
      const key = await navigator.credentials.get({
        publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(start.publicKey)
      });
      if (!active()) return;
      const { desk } = await post("/login/finish", { id: start.id, credential: key.toJSON(), oidc });
      if (active()) await connect({ desk });
    } catch (cause) {
      if (active()) error.textContent = message(cause);
    } finally {
      login.disabled = false;
    }
  }
  available.then(enabled => { byId("passkey-actions").hidden = !enabled; });
  login.onclick = () => signIn();
  byId("passkey-recover").onclick = () => enroll(node,
    (step, data) => post("/recover/" + step, data), reset, true);
  return async (token, active) => {
    const enabled = await available;
    if (!active()) return;
    const required = enabled && (await post("/oidc", {}, token)).required;
    if (active()) return required ? signIn(token, active) : connect(token);
  };
}

export async function passkeySettings({ root, api, node, button, disconnect, active }) {
  if (!await available || !active()) return;
  const panel = node("section", "", "panel passkey-settings");
  root.append(panel);
  panel.append(node("h2", "Passkeys"));
  let state;
  try { state = await api("/local/passkeys"); }
  catch { panel.append(node("p", "Passkeys could not be loaded. Refresh your sign-ins.")); return; }
  if (!active()) return;
  if (!state.registered) panel.append(node("p", "Use your device PIN, face or fingerprint to sign in. Your device keeps that information private."));
  const action = async (path, data) => {
    if (!active()) throw new Error("Sign-in changed. Start again.");
    return api("/local/passkeys/" + path, { method: "POST", body: JSON.stringify(data) });
  };
  for (const key of state.keys) {
    const item = node("div", "", "usage-row sign-in-row"), info = node("div", "", "sign-in-info");
    info.append(node("strong", key.label + (key.current ? " (this sign-in)" : "")),
      node("small", key.last_used_at ? "Last used " + new Date(key.last_used_at).toLocaleString() : "Not used yet"));
    item.append(info);
    if (state.editable && !key.current) item.append(button("Remove", () => {
      const box = dialog(node, "Remove this passkey?");
      box.append(node("p", key.label + " will stop working and all devices will be signed out. Your current passkey will still work."));
      const controls = node("div", "", "usage-actions");
      const cancel = button("Cancel", () => box.close());
      const approve = button("Remove passkey", async () => {
        approve.disabled = true;
        try { await action("remove", { id: key.id }); box.close(); await disconnect(); }
        catch { box.append(node("p", "Refresh your sign-ins before trying again.", "notice error")); }
      }, "");
      controls.append(cancel, approve);
      box.append(controls);
      box.showModal();
    }));
    panel.append(item);
  }
  if (state.editable && state.keys.length < 8) {
    panel.append(button(state.registered ? "Add another passkey" : "Set up a passkey", () => {
      enroll(node, (step, data) => action("register/" + step, data), disconnect);
    }));
  }
  if (!state.editable) panel.append(node("p", state.registered ?
    "Sign in again with your passkey to make changes within five minutes." :
    "For first setup, use a fresh company sign-in, verify your identity in Knowledge, or use a fresh local administrator sign-in."));
  const licenses = node("a", "Passkey and other library notices");
  licenses.href = "/assets/passkey-notices.txt";
  licenses.target = "_blank";
  licenses.rel = "noopener";
  panel.append(licenses);
}
