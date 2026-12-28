// Present eligibility only. The broker checks again when the approval is used.
export function reviewProof({ node, request, current, scope, button }) {
  const check = node("button", "Check this device", "secondary");
  check.type = "button";
  check.style.margin = "0 .65rem .65rem 0";
  const note = node("p", "Use your passkey on a managed device.", "notice");
  note.setAttribute("role", "status");
  const reference = node("details");
  reference.hidden = true;
  const code = node("code");
  code.style.overflowWrap = "anywhere";
  reference.append(node("summary", "Device check reference"), code);
  scope.after(note, reference, check);
  const active = () => current() && check.isConnected && button.isConnected;
  let expiration;
  check.onclick = async () => {
    if (!active() || check.disabled || button.getAttribute("aria-disabled") === "true") return;
    clearTimeout(expiration);
    button.disabled = check.disabled = true;
    note.textContent = "Checking this sign-in...";
    reference.hidden = true;
    try {
      const status = await request("/enterprise/posture", { method: "POST" });
      if (!active()) return;
      const until = Date.parse(status.valid_until);
      const remaining = until - Date.now();
      if (status.on_hold) {
        note.textContent = "This device is on hold. Ask your administrator to review it.";
      } else if (remaining > 0) {
        note.textContent = "Verified until " + new Date(until).toLocaleTimeString() + ". Approval ends by then.";
        button.disabled = false;
        button.focus();
        expiration = setTimeout(() => {
          if (!active()) return;
          button.disabled = true;
          note.textContent = "The device check expired. Check again before approving.";
        }, Math.min(remaining, 300000));
      } else {
        note.textContent = "Complete your company device check for this sign-in, then check again.";
        code.textContent = status.challenge;
        reference.hidden = false;
      }
    } catch (error) {
      if (!active()) return;
      note.textContent = [401,403].includes(error.status) ? "Sign in with your passkey first."
        : "Device verification is unavailable. Try again or contact your administrator.";
    } finally {
      if (active()) check.disabled = false;
    }
  };
}
