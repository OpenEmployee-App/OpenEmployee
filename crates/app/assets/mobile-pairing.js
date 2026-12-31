// The browser may not allow an automatic app handoff after asynchronous
// approval. Keep one explicit return in memory, never a second grant.
export function mobilePairing({ api, node, challenge, current }) {
  const origin = location.origin;
  const panel = node("dialog", "", "passkey-dialog");
  const title = node("h2", "Connect this device?");
  title.id = "mobile-pair-title";
  panel.setAttribute("aria-labelledby", title.id);
  const hint = node("p", "Continue only if you started this in the OpenEmployee app and the following code matches. This gives that device access to your work and decisions for up to 15 minutes.");
  hint.setAttribute("role", "status");
  const fingerprint = node("strong", challenge.slice(0, 8).toUpperCase());
  const line = node("p");
  line.append(fingerprint);
  const cancel = node("button", "Cancel"), allow = node("button", "Connect device");
  let callback, timer, closed = false;
  const active = () => !closed && panel.open && current() && location.origin === origin;
  function forget() {
    clearTimeout(timer);
    callback = challenge = null;
    allow.disabled = true;
    allow.onclick = null;
    fingerprint.textContent = "";
    line.hidden = true;
  }
  function dispose() {
    if (closed) return;
    closed = true;
    forget();
    window.removeEventListener("pagehide", dispose);
    document.removeEventListener("visibilitychange", visibility);
    if (panel.open) panel.close();
    panel.remove();
  }
  function visibility() {
    if (document.hidden) dispose();
  }
  function end(heading, text) {
    forget();
    title.textContent = heading;
    hint.textContent = text;
    allow.hidden = true;
    cancel.textContent = "Close";
    cancel.focus();
  }
  cancel.onclick = panel.onclose = dispose;
  allow.onclick = async () => {
    if (!active() || allow.disabled || !challenge) return;
    allow.disabled = true;
    // Charge the whole round trip against the server's original lifetime.
    // Recheck both clocks on the tap even if background timers were delayed.
    const start = performance.now(), wall = Date.now();
    let lifetime = 0;
    const remaining = () => lifetime - Math.max(performance.now() - start, Date.now() - wall);
    const expired = () => end("Connection expired", "Start a new sign-in in the app.");
    try {
      const { code } = await api("/mobile/authorize", {
        method:"POST", body:JSON.stringify({challenge}), redirect:"error"
      }, headers => { lifetime = Number(headers.get("x-oe-pairing-lifetime-ms")); });
      if (!active() || document.hidden) return dispose();
      if (!Number.isSafeInteger(lifetime) || lifetime <= 0 || lifetime > 120000 || remaining() <= 0) return expired();
      if (typeof code !== "string" || !/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(code)) throw new Error();
      const url = new URL("openemployee://paired");
      url.searchParams.set("code", code);
      url.searchParams.set("state", challenge);
      forget();
      callback = url.href;
      title.textContent = "Connection approved";
      hint.textContent = "If the app did not open, return to it below.";
      cancel.textContent = "Close";
      allow.textContent = "Return to OpenEmployee";
      allow.disabled = false;
      allow.onclick = event => {
        if (!event.isTrusted) return;
        if (!active() || document.hidden) return dispose();
        if (!callback || remaining() <= 0) return expired();
        const target = callback;
        end("Return to the app", "If the app did not open, start a new sign-in.");
        try { location.replace(target); } catch { /* The one explicit return was consumed. */ }
      };
      timer = setTimeout(expired, remaining());
      allow.focus();
      try { location.replace(callback); } catch { /* Keep the user-activated return available. */ }
    } catch {
      if (active()) end("Could not pair this device", "Start a new sign-in in the app.");
    }
  };
  window.addEventListener("pagehide", dispose);
  document.addEventListener("visibilitychange", visibility);
  panel.append(title, hint, line, cancel, allow);
  document.body.append(panel);
  panel.showModal();
  cancel.focus();
  return dispose;
}
