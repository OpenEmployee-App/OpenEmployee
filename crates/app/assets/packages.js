export function packageDesk({ api, byId, node }) {
  const panel = byId("packages"), selector = byId("package-seat");
  const controls = byId("package-controls"), list = byId("package-list");
  const notice = byId("package-notice");
  let workspaces = [], generation = 0;

  function say(text, error = false) {
    notice.textContent = text;
    notice.classList.toggle("error", error);
  }

  function clear() {
    generation++;
    workspaces = [];
    panel.hidden = true;
    for (const target of [selector, controls, list]) target.replaceChildren();
    say("");
  }

  async function refresh() {
    const ticket = ++generation, previous = selector.value;
    const rows = await api("/package-workspaces");
    if (ticket !== generation) return;
    if (!rows.length) return clear();
    workspaces = rows;
    const names = new Map();
    for (const row of rows) names.set(row.name, (names.get(row.name) || 0) + 1);
    selector.replaceChildren(new Option("Choose an AI employee", ""), ...rows.map(row =>
      new Option(names.get(row.name) > 1 ? row.name + " (" + row.id + ")" : row.name, row.id)));
    if (rows.some(row => row.id === previous)) selector.value = previous;
    else if (rows.length === 1) selector.value = rows[0].id;
    panel.hidden = false;
    await display();
  }

  function action(label, run, primary = false) {
    const button = node("button", label, primary ? "" : "secondary");
    button.type = "button";
    const ticket = generation;
    button.addEventListener("click", async () => {
      if (ticket !== generation) return;
      button.disabled = true;
      try { await run(); }
      catch (error) { if (ticket === generation) say(error.message, true); }
      finally { button.disabled = false; }
    });
    return button;
  }

  function form(title, fields, submit) {
    const details = node("details"), form = node("form");
    details.append(node("summary", title), form);
    for (const [name, label, type, options] of fields) {
      const input = node(options ? "select" : "input");
      if (options) input.append(...options.map(source => new Option(source.base_url, source.id)));
      else input.type = type;
      input.name = name;
      input.required = name !== "reviewer_id";
      if (name === "sha256") input.pattern = "[0-9a-f]{64}";
      const field = node("label", label);
      field.append(input);
      form.append(field);
    }
    const send = node("button", title);
    form.append(send);
    const ticket = generation;
    form.addEventListener("submit", async event => {
      event.preventDefault();
      if (ticket !== generation) return;
      send.disabled = true;
      try { await submit(Object.fromEntries(new FormData(form))); }
      catch (error) { if (ticket === generation) say(error.message, true); }
      finally { send.disabled = false; }
    });
    controls.append(details);
  }

  async function display(message) {
    const ticket = ++generation;
    controls.replaceChildren();
    list.replaceChildren();
    const seat = workspaces.find(row => row.id === selector.value);
    if (!seat) return say("");
    say("Loading packages...");
    const root = `/workspaces/${seat.id}`;
    const [sources, releases] = await Promise.all([api(root + "/package-sources"), api(root + "/packages")]);
    if (ticket !== generation) return;
    say(message || "");
    const change = async (path, data, success) => {
      if (ticket !== generation) return;
      await api(root + path, data ? {method: "POST", body: JSON.stringify(data)} : {method: "DELETE"});
      if (ticket === generation) await display(success);
    };
    if (seat.can_register || seat.can_stage) controls.append(node("h3", "Sources and staging"));
    if (seat.can_stage && !seat.can_register && !sources.length) {
      controls.append(node("p", "An administrator must register a package source before you can stage software."));
    }
    if (seat.can_register) {
      form("Register source", [["base_url", "Mirror URL", "url"], ["reviewer_id", "Reviewer ID (optional)", "text"]],
        input => change("/package-sources", {...input, reviewer_id: input.reviewer_id || null}, "Source registered."));
      for (const source of sources) {
        const row = node("div", "", "package-source");
        const origin = node("div");
        origin.append(node("code", source.base_url), node("small", source.reviewer_id
          ? "Assigned reviewer: " + source.reviewer_id : "Administrator review"));
        row.append(origin, action("Remove source", () => {
          if (confirm(`Withdraw all packages from ${source.base_url} for ${seat.name}? Queued jobs using them will stop.`)) {
            return change(`/package-sources/${source.id}`, null, "Source removed and dependent jobs held.");
          }
        }));
        controls.append(row);
      }
    }
    if (seat.can_stage && sources.length) {
      form("Stage package", [["source_id", "Approved source", null, sources], ["name", "Module name", "text"],
        ["version", "Version", "text"], ["sha256", "SHA-256 (lowercase)", "text"]],
        input => change("/packages", input, "Package retrieved. Check its review status below."));
    }
    if (!releases.length) list.append(node("p", "No packages staged for this workspace.", "tool-empty"));
    const rank = r => r.revoked ? 2 : r.approved_by ? 1 : 0;
    releases.sort((a, b) => rank(a) - rank(b));
    for (const release of releases) renderRelease({ root, seat, release, sources, change, ticket });
  }

  function renderRelease({root, seat, release, sources, change, ticket}) {
    const row = node("article"), detail = node("div"), buttons = node("div", "", "package-actions");
    const source = sources.find(entry => entry.id === release.source_id);
    const state = release.revoked ? "Revoked" : release.approved_by ? "Approved" : "Awaiting review";
    const path = `/packages/${release.id}`;
    const canReview = !release.revoked && (seat.can_register || seat.review_sources.includes(release.source_id));
    const review = approve => change(path + "/review", {sha256: release.sha256, approve},
      approve ? "Exact version approved." : "Package withdrawn and dependent jobs held.");
    const heading = node("header", "", "tool-heading"), identifiers = node("details");
    heading.append(node("h3", `${release.name} / ${release.version}`),
      node("span", state, release.revoked ? "badge revoked" : release.approved_by ? "badge" : "badge tool-attention"));
    identifiers.append(node("summary", "Package details"), node("code", `SHA-256: ${release.sha256}`),
      node("code", `Package ID: ${release.id}`));
    row.append(heading, node("p", source?.base_url || "Source removed"), identifiers, buttons, detail);
    buttons.append(action("Inspect source", async () => {
      const bytes = await api(root + path);
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
      const hash = Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
      if (ticket !== generation) return;
      if (hash !== release.sha256) throw new Error("Downloaded source does not match the staged digest.");
      identifiers.open = true;
      detail.replaceChildren(node("p", `${bytes.byteLength} bytes / SHA-256 verified`),
        node("pre", new TextDecoder("utf-8", {fatal:true}).decode(bytes)));
      if (canReview && !release.approved_by) detail.append(action("Approve this version", () => review(true), true));
    }));
    if (canReview) buttons.append(action("Revoke", () => {
      if (confirm(`Withdraw ${release.name} ${release.version} for ${seat.name}? Queued jobs using it will stop.`)) return review(false);
    }));
    list.append(row);
  }

  selector.addEventListener("change", () => display().catch(error => say(error.message, true)));
  byId("refresh-packages").onclick = () => refresh().catch(error => say(error.message, true));
  return { clear, refresh };
}
