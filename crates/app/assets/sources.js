import { personalAccounts, personalSignIn } from "./source-signin.js";
import { labelRoster } from "./employee-labels.js";

const personalRead = new Map([
  ["public","Public source"],
  ["verify","Verify your identity before using a personal account."],
  ["disconnected","Connect your account to read this source."],
  ["pending","Finish signing in to read this source."],
  ["review","Review your account to finish connecting."],
  ["renewable","Your personal account will try to renew on your next read."],
  ["renewing","Your personal account is renewing. Check again shortly."],
  ["reconnect","Reconnect your personal account to read this source."],
  ["expired","Your personal access expired. Replace the credential."],
  ["connected","Uses your personal account for reads."]
]);

// Use the same short reference through selection, review and publication.
// The original ID is still the only value sent to the server.
export function sourceLabels(items) {
  const labels = labelRoster(items.map(({id, label}) => ({id, name:label})));
  return items.map((item, i) => labels[i].label ? {...item, label:labels[i].label, repeated:true} : item);
}

function destination(endpoint) {
  try {
    const url = new URL(endpoint);
    return url.host + url.pathname.replace(/\/$/, "");
  } catch {
    return "";
  }
}

// The connection picker selects the destination. Provider responses are
// rendered as text, and never become endpoints or credentials.
export function sourceDesk({ node, button, field, input, option, form, api, read, send, run,
  active, open, employee, admin, heading, connections, side, results, source, collections, verify }) {
  const panel = node("section", "", "source-console");
  const body = node("div");
  const rows = node("div", "", "source-records");
  const choices = node("div", "", "source-settings");
  let catalog, endpoints, current, sourcePicker;
  const article = (parent, label, text) => {
    const block = node("article");
    block.append(node("h3", label), node("p", text));
    parent.append(block);
    return block;
  };
  const password = () => {
    const box = input(false, 16384);
    box.type = "password";
    box.autocomplete = "off";
    box.spellcheck = false;
    return box;
  };
  async function manage(id = source?.connection_id) {
    [catalog, endpoints] = await Promise.all([read("catalog"), read("sources")]);
    if (!active()) return;
    endpoints = sourceLabels(endpoints);
    // The previous picker remains inert until the request finishes.
    sourcePicker = node("select");
    for (const item of endpoints) {
      const site = item.repeated && destination(item.endpoint);
      sourcePicker.append(option(item.id, site ? item.label + " / " + site : item.label));
    }
    if (admin) sourcePicker.append(option("", "Add a connection"));
    if (!sourcePicker.options.length) {
      results.replaceChildren(node("p", "No connected source has been shared with you."));
      if (employee.verified) results.append(accounts());
      return;
    }
    if (id != null && !endpoints.some(e => e.id === id)) {
      const back = button("Choose another source", () => run(() => manage(null)));
      results.replaceChildren(node("p", "This source is no longer available to you."), back);
      if (employee.verified) results.append(accounts());
      back.focus();
      return;
    }
    if (id != null) sourcePicker.value = id;
    sourcePicker.onchange = choose;
    panel.replaceChildren(field("Connection", sourcePicker), body);
    if (employee.verified) panel.append(accounts());
    results.replaceChildren(panel);
    choose();
    sourcePicker.focus();
  }
  const accounts = () => button("My connected accounts", () => run(() =>
    personalAccounts({node, button, read, send, run, active, results, manage})));
  connections.append(button("Connected sources", async event => {
    const opener = event.currentTarget;
    await run(() => manage());
    if (active() && document.activeElement === document.body) opener.focus();
  }));
  function manualAccount(connection) {
    const area = node("div");
    if (connection.identity) {
      const date = new Date(connection.expires_at);
      area.append(node("p", (date > new Date() ? "Personal reads until " : "Access expired ") + date.toLocaleString() + "."),
        button("Disconnect my account", () => run(async () => {
          await send("identities/" + connection.identity, null, "DELETE");
          if (active() && area.isConnected) await manage(connection.id);
          return "Account disconnected.";
        })));
    } else {
      const subject = input(), token = password(), until = input();
      token.required = true;
      until.type = "datetime-local";
      const access = form(async () => {
        const credential = token.value;
        token.value = "";
        await send("sources/" + connection.id + "/bind", { subject: subject.value.trim(), credential,
          expires_at: new Date(until.value).toISOString(), principal_id: employee.id });
        if (active() && area.isConnected) await manage(connection.id);
        return "Account connected.";
      });
      access.append(node("strong", "Personal reads"), field("Your app account", subject), field("Your access credential", token),
        field("Access expires", until), button("Connect my account", null, ""));
      area.append(access);
    }
    return area;
  }
  function choose() {
    body.replaceChildren(rows, choices);
    body.classList.remove("source-with-collections");
    rows.replaceChildren();
    choices.replaceChildren();
    current = endpoints.find(e => e.id === sourcePicker.value);
    if (!current) { if (admin) register(); return; }
    const provider = catalog.find(m => m.provider === current.provider);
    if (!provider) {
      choices.append(node("p", "This source needs an adapter that is not installed."));
      return;
    }
    const owned = current.owned;
    const path = "sources/" + current.id;
    const details = node("article");
    const metadata = node("details", "", "source-metadata");
    metadata.append(node("summary", "Connection details"), node("p", provider.variant),
      node("small", current.endpoint), node("p", provider.authorization), node("small", provider.synchronization));
    const account = node("div");
    const context = node("div", "", "source-context");
    context.append(node("h3", current.label), node("span", provider.variant));
    if (current.repeated) context.append(node("bdi", destination(current.endpoint), "source-site"));
    if (owned && admin) {
      const indexing = provider.access === "revalidate" && provider.operations.includes("scan");
      const facts = node("dl", "", "source-purposes");
      facts.append(node("dt", "Indexing account"), node("dd", !indexing ? "Live reads only"
        : current.anonymous ? "Public reads" : current.index_enabled ? "Configured" : "Not set up"));
      facts.append(node("dt", "Worker actions"), node("dd", "Separate tool grants"));
      if (["google.gmail", "microsoft.graph", "imap"].includes(current.provider)) {
        facts.append(node("dt", "Mail polling"), node("dd", "Separate mailbox setup"));
      }
      metadata.firstElementChild.after(facts);
    }
    details.append(context, account, metadata);
    choices.append(details);
    if (!current.anonymous) {
      personalSignIn({ node, button, read, send, run, active, employee, verify,
        account, connection:current, manualAccount, manage });
    } else account.append(node("p", "Public source. Requests carry no account credential."));
    const selected = collections.filter(c => c.connection_id === current.id);
    body.classList.toggle("source-with-collections", selected.length > 0);
    if (selected.length) rows.append(node("h2", "Collections (" + selected.length + ")"));
    for (const c of selected) {
      const entry = node("article", "", "source-collection");
      const top = node("div", "", "source-collection-title");
      const info = node("div");
      info.append(node("h3", c.label), node("small", (c.origin === "live" ? "Live only" : "Synchronized") + " / " + c.external_id));
      const actions = node("div", "", "sync-actions");
      top.append(info, actions);
      entry.append(top);
      if (c.owned && c.origin === "synchronized") {
        const view = syncView(c, current);
        const toggle = button("Sync status", () => run(async () => {
          if (view.host.isConnected) {
            view.host.remove();
            toggle.setAttribute("aria-expanded", "false");
            return;
          }
          entry.append(view.host);
          toggle.setAttribute("aria-expanded", "true");
          await view.load();
        }));
        toggle.setAttribute("aria-expanded", "false");
        actions.append(toggle);
      }
      actions.append(button("Open collection", () => open(c.id)));
      rows.append(entry);
    }
    if (!owned) return;
    if (admin && !current.anonymous && current.index_enabled) workerAccounts(path, details);
    if (admin && collections.some(c => c.connection_id === current.id && c.origin === "synchronized")) {
      notifications(path + "/notifications", details);
    }
    const notion = current.provider === "notion";
    if (notion && (!employee.verified || !current.identity)) {
      details.append(node("p", "Connect your own verified Notion account to select a page. The indexing account cannot select pages for you."));
      return;
    }
    const selection = node("details", "", "source-selection");
    selection.open = !rows.children.length;
    selection.append(node("summary", notion ? "Select a Notion page" : "Select a collection"));
    const name = input(), key = input(true, 512), modes = node("select");
    if (provider.operations.includes("search") || provider.operations.includes("read")) modes.append(option("live", "Live only"));
    if (provider.access === "revalidate" && current.index_enabled && provider.operations.includes("scan") && provider.operations.includes("read")) {
      modes.append(option("synchronized", "Index with read-back"));
    }
    const select = form(async () => {
      const response = await send(path + "/select", { label: name.value.trim(), external_id: key.value.trim(),
        synchronized: modes.value === "synchronized" });
      if (active()) await open(response.id, "Collection selected.");
    });
    const preview = node("section", "", "source-estimate");
    preview.setAttribute("aria-label", "Collection size and cost");
    const reader = current.identity, isPublic = current.anonymous;
    const inspect = button("Preview first batch", () => run(async () => {
      const external_id = key.value.trim();
      if (!external_id) { key.focus(); return "Enter a collection ID or choose a collection."; }
      const result = node("div", "", "source-sample");
      result.setAttribute("role", "status");
      sample.replaceChildren(result);
      result.textContent = "Checking the first batch...";
      let data;
      try {
        data = await send(path + "/preview", { external_id, identity:reader });
      } catch (error) {
        if (!active() || !result.isConnected) return;
        if ([403,404,410].includes(error.status)) {
          await open(source?.id || "", "Source access changed. Check Connected sources before choosing a collection.");
          return;
        }
        result.textContent = error.status === 504 ? "The source took too long to preview. Try again."
          : "Could not measure this batch. Check the collection ID and try again.";
        return;
      }
      if (!active() || !result.isConnected || key.value.trim() !== external_id) return;
      const count = data.items.toLocaleString() + (data.items === 1 ? " item" : " items");
      const size = data.text_bytes.toLocaleString() + (data.text_bytes === 1 ? " byte" : " bytes");
      result.replaceChildren(node("strong", count + " / " + size + " of text"),
        node("span", data.more ? "First batch only. More batches available." : "No further batch reported."));
    }));
    const sample = node("div");
    function updatePreview() {
      sample.replaceChildren();
      if (modes.value !== "synchronized") {
        preview.replaceChildren(node("span", "Reads on demand. No scheduled scans."));
        return;
      }
      preview.replaceChildren(node("strong", isPublic ? "Scheduled public scans" : "Scheduled scans with the indexing account"));
      if (isPublic || reader) {
        preview.append(node("span", isPublic ? "Check one public batch without saving it."
          : "Preview uses your personal access. The indexing account may see different items."),
          inspect, sample);
        inspect.disabled = !key.value.trim();
      } else preview.append(node("span", "Connect your personal account to preview a batch."));
      preview.append(node("span", "No AI charge for preview or sync. Provider fees may apply."));
    }
    key.oninput = modes.onchange = updatePreview;
    updatePreview();
    select.append(field("Display name", name), field(provider.collection, key),
      field("Retrieval", modes), preview, button("Select collection", null, ""));
    const setup = node("div", "", "source-setup");
    const browse = node("div", "", "source-browse");
    setup.append(select);
    selection.append(setup);
    if (notion) {
      const title = input(false, 256);
      title.type = "search";
      title.autocomplete = "off";
      const matches = node("div", "", "notion-pages");
      const search = form(() => discover(title.value.trim(), null));
      search.append(field("Notion page title (optional)", title), button("Find pages", null, ""));
      title.oninput = () => matches.replaceChildren();
      browse.append(search, matches, node("small", "Choose a page or enter its ID below. Child pages and linked databases need their own selection. Selecting a page does not share it with anyone."));
      async function discover(query, cursor) {
        if (new TextEncoder().encode(query).length > 256 || /\p{Cc}/u.test(query)) {
          return "Use a single line of at most 256 UTF-8 bytes.";
        }
        matches.replaceChildren();
        const data = await send(path + "/fetch", { operation: "discover", cursor, ...(query ? { query } : {}) });
        if (!active() || !matches.isConnected || title.value.trim() !== query) return;
        const heading = node("h3", query ? "Pages matching " + query : "Shared Notion pages");
        heading.tabIndex = -1;
        matches.append(heading);
        for (const item of data.items) {
          const pick = button(item.name, () => {
            key.value = item.id;
            name.value = item.name;
            updatePreview();
            name.focus();
          });
          pick.append(node("small", item.id));
          matches.append(pick);
        }
        if (!data.items.length) matches.append(node("p", data.next
          ? "No selectable pages on this page of results." : "No pages found. Check the title and your Notion sharing settings."));
        if (data.next) matches.append(button("Next page", () => run(() => discover(query, data.next))));
        heading.focus();
      }
    } else if (provider.operations.includes("discover") && (current.anonymous || current.identity)) {
      const matches = node("div", "", "source-matches");
      const known = new Set(selected.map(c => c.external_id));
      const discover = async pages => {
        // Do not keep provider results or a page cursor in the saved collection list.
        if (!active() || !matches.isConnected) return;
        matches.replaceChildren();
        let data;
        try {
          data = await send(path + "/fetch", { operation: "discover", cursor:pages.at(-1) ?? null });
        } catch (error) {
          if (!active() || !matches.isConnected) return;
          if ([403,404,410].includes(error.status)) {
            await open(source?.id || "", "Source access changed. Check Connected sources before choosing a collection.");
            return;
          }
          throw error;
        }
        if (!active() || !matches.isConnected) return;
        const heading = node("h3", "Available collections");
        heading.tabIndex = -1;
        const list = node("ul");
        const encoder = new TextEncoder();
        for (const item of data.items) {
          const saved = known.has(item.id);
          const invalid = !item.id || item.id.trim() !== item.id || /\p{Cc}/u.test(item.id) ||
            encoder.encode(item.id).length > 512;
          const row = node("li");
          const pick = button("", () => {
            // Fit the editable label at a UTF-8 boundary, never shorten a provider ID.
            const label = encoder.encode(item.name.trim().replace(/\p{Cc}+/gu, " "));
            name.value = new TextDecoder().decode(label.subarray(0,160), {stream:true}).trimEnd();
            key.value = item.id;
            updatePreview();
            name.focus();
          });
          pick.append(node("bdi", item.name), node("code", item.id));
          if (saved || invalid) {
            pick.disabled = true;
            pick.append(node("small", saved ? "Already selected" : "Unsupported collection ID"));
          }
          row.append(pick);
          list.append(row);
        }
        matches.append(heading);
        if (list.children.length) matches.append(list);
        else matches.append(node("p", data.next || pages.length
          ? "No available collections on this page." : "No collections found."));
        const controls = node("div", "", "source-pages");
        if (pages.length) controls.append(button("Previous page", () => run(() => discover(pages.slice(0,-1)))));
        if (data.next) controls.append(button("Next page", () => run(() => discover([...pages, data.next]))));
        if (controls.children.length) {
          controls.append(node("small", "Page " + (pages.length + 1)));
          matches.append(controls);
        }
        heading.focus();
      };
      browse.append(button("Discover collections", () => run(() => discover([]))), matches);
    }
    if (browse.childElementCount) setup.prepend(browse);
    choices.append(selection);
  }

  function syncView(collection, connection) {
    const host = node("section", "", "source-sync");
    host.setAttribute("aria-label", "Sync status for " + collection.label);
    const path = "collections/" + collection.id + "/sync";
    function exclusions(sync) {
      if (connection.provider !== "notion") {
        return node("p", "Skipped items: not measured by this connector.", "sync-scope");
      }
      const reasons = [
        ["separate_scope", "Separate or linked content"], ["media", "Files and media"],
        ["empty_text", "No text"], ["archived", "Archived or in trash"], ["unsupported", "Unsupported type"]
      ];
      const total = counts => counts ? reasons.reduce((n, [key]) => n + counts[key], 0).toLocaleString() : "Not measured";
      const current = sync.pages > 0;
      const counts = current ? sync.skip_progress : sync.skip_completed;
      const report = node("details", "", "sync-skips");
      report.append(node("summary", (current ? "Skipped so far: " : "Skipped last scan: ") + total(counts)));
      if (counts) {
        const items = node("dl");
        for (const [key, label] of reasons) {
          if (counts[key]) items.append(node("dt", label), node("dd", counts[key].toLocaleString()));
        }
        if (items.children.length) report.append(items);
        report.append(node("p", "Only blocks returned by Notion count. Layout containers and unseen content are excluded."));
      } else {
        report.append(node("p", "No reliable count is available for this scan."));
      }
      if (current && sync.completed_at) report.append(node("p", "Skipped last scan: " + total(sync.skip_completed)));
      return report;
    }
    const present = () => active() && host.isConnected;
    const time = value => new Date(value).toLocaleString(undefined, {
      month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit"
    });
    function focus(item) {
      item.tabIndex = -1;
      item.focus({ preventScroll:true });
      item.scrollIntoView({ block:"nearest" });
    }
    function summary(sync) {
      if (sync.paused) return ["Paused", "Sync stays paused until you resume it."];
      if (sync.active) return ["Syncing now", "A scan is in progress."];
      if (sync.failed_object_id) {
        switch (sync.state) {
          case "denied": return ["Item access denied", "Check the indexing account's access to this item and its collection."];
          case "missing": return ["Item not found", "The source may have moved or hidden this item. Its removal is not confirmed."];
          case "malformed":
          case "invalid_page":
          case "unavailable": return ["Item check failed", "The source could not confirm whether this item is still in the collection. Sync will retry."];
        }
      }
      switch (sync.state) {
        case "initial": return ["Waiting for first scan", "Check that the knowledge poller is running."];
        case "current": return ["Scan complete", ""];
        case "pending": return ["Scan queued", "The next scan will start when a poller is available."];
        case "scanning": return ["In progress", "The next batch will continue from the saved position."];
        case "throttled": return ["Rate limited", "The provider asked us to wait. Sync retries automatically from the saved position."];
        case "denied": return ["Access denied", "Check the indexing account's permissions in the source app. Your personal sign-in is separate."];
        case "missing": return ["Source not found", "Check whether the selected collection moved or is hidden from the indexing account."];
        case "restricted": return ["Blocked by policy", "Check company rules for this connection and collection."];
        case "cursor_expired": return ["Scan will restart", "The saved position is no longer valid. The next attempt starts at the beginning."];
        case "invalid_page": return ["Inconsistent batch", "A batch may overlap earlier results. If this repeats, restart after changes settle."];
        case "malformed": return ["Unreadable batch", "The provider returned incomplete or unexpected data. Check the source format. The next attempt retries this batch."];
        case "oversized":
        case "page_limit": return ["Scan limit reached", "Review the collection size and consider selecting a smaller scope."];
        case "unsupported": return ["Sync not supported", "Check the installed connector and its supported retrieval modes."];
        case "unavailable": return ["Source unavailable", "Check provider availability and the connection. Sync will retry."];
        default: return ["Status unknown", "Refresh the status before making changes."];
      }
    }
    function action(label, work) {
      return button(label, () => run(work));
    }
    async function change(sync, paused, restart) {
      if (!present()) return;
      const working = node("p", "Saving sync settings...");
      host.replaceChildren(working);
      focus(working);
      let note;
      try {
        await send(path, { generation: sync.generation, paused, restart }, "PUT");
        note = paused ? "Sync paused." : restart ? "Fresh scan requested." : "Sync resumed.";
      } catch (error) {
        note = error.status === 409 ? "Settings changed elsewhere. Review the current status before trying again." :
          "Save not confirmed. Check the current status before trying again.";
      }
      if (present()) await load(note);
    }
    async function load(note = "", moveFocus = true) {
      const checking = node("p", "Checking sync status...");
      host.replaceChildren(checking);
      if (moveFocus) focus(checking);
      let sync;
      try {
        sync = await read(path);
        if (sync.collection_id !== collection.id) throw new Error();
      } catch (error) {
        if (!present()) return;
        const denied = [401,403,404].includes(error.status);
        const title = node("h4", denied ? "Sync status unavailable" : "Could not check sync status");
        host.replaceChildren(title, node("p", denied ? "Check your access to this collection." :
          note ? "The change may have been saved. Reconnect and check before trying again." : "Check your connection and try again."));
        if (!denied) host.append(action("Check sync status", () => load(note)));
        focus(title);
        return;
      }
      if (!present()) return;
      if (source?.id === collection.id && (source.paused !== sync.paused || source.refresh_required !== sync.refresh_required)) {
        await open(collection.id, note || "Collection status changed. Showing current access.");
        return;
      }
      const [state, hint] = summary(sync);
      const title = node("h4", state);
      const header = node("div", "", "sync-head");
      header.append(title, action("Refresh status", () => load()));
      const identity = node("p", connection.label + " / " + collection.external_id, "sync-scope");
      host.replaceChildren(header, identity);
      if (note) {
        const message = node("p", note, "notice");
        message.setAttribute("role", "status");
        host.append(message);
      }
      if (sync.refresh_required) host.append(node("p", "Access is on hold until a fresh scan completes.", "notice error"));
      if (hint) host.append(node("p", hint));
      if (sync.refresh_pending !== "none") host.append(node("p", "A fresh scan is queued after a source change."));
      const metrics = node("dl", "", "sync-metrics");
      for (const [label, value] of [["Indexed items", sync.indexed], ["Saved batches", sync.pages], ["Failed attempts", sync.failures]]) {
        const item = node("div");
        item.append(node("dt", label), node("dd", label === "Failed attempts" && value >= 20 ? "20+" : value.toLocaleString()));
        metrics.append(item);
      }
      host.append(metrics, exclusions(sync));
      if (sync.pending_recheck > 0) {
        const count = sync.pending_recheck.toLocaleString();
        host.append(node("p", count + (sync.pending_recheck === 1 ? " indexed item has" : " indexed items have") +
          " not yet appeared in this scan. That alone does not confirm removal."));
      }
      if (sync.removed > 0) host.append(node("p", "Currently marked removed: " + sync.removed.toLocaleString() + "."));
      const next = Date.parse(sync.due_at);
      const held = sync.state === "throttled" && next > Date.now();
      const schedule = node("dl", "", "sync-schedule");
      schedule.append(node("dt", "Last complete scan"), node("dd", sync.completed_at ? time(sync.completed_at) : "None yet"));
      if (sync.failed_at) schedule.append(node("dt", "Last failure"), node("dd", time(sync.failed_at)));
      if (!sync.active && (!sync.paused || held)) {
        schedule.append(node("dt", held ? "Retry no earlier than" : "Next attempt"),
          node("dd", next <= Date.now() ? "Due now" : time(sync.due_at)));
      }
      host.append(schedule);
      if (sync.failed_object_id) {
        const item = node("details", "", "sync-reference");
        item.append(node("summary", "Item reference"), node("code", sync.failed_object_id));
        host.append(item);
      }
      const controls = node("div", "", "sync-actions");
      const review = node("div", "", "sync-review");
      controls.append(action(sync.paused ? "Resume sync" : "Pause sync", () => change(sync, !sync.paused, false)));
      if (!sync.paused && !held && !sync.active) {
        const restart = button("Start a fresh scan", () => {
          controls.hidden = true;
          const heading = node("h4", "Restart " + collection.label + "?");
          const cancel = button("Cancel", () => {
            review.replaceChildren();
            controls.hidden = false;
            restart.focus();
          });
          review.append(heading, node("p", "This discards the saved position and rereads the source from the beginning. Indexed items are kept during the scan."),
            action("Confirm restart", () => change(sync, false, true)), cancel);
          focus(heading);
        });
        controls.append(restart);
      }
      host.append(controls, review);
      if (moveFocus) focus(title);
    }
    return { host, load };
  }

  function notifications(path, parent) {
    const section = node("details"), settings = node("div");
    section.append(node("summary", "Change notifications"), settings);
    parent.append(section);
    async function load() {
      settings.replaceChildren();
      const state = await read(path);
      if (!active() || !section.isConnected || !section.open) return;
      const source = input(true, 512), token = password();
      source.value = state.source || "";
      token.required = true;
      token.minLength = 32;
      token.maxLength = 512;
      settings.append(node("p", "Use a trusted relay to request scans sooner. A withdrawal or permission change hides the collection until a fresh scan completes."));
      if (state.subscription) {
        const address = input(false, 2048);
        address.readOnly = true;
        address.value = location.origin + "/api/v1/knowledge/" + path + "/" + state.subscription;
        address.onfocus = () => address.select();
        settings.append(field("Relay destination", address),
          node("small", state.last_received_at ? "Last change received " + new Date(state.last_received_at).toLocaleString() : "No changes received since registration."),
          node("p", "Rotating the key also changes the destination. Update both values in your relay."));
      } else settings.append(node("small", "Notifications are off. Scheduled scans continue."));
      const edit = form(async () => {
        const secret = token.value;
        token.value = "";
        await send(path, { revision:state.revision, source:source.value.trim(), secret }, "PUT");
        await load();
        return "Notifications enabled. Configure the relay with the new destination.";
      });
      edit.append(field("Relay source ID", source), field("Signing key (32-512 ASCII characters)", token),
        button(state.subscription ? "Rotate signing key" : "Enable notifications", null, ""));
      settings.append(edit);
      if (state.subscription) settings.append(button("Disable notifications", () => run(async () => {
        await send(path + "?revision=" + state.revision, null, "DELETE");
        await load();
        return "Notifications disabled. Queued and scheduled scans continue.";
      })));
    }
    section.ontoggle = () => {
      if (section.open) run(load);
      else settings.replaceChildren();
    };
  }

  function register() {
    const picker = node("select"), label = input(), endpoint = input(true, 2048), key = password();
    const detail = node("div"), credential = field("Optional index credential", key);
    endpoint.type = "url";
    endpoint.placeholder = "https://";
    for (const m of [...catalog].sort((a,b) => a.provider.localeCompare(b.provider))) {
      picker.append(option(m.provider, m.variant));
    }
    picker.onchange = () => {
      const m = catalog.find(p => p.provider === picker.value);
      key.value = "";
      key.required = false;
      endpoint.placeholder = m.provider === "imap" ? "imaps://mail.example.org:993" :
        m.provider === "smb" ? "smb://finance" : "https://";
      credential.hidden = m.access !== "revalidate" || !m.operations.includes("scan") ||
        ["wikipedia","web","google.sites"].includes(m.provider);
      detail.replaceChildren(node("p", m.authorization), node("small", m.synchronization));
    };
    picker.onchange();
    const request = crypto.randomUUID();
    let saved, usedCredential, instructions;
    function recovery(message) {
      const notice = node("p", message, "notice error");
      notice.id = "source-registration-error";
      notice.setAttribute("role", "alert");
      const check = button(saved ? "View connection" : "Check registration", () => run(reconcile), "");
      check.setAttribute("aria-describedby", notice.id);
      results.replaceChildren(notice, check);
      check.focus();
    }
    async function reconcile() {
      try {
        if (!saved) {
          const result = await read("source-registrations/" + request);
          if (!active()) return;
          if (result.id === null) {
            add.inert = false;
            key.required = usedCredential;
            results.replaceChildren(panel);
            instructions = node("p", usedCredential
              ? "No registration found. Re-enter the index credential and review the connection."
              : "No registration found. Review the connection before submitting again.", "notice");
            instructions.setAttribute("role", "status");
            instructions.tabIndex = -1;
            choices.prepend(instructions);
            instructions.focus();
            return;
          }
          saved = result.id;
        }
        if (!saved) throw new Error();
        await manage(saved);
        if (active() && sourcePicker.isConnected && sourcePicker.value === saved) {
          return "Connection registered. Select a collection to continue.";
        }
      } catch (error) {
        if (!active()) return;
        if ([401, 403, 409].includes(error.status)) {
          const notice = node("p", "This registration is no longer available. Check your connected sources.", "notice error");
          notice.setAttribute("role", "alert");
          notice.tabIndex = -1;
          results.replaceChildren(notice);
          notice.focus();
        } else {
          recovery(saved ? "Connection saved. Reconnect to view it." : "Could not check the registration. Reconnect and try again.");
        }
      }
    }
    const add = form(async () => {
      instructions?.remove();
      add.inert = true;
      usedCredential = !!key.value;
      const pending = send("sources", { label: label.value.trim(), endpoint: endpoint.value.trim(),
        provider: picker.value, index_credential: key.value || null }, "POST", { "Idempotency-Key": request });
      key.value = "";
      try {
        const response = await pending;
        saved = response.id;
      } catch (error) {
        if (!active()) return;
        if (!error.status || [408, 409].includes(error.status) || error.status >= 500) {
          recovery("Could not confirm the save. Check before registering this connection again.");
          return;
        }
        add.inert = false;
        throw error;
      }
      if (active()) return reconcile();
    });
    add.append(field("Source type", picker), detail, field("Connection name", label),
      field("Approved endpoint", endpoint), credential, button("Register source", null, ""));
    choices.append(add);
  }

  function workerAccounts(path, parent) {
    const section = node("details"), settings = node("div");
    const toggle = node("summary", "Worker source accounts");
    section.append(toggle, settings);
    parent.append(section);
    let generation = 0;
    async function load(selected) {
      const ticket = ++generation;
      settings.replaceChildren();
      const workers = await read(path + "/workers");
      if (!active() || !section.isConnected || !section.open || ticket !== generation) return;
      function restoreFocus(control) {
        if (!selected) return;
        // Wait until the save releases the controls. Keep any newer keyboard destination.
        requestAnimationFrame(() => {
          if (active() && section.open && ticket === generation && control.isConnected &&
              document.activeElement === document.body) control.focus();
        });
      }
      if (!Array.isArray(workers) || workers.some(worker => worker?.purpose !== "worker_research")) {
        const warning = node("p", "We could not verify the worker accounts. Reopen this section to check again.");
        warning.setAttribute("role", "alert");
        settings.append(warning);
        restoreFocus(toggle);
        return;
      }
      if (!workers.length) {
        settings.append(node("p", "Share an indexed collection with a worker before connecting its app account."));
        restoreFocus(toggle);
        return;
      }
      const pick = node("select"), editor = node("div");
      pick.append(option("", "Choose a worker"));
      const accounts = workers.map(w => ({id:w.principal_id, name:w.worker}));
      for (const worker of labelRoster(accounts)) pick.append(option(worker.id, worker.label || worker.name));
      settings.append(field("Worker account", pick), editor);
      pick.onchange = () => {
        editor.replaceChildren();
        const worker = workers.find(row => row.principal_id === pick.value);
        if (!worker) return;
        const states = {configured:"Configured",expired:"Expired",disconnected:"Not connected"};
        const scopes = {selected:"Collection selected",paused:"Collection paused",
          refresh_required:"Waiting for a fresh sync",not_selected:"Choose a collection in Worker research",
          unshared:"No shared collection"};
        const facts = node("dl", "", "source-purposes");
        facts.append(node("dt", "Service account"), node("dd", states[worker.account_state] || "Check status"),
          node("dt", "Worker research"), node("dd", scopes[worker.scope] || "Check access"));
        const reference = node("details");
        reference.append(node("summary", "Worker ID"), node("code", worker.principal_id));
        editor.append(facts,reference);
        if (worker.identity) {
          const end = new Date(worker.expires_at);
          facts.append(node("dt", worker.account_state === "expired" ? "Access ended" : "Expires"),
            node("dd", end.toLocaleString()));
          editor.append(button("Disconnect worker account", () => run(async () => {
            await send("identities/" + worker.identity, null, "DELETE");
            if (active()) await load(worker.principal_id);
            return "Worker disconnected. The previous account can no longer support pending work.";
          })));
          return;
        }
        const subject = input(true,512), token = password(), until = input();
        token.required = true;
        until.type = "datetime-local";
        const bind = form(async () => {
          const credential = token.value;
          token.value = "";
          await send(path + "/bind", { principal_id:worker.principal_id, subject:subject.value.trim(),
            credential, expires_at:new Date(until.value).toISOString() });
          if (active()) await load(worker.principal_id);
          return "Service account saved for worker research.";
        });
        bind.append(field("Service account name", subject), field("Worker access credential", token),
          field("Worker access expires", until), button("Connect worker account", null, ""));
        editor.append(node("p", "Use the worker's approved service identity. The indexer and employee accounts remain separate."), bind);
      };
      if (selected && workers.some(w => w.principal_id === selected)) {
        pick.value = selected;
        pick.onchange();
      }
      restoreFocus(pick);
    }
    section.ontoggle = () => {
      if (section.open) run(() => load());
      else { ++generation; settings.replaceChildren(); }
    };
  }

  async function lookup(text, cursor) {
    const path = "sources/" + source.connection_id + "/fetch";
    const response = source.origin === "synchronized"
      ? { items: await send("collections/" + source.id + "/lookup", { query: text }) }
      : await send(path, { operation: "search", collection: source.id, query: text, cursor });
    if (!active()) return;
    results.replaceChildren(node("h2", response.items.length ? "Current source results" : "No current matches"));
    for (const item of response.items) {
      const block = article(results, item.title, item.text);
      block.append(node("small", "Version " + item.revision));
      original(block, item);
    }
    if (response.next) results.append(button("Next page", () => run(() => lookup(text, response.next))));
  }

  function original(block, item) {
    if (!item.url) return;
    let url;
    try { url = new URL(item.url); } catch { return; }
    if (url.protocol !== "https:" || url.username || url.password) return;
    const a = node("a", "Open original");
    a.href = url.href;
    a.target = "_blank";
    a.rel = "noreferrer noopener";
    block.append(a);
  }

  if (source?.connection_id) {
    const controls = node("details"), status = node("div");
    const toggle = node("summary", "Source access and status");
    controls.append(toggle, status);
    controls.ontoggle = () => {
      status.replaceChildren();
      if (!controls.open) return;
      run(async () => {
        const existing = sourceLabels(await read("sources"));
        if (!active() || !controls.open) return;
        const endpoint = existing.find(e => e.id === source.connection_id);
        if (!endpoint) return "Source unavailable.";
        status.replaceChildren(node("p", endpoint.label), node("small", source.external_id),
          node("p", personalRead.get(endpoint.personal_read) || "Check your personal read access."),
          button("Manage source", () => run(() => manage(endpoint.id))));
        const m = (await read("catalog")).find(e => e.provider === endpoint.provider);
        if (!active() || !controls.open) return;
        if (source.owned && source.origin === "synchronized") {
          const view = syncView(source, endpoint);
          status.append(view.host);
          await view.load("", false);
          if (!active() || !controls.open || !view.host.isConnected) return;
        }
        const usable = employee.verified && ["renewable","connected"].includes(endpoint.personal_read);
        if (m?.operations.includes("read") && !source.refresh_required && !source.paused &&
            (endpoint.anonymous || usable)) {
          const id = input(true, 512), itemForm = form(async () => {
            results.replaceChildren();
            const response = await send("sources/" + endpoint.id + "/fetch", {
              operation: "read", collection: source.id, item: id.value.trim()
            });
            if (!active()) return;
            for (const item of response.items) original(article(results, item.title, item.text), item);
          });
          itemForm.append(field("Original item ID", id), button("Read item"));
          status.append(itemForm);
          if (endpoint.identity && employee.verified && source.can_delegate && m.access === "revalidate") {
            status.append(button("Request private review", () => run(() => privateReview(id.value.trim()))));
          }
        }
      });
    };
    side.append(controls);
  }

  async function privateReview(initial) {
    const workers = await read("collections/" + source.id + "/delegation-choices");
    if (!active()) return;
    results.replaceChildren(node("h2", "Private source review"));
    if (!workers.length) {
      results.append(node("p", "There are no eligible workers. The owner must assign this collection to a worker's research duty first."));
      return;
    }
    const worker = node("select"), item = input(true, 512), purpose = input(true, 1024);
    const lifetime = input(), standing = input(false), details = node("small");
    item.value = initial;
    standing.type = "checkbox";
    lifetime.type = "datetime-local";
    const localTime = d => new Date(d.getTime() - d.getTimezoneOffset() * 60000).toISOString().slice(0,16);
    const choices = workers.map(w => ({id:w.seat, name:w.name + " / " + w.duty}));
    for (const w of labelRoster(choices)) worker.append(option(w.id, w.label || w.name));
    const selected = () => workers.find(w => w.seat === worker.value);
    worker.onchange = () => {
      const end = new Date(selected().expires_at);
      lifetime.max = localTime(end);
      lifetime.value = localTime(new Date(Math.min(end.getTime(), Date.now() + 3600000)));
      details.textContent = "Access cannot extend beyond " + end.toLocaleString() + ".";
    };
    worker.onchange();
    let request;
    const consent = form(async () => {
      request ||= crypto.randomUUID();
      const id = await send("delegations", { id: request, collection: source.id, seat: worker.value,
        duty: selected().duty, item: item.value.trim(), purpose: purpose.value.trim(), standing: standing.checked,
        expires_at: new Date(lifetime.value).toISOString() });
      if (!active()) return;
      await queue(id.id, worker.value, request);
    });
    consent.oninput = () => { request = null; };
    consent.append(node("p", "This worker can read one item with your connected account and send the evidence to its approved model. Only you can open the report. This authorizes no changes in the source app."),
      field("Worker and duty", worker), field("Item to read", item), field("Purpose of this review", purpose),
      field("End access", lifetime), details, field("Allow repeat requests for this same item and purpose until expiry", standing),
      button("Authorize and assign", null, ""));
    results.append(consent);
    item.focus();
  }

  async function queue(grant, seat, request) {
    await api("/tasks", { method: "POST", headers: { "Idempotency-Key": request },
      body: JSON.stringify({ seat_id: seat, title: "Private source review", input: {personal_research: grant} }) });
    if (active()) await reviews();
    return "Private review assigned.";
  }

  async function reviews() {
    const grants = await read("delegations");
    if (!active()) return;
    results.replaceChildren(node("h2", "My private reviews"), button("Refresh reports", () => run(reviews)));
    if (!grants.length) results.append(node("p", "You have no current private reviews."));
    for (const g of grants) {
      const block = article(results, g.purpose, g.duty + " / " + g.item);
      const expires = new Date(g.expires_at).toLocaleString();
      block.append(node("small", g.active ? (g.standing ? "Standing" : "Single use") + " / Until " + expires : "Access ended"));
      for (const task of g.tasks) {
        if (!task.ready) { block.append(node("small", "Awaiting worker review")); continue; }
        const report = node("div", "", "knowledge-proof");
        block.append(button("Open private report", () => run(async () => {
          report.replaceChildren();
          const data = await read("tasks/" + task.id + "/private-report");
          if (active()) report.append(node("p", data.report), node("small", "Source revision: " + data.revision),
            button("Close report", () => report.replaceChildren()));
        })), report);
      }
      if (g.active && (g.standing || !g.uses)) {
        const key = crypto.randomUUID();
        block.append(button(g.uses ? "Review again" : "Assign review", () => run(() => queue(g.id, g.seat_id, key))));
      }
      block.append(button("Revoke access", () => run(async () => {
        await send("delegations/" + g.id, null, "DELETE");
        if (active()) await reviews();
        return "Private access revoked.";
      })));
    }
    results.focus();
  }
  if (employee.verified) heading.append(button("Private reviews", () => run(reviews)));

  async function research() {
    const workers = (await api("/seats")).items.filter(s => s.can_configure_research);
    if (!active()) return;
    const pick = node("select"), area = node("div"), setup = node("section", "", "worker-research");
    setup.append(node("h2", "Worker research"));
    results.replaceChildren(setup);
    if (!workers.length) {
      setup.append(node("p", "No workers are available to configure."));
      return;
    }
    pick.append(option("", "Choose a worker"));
    for (const s of labelRoster(workers)) pick.append(option(s.id, s.label || s.name));
    setup.append(field("Research worker", pick), area);
    pick.onchange = () => run(async () => {
      area.replaceChildren();
      const seat = pick.value;
      if (!seat) return;
      const path = "seats/" + seat + "/research";
      const config = await read(path);
      if (!active()) return;
      const policy = config.policy;
      const duty = node("select");
      for (const d of config.duties) duty.append(option(d.id, d.description));
      if (policy) duty.value = policy.duty;
      const options = node("fieldset"), deep = input(false), direct = input(false), guided = input(false), reply = node("select");
      deep.type = "checkbox";
      deep.checked = !!policy?.deep;
      direct.type = "checkbox";
      direct.checked = !!policy?.direct_brief_replies;
      guided.type = "checkbox";
      guided.checked = !!policy?.guided_brief_replies;
      const review = input(false);
      review.type = "checkbox";
      review.checked = !!policy?.review_packet_findings;
      reply.append(option("1024", "Standard · 1,024 tokens"), option("4096", "Long · 4,096 tokens"),
        option("8192", "Extended · 8,192 tokens"));
      reply.value = String(policy?.brief_reply_tokens ?? (policy?.longer_brief_replies ? 4096 : 1024));
      options.append(node("legend", "Authorized collections"));
      const scopes = sourceLabels(config.collections).map(c => {
        const item = input(false);
        item.type = "checkbox";
        item.value = c.id;
        item.checked = !!policy?.collections.includes(c.id);
        options.append(field(c.label, item));
        return item;
      });
      const change = async value => {
        await send(path, { revision: config.revision, role_digest: config.role_digest, policy: value }, "PUT");
        if (active()) await research();
        return value ? "Worker research saved." : "Worker research disabled.";
      };
      const edit = form(async () => {
        const selected = scopes.filter(s => s.checked).map(s => s.value);
        if (!selected.length) return "Choose at least one authorized collection.";
        if (review.checked && !(direct.checked && guided.checked && reply.value === "8192")) {
          return "For a second case check, select direct answers, guided replies and the extended reply limit.";
        }
        return change({ duty: duty.value, collections: selected, deep: deep.checked,
          ...(direct.checked ? {direct_brief_replies:true} : {}),
          ...(guided.checked ? {guided_brief_replies:true} : {}),
          ...(review.checked ? {review_packet_findings:true} : {}),
          ...(reply.value === "8192" ? {brief_reply_tokens:8192} :
              reply.value === "4096" ? {longer_brief_replies:true} : {}) });
      });
      const identity = node("details");
      identity.append(node("summary", "Connect another collection"),
        node("p", "Share it with this employee ID. For a private source, an administrator must also connect the employee’s account under Connected sources."),
        node("code", config.principal_id));
      if (scopes.length) {
        const limits = node("fieldset");
        limits.append(node("legend", "Research limits"),
          field("Allow deeper research (12 searches and 24 opens per task)", deep),
          field("Ask for direct answers on research briefs", direct),
          node("small", "Compatible models can skip extra reasoning. Check the results before relying on this setting."),
          field("Guide the format of research replies", guided),
          node("small", "Choose this for models that support guided responses. If the model rejects the format, work stops for review."),
          field("Reply limit per research call", reply),
          node("small", "Longer replies may cost more. Spending limits still apply."),
          field("Check small case-file drafts a second time", review),
          node("small", "For Assess a small case file, a complete file gets one extra check by the same model. Requires direct answers, guided replies and the extended limit. A failed check stops the draft for review."));
        const dutyField = config.duties.length === 1 ? node("div", "", "research-duty") : field("Duty", duty);
        if (config.duties.length === 1) dutyField.append(node("strong", "Duty"), node("span", config.duties[0].description));
        edit.append(dutyField, options, limits,
          button("Save research", null, ""));
        area.append(edit);
      } else area.append(node("p", "This worker and your account have no shared collections."));
      area.append(identity);
      if (policy) area.append(button("Disable research", () => run(() => change(null))));
    });
    pick.focus();
  }
  const menu = button("Worker research", () => run(research));
  api("/seats").then(({items}) => {
    if (active() && items.some(s => s.can_configure_research)) heading.append(menu);
  }).catch(() => {});
  return { lookup };
}
