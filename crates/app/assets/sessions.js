import { passkeySettings } from "./passkeys.js";

export function signInDesk({ api, node, byId, permissions, disconnect }) {
  const root = byId("sign-ins");
  const method = { local: "Local token", chat: "Chat verification", oidc: "Company SSO", saml: "Company SSO (SAML)", passkey: "Passkey" };
  const stamp = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "long" });
  const time = value => value ? stamp.format(new Date(value)) : "Unknown";
  let generation = 0;
  function clear() {
    generation++;
    root.querySelector("dialog")?.close();
    root.replaceChildren();
    root.hidden = true;
    root.removeAttribute("aria-busy");
  }
  function button(label, action, style = "secondary") {
    const b = node("button", label, style);
    b.type = "button";
    b.onclick = action;
    return b;
  }
  function report(cause, access = false) {
    if ([401, 403].includes(cause.status)) return disconnect();
    const alert = node("p", cause.message, "notice error");
    alert.setAttribute("role", "alert");
    const reload = access ? button("Refresh access", explain) : button("Refresh sign-ins", () => open());
    root.replaceChildren(alert, reload);
    reload.focus({ preventScroll: true });
  }
  async function open(after = null, message = "") {
    clear();
    const ticket = generation;
    const active = () => ticket === generation;
    root.hidden = false;
    const notice = node("p", "Checking sign-ins...", "notice");
    notice.setAttribute("role", "status");
    root.append(notice);
    root.setAttribute("aria-busy", "true");
    let page;
    try {
      page = await api("/local/sessions" + (after ? "?after=" + encodeURIComponent(after) : ""));
    } catch (cause) {
      if (active()) report(cause);
      return;
    } finally {
      if (active()) root.removeAttribute("aria-busy");
    }
    if (!active()) return;
    const title = node("div"), header = node("div", "", "usage-head");
    const heading = node("h1", "My sign-ins");
    heading.tabIndex = -1;
    title.append(node("p", "YOUR ACCOUNT", "eyebrow"), heading);
    const actions = node("div", "", "usage-actions");
    actions.append(button("My access", explain), button("Refresh sign-ins", () => open()));
    header.append(title, actions);
    const full = page.independently_verified;
    const count = page.total_others;
    const summary = node("section", "", "panel");
    summary.append(node("h2", "This sign-in"), details(page.current),
      node("p", full ? "You can end other OpenEmployee sign-ins for this account." :
        "You can end your other local sign-ins. Verify your identity through chat or OpenID Connect to manage other sign-ins too."),
      node("small", "Ending a sign-in does not sign you out of your identity provider or stop assigned work."));
    const others = node("section", "", "panel");
    const tools = node("div", "", "usage-row");
    tools.append(node("h2", (full ? "Other sign-ins" : "Other local sign-ins") + " (" + count + ")"));
    if (count) tools.append(button(full ? "End all other sign-ins" : "End all other local sign-ins", () => confirm()));
    others.append(tools);
    if (!count) others.append(node("p", "No other sign-ins in this list."));
    for (const session of page.others) {
      const row = node("div", "", "usage-row sign-in-row");
      const end = button("End sign-in", () => confirm(session));
      end.setAttribute("aria-label", "End sign-in " + session.id.slice(0, 8));
      row.append(details(session), end);
      others.append(row);
    }
    const pages = node("div", "", "usage-row");
    if (after) pages.append(button("First page", () => open()));
    if (page.next_after) pages.append(button("Next page", () => open(page.next_after)));
    if (pages.childElementCount) others.append(pages);
    root.replaceChildren(header, notice, summary, others);
    passkeySettings({ root, api, node, button, disconnect, active });
    notice.textContent = message;
    heading.focus({ preventScroll: true });

    function details(item) {
      const body = node("div", "", "sign-in-info");
      body.append(node("strong", method[item.method] + " / " + item.id.slice(0, 8)),
        node("small", "Issued: " + time(item.issued_at)),
        node("small", "Expires: " + time(item.expires_at)));
      return body;
    }
    function confirm(session) {
      if (!active()) return;
      const dialog = node("dialog", "", "usage-dialog");
      const prompt = node("h2", session ? "End this sign-in?" : "End other sign-ins?");
      prompt.id = "confirm-end-sign-in";
      dialog.setAttribute("aria-labelledby", prompt.id);
      const cancel = button("Cancel", () => dialog.close());
      const controls = node("div", "", "usage-actions");
      controls.append(cancel, button("Confirm", async () => {
        if (!active() || !dialog.open) return;
        dialog.close();
        const request = session ? { scope: "one", id: session.id } : { scope: "others", revision: page.revision };
        root.setAttribute("aria-busy", "true");
        root.replaceChildren(notice);
        notice.textContent = "Ending sign-ins...";
        try {
          const { ended } = await api("/local/sessions/revoke", { method: "POST", body: JSON.stringify(request) });
          if (active()) await open(null, ended === 1 ? "One sign-in ended." : ended + " sign-ins ended.");
        } catch (cause) {
          if (!active()) return;
          root.removeAttribute("aria-busy");
          report(cause);
        }
      }, ""));
      dialog.append(prompt, session ? details(session) :
        node("p", "This ends " + count + (full ? " other sign-in" : " other local sign-in") +
          (count === 1 ? "." : "s across every page.")),
        node("p", "Your current sign-in stays active."), controls);
      dialog.onclose = () => dialog.remove();
      root.append(dialog);
      dialog.showModal();
      cancel.focus();
    }
  }
  async function explain() {
    clear();
    const ticket = generation;
    root.hidden = false;
    const notice = node("p", "Checking your access...", "notice");
    notice.setAttribute("role", "status");
    root.append(notice);
    root.setAttribute("aria-busy", "true");
    let result;
    try {
      result = await api("/local/my-access");
    } catch (cause) {
      if (ticket === generation) report(cause, true);
      return;
    } finally {
      if (ticket === generation) root.removeAttribute("aria-busy");
    }
    if (ticket !== generation) return;
    const title = node("div"), header = node("div", "", "usage-head");
    const heading = node("h1", "My access");
    heading.tabIndex = -1;
    title.append(node("p", "YOUR ACCOUNT", "eyebrow"), heading);
    const actions = node("div", "", "usage-actions");
    actions.append(button("Back to sign-ins", () => open()), button("Refresh access", explain));
    header.append(title, actions);

    const summary = node("section", "", "panel");
    summary.append(node("p", result.admin ? "Company administrator" : "Employee", "eyebrow"),
      node("h2", "Local permissions"),
      node("p", "These permissions apply inside OpenEmployee. Team work, assignments and connected apps have separate access rules."),
      node("small", "Checked " + time(result.checked_at) + ". Each action checks access again."));
    const proof = node("section", "", "panel");
    proof.append(node("h2", "Personal consent"),
      node("p", result.independently_verified
        ? "This sign-in has independent proof of your identity. A worker still needs a separate grant for your personal app access."
        : "This sign-in cannot authorize use of your personal app access. Verify your identity through a connected chat account or OpenID Connect first."));

    const blocked = {
      requires_query_history: "Requires the Read search history permission.",
      operator_content_disabled: "History settings prevent operators from reading saved search text.",
      export_disabled: "History settings disable exports."
    };
    for (const item of result.permissions) {
      const status = !item.granted ? "Not granted" : item.blocked_by.length ? "Restricted" : "Granted";
      const entry = node("details", "", "permission-entry");
      entry.dataset.access = status;
      const label = node("summary");
      label.append(node("strong", permissions[item.permission]), node("span", status, "badge"));
      entry.append(label);
      entry.open = (item.granted && !result.admin) || item.blocked_by.length > 0;
      if (!item.granted) {
        entry.append(node("p", "No active local role grants this permission. Ask an administrator to check your role, group membership and expiry."));
      } else {
        if (result.admin) entry.append(node("p", "Granted by your company administrator role."));
        for (const path of item.sources) {
          const assignment = path.group ? " through group " + path.group : " assigned directly";
          const expiry = path.expires_at ? "Expires " + time(path.expires_at) : "No scheduled expiry";
          entry.append(node("p", path.role + assignment), node("small", expiry));
        }
        if (item.sources.length < item.source_count) {
          entry.append(node("small", "Showing " + item.sources.length + " of " + item.source_count + " active assignments."));
        }
        for (const reason of item.blocked_by) entry.append(node("p", blocked[reason], "access-limit"));
        if (item.permission === "read_query_content") {
          entry.append(node("small", "Saved text is visible only if you still have access to the underlying sources."));
        }
      }
      summary.append(entry);
    }
    root.replaceChildren(header, summary, proof);
    heading.focus({ preventScroll: true });
  }
  return { clear, open };
}
