// The full invitation exists only in the response to its creation.
export function fileSharing({ api, node, file, name, path, visible }) {
  const pane = node("details", "", "file-sharing");
  const heading = node("summary", "External sharing");
  heading.setAttribute("aria-label", "External sharing: " + name);
  const status = node("p", "", "share-status");
  status.setAttribute("role", "status");
  const body = node("div");
  pane.append(heading, status, body);
  let generation = 0;
  const active = id => generation === id && pane.open && visible();
  const links = path + "/external-links";
  const checkLink = link => api(links + "?active=" + encodeURIComponent(link.id), {method:"HEAD"});
  const when = value => new Date(value).toLocaleString(undefined, {
    dateStyle: "medium", timeStyle: "short"
  });
  function button(label, handler, kind = "secondary") {
    const control = node("button", label, kind);
    control.type = "button";
    control.onclick = handler;
    return control;
  }
  function failure(error, changed) {
    body.replaceChildren();
    if ([401, 403, 404].includes(error.status)) {
      status.textContent = "Sharing is no longer available for this file or link. Refresh the task to check access.";
    } else {
      status.textContent = error.status === 412 ? "The recipient list changed. Check the current links."
        : changed
        ? "We couldn't confirm that change. Check the current links before trying again."
        : "We couldn't load sharing details.";
      body.append(button("Check current links", () => load()));
    }
  }
  function recipient(item, id, row, actionLabel = "Revoke") {
    const revoke = button(actionLabel, async () => {
      if (!active(id) || revoke.disabled ||
          !confirm("Revoke the link for " + item.recipient + " to " + file.label + "? Any pending code will stop working.")) return;
      revoke.disabled = true;
      try {
        await api("/artifact-links/" + item.id + "/revoke", {method:"POST"});
        if (active(id)) {
          heading.focus();
          await load("Link revoked for " + item.recipient + ".");
        }
      } catch (error) { if (active(id)) failure(error, true); }
    });
    revoke.setAttribute("aria-label", actionLabel + " link for " + item.recipient + ", expires " + when(item.expires_at));
    row.append(revoke);
  }
  function showCreated(link, recipientEmail) {
    const id = ++generation;
    const created = node("div", "", "share-created"), label = node("label", "Private download link");
    const url = node("input");
    url.readOnly = true;
    url.autocomplete = "off";
    url.value = location.origin + link.path;
    label.append(url);
    const copy = button("Copy link", async () => {
      if (!active(id) || copy.disabled) return;
      copy.disabled = true;
      try {
        await checkLink(link);
      } catch (error) {
        if (active(id)) failure(error, false);
        return;
      }
      if (!active(id)) return;
      copy.disabled = false;
      try {
        await navigator.clipboard.writeText(url.value);
        if (active(id)) status.textContent = "Link copied. Send it to " + recipientEmail + ".";
      } catch {
        if (!active(id)) return;
        url.select();
        status.textContent = "The link is selected. Copy it with your device's copy command.";
      }
    }, "");
    created.append(node("strong", recipientEmail), node("small", "Expires " + when(link.expires_at)),
      label, node("small", "Copy this link now. You can revoke it later, but you can't reopen it."),
      copy, button("Done", () => { heading.focus(); load(); }));
    recipient({...link, recipient:recipientEmail}, id, created);
    body.replaceChildren(created);
    status.textContent = "Link created. Only this recipient can get a verification code.";
    copy.focus();
  }
  function invitation(id) {
    const form = node("form");
    const email = node("input"), days = node("select");
    Object.assign(email, {type:"email", required:true, maxLength:254, autocomplete:"off",
      placeholder:"name@company.com", spellcheck:false});
    for (const day of [1, 3, 7, 14, 30]) days.append(new Option(day + (day === 1 ? " day" : " days"), day));
    days.value = "7";
    const address = node("label", "Recipient email"), duration = node("label", "Access for");
    address.append(email);
    duration.append(days);
    const fields = node("div", "", "share-fields");
    fields.append(address, duration);
    const expiry = node("small");
    function deadline() {
      const chosen = Date.now() + Number(days.value) * 86400000;
      return when(Math.min(chosen, Date.parse(file.expires_at)));
    }
    days.onchange = () => { expiry.textContent = "Access ends by " + deadline() + "."; };
    days.onchange();
    const create = node("button", "Create private link");
    form.append(node("p", "Share only this revision. The recipient needs a code sent to their email to download it."),
      fields, expiry, create);
    form.onsubmit = async event => {
      event.preventDefault();
      if (!active(id) || create.disabled) return;
      const to = email.value.trim();
      if (!confirm("Create a link to " + file.label + " for " + to + " until " + deadline() + "?")) return;
      const payload = JSON.stringify({recipient:to, days:Number(days.value)});
      const sending = ++generation;
      status.textContent = "Creating link...";
      body.replaceChildren();
      try {
        const link = await api(path + "/external-link", {method:"POST", body:payload});
        if (!active(sending)) return;
        await checkLink(link);
        if (active(sending)) showCreated(link, to);
      } catch (error) { if (active(sending)) failure(error, true); }
    };
    return form;
  }

  async function load(message = "") {
    const id = ++generation;
    body.replaceChildren();
    status.textContent = "Checking access...";
    const entries = node("div", "", "share-entries");
    const more = button("More recipients", () => read(more.dataset.cursor));
    async function read(after) {
      if (!active(id) || more.disabled) return;
      more.disabled = true;
      try {
        const endpoint = links + (after ? "?after=" + encodeURIComponent(after) : "");
        let tag;
        const data = await api(endpoint, {}, headers => { tag = headers.get("ETag"); });
        if (!active(id)) return;
        // Read access to a published file can outlive permission to share it.
        if (!tag) throw new Error("Could not verify recipients.");
        await api(endpoint, {method:"HEAD", headers:{"If-Match":tag}});
        if (!active(id)) return;
        if (!after) {
          status.textContent = message;
          if (data.status === "available") body.append(invitation(id));
          else body.append(node("p", data.status === "restricted"
            ? "Source permissions or company policy prevent external sharing."
            : "An administrator needs to connect email verification before you can share a file."));
          if (data.items.length) body.append(node("h5", "Current links"), entries, more);
        }
        let first;
        for (const item of data.items) {
          const row = node("div", "", "share-person"), info = node("div");
          info.append(node("strong", item.recipient), node("small", "Expires " + when(item.expires_at)));
          row.append(info);
          recipient(item, id, row);
          entries.append(row);
          first ??= row.querySelector("button");
        }
        more.hidden = !data.next_after;
        more.dataset.cursor = data.next_after || "";
        more.disabled = false;
        if (after) (first || heading).focus();
      } catch (error) { if (active(id)) failure(error, false); }
    }
    await read();
  }
  pane.ontoggle = () => {
    if (pane.open) load();
    else { ++generation; body.replaceChildren(); status.textContent = ""; }
  };
  return pane;
}
