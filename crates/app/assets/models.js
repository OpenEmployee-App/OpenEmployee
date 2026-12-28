export function modelDesk({ api, node, byId, openUsage }) {
  const panel = byId("models"), list = byId("model-list"), notice = byId("model-notice");
  const totals = byId("model-balance"), dialog = byId("model-editor");
  const search = byId("model-search");
  const money = value => value == null ? "Not set" : (value / 1e6).toLocaleString("en-US", {
    style: "currency", currency: "USD", maximumFractionDigits: 6
  });
  const probes = new Map();
  let session = 0, generation = 0, available = null, ceiling = null;
  const sources = [
    ["model.probe", "Compatibility checks"],
    ["role.replay", "Role practice runs"],
    ["human.request", "Task instructions"],
    ["artifact.document", "Documents for review"],
    ["role.onboarding", "Role interviews"],
    ["role.handbook", "Operating handbooks"],
    ["knowledge.search", "Knowledge searches"],
    ["mail.message", "Mailbox messages"]
  ];

  // Mail, packages and models load independently. Keep their permission-driven
  // visibility separate from the operator's selected page.
  const choices = document.querySelector(".tool-choices");
  const tabs = [...choices.querySelectorAll("button")];
  const content = tab => byId(tab.getAttribute("aria-controls"));
  let chosen;
  function showAvailable() {
    const visible = tabs.filter(tab => !content(tab).hidden);
    choices.hidden = visible.length < 2;
    if (!visible.includes(chosen)) chosen = undefined;
    for (const tab of tabs) {
      const section = content(tab), selected = tab === (chosen || visible[0]);
      tab.hidden = section.hidden;
      tab.setAttribute("aria-selected", String(selected));
      tab.tabIndex = selected ? 0 : -1;
      section.parentElement.hidden = !selected;
    }
  }
  const visibility = new MutationObserver(showAvailable);
  for (const tab of tabs) {
    tab.onclick = () => { chosen = tab; showAvailable(); };
    // A permission response for another section can arrive after the operator starts working.
    content(tab).addEventListener("focusin", () => { chosen = tab; });
    tab.onkeydown = event => {
      const allowed = tabs.filter(t => !content(t).hidden);
      const i = allowed.indexOf(tab);
      const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: allowed.length - 1 }[event.key];
      if (next === undefined || i < 0) return;
      event.preventDefault();
      chosen = allowed[(next + allowed.length) % allowed.length];
      showAvailable();
      chosen.focus();
    };
    visibility.observe(content(tab), {attributes:true, attributeFilter:["hidden"]});
  }
  showAvailable();

  function closeEditor() {
    dialog.querySelectorAll("input[type=password]").forEach(input => { input.value = ""; });
    dialog.close();
    dialog.replaceChildren();
  }
  dialog.oncancel = event => { event.preventDefault(); closeEditor(); };
  function clear() {
    session++;
    generation++;
    closeEditor();
    chosen = undefined;
    search.value = "";
    search.oninput = null;
    available = ceiling = null;
    probes.clear();
    panel.hidden = true;
    for (const item of [totals, list, notice]) item.replaceChildren();
  }

  function say(message, error = false) {
    notice.textContent = message;
    notice.classList.toggle("error", error);
  }

  function action(label, fn, style = "secondary") {
    const b = node("button", label, style);
    b.type = "button";
    b.onclick = fn;
    return b;
  }

  function stat(label, value, className) {
    const item = node("div", "", className);
    item.append(node("span", label), node("strong", value));
    return item;
  }

  function field(parent, caption, name, type = "text", optional = false) {
    const label = node("label", caption), input = node("input");
    input.name = name;
    input.type = type;
    input.required = !optional;
    if (type === "number") {
      input.min = "0";
      input.max = "1000000";
      input.step = "0.000001";
      input.inputMode = "decimal";
    }
    if (type === "password") input.autocomplete = "off";
    label.append(input);
    parent.append(label);
    return input;
  }

  function edit(title, caption, build) {
    const ticket = session;
    const heading = node("h2", title), form = node("form"), body = node("div","","model-fields");
    const error = node("p","","notice error"), submit = node("button", caption);
    heading.id = "model-editor-title";
    error.setAttribute("role", "alert");
    error.tabIndex = -1;
    form.autocomplete = "off";
    const footer = node("footer");
    footer.append(action("Cancel", closeEditor), submit);
    form.append(heading, body, error, footer);
    dialog.replaceChildren(form);
    const current = () => ticket === session && form.isConnected;
    const save = build(body, current);
    dialog.showModal();
    form.querySelector("input").focus();
    form.onsubmit = async event => {
      event.preventDefault();
      if (!current() || submit.disabled) return;
      error.textContent = "";
      submit.disabled = true;
      try {
        const result = await save();
        if (!result || ticket !== session) return;
        if (current()) closeEditor();
        try { await refresh(result); }
        catch { if (ticket === session) say(result + " Refresh to see the latest settings.", true); }
      } catch (err) {
        if (current()) {
          error.textContent = err.message;
          error.focus();
        }
      } finally { submit.disabled = false; }
    };
  }

  byId("model-limit").onclick = () => {
    const expected = ceiling;
    edit("Company daily limit", "Save limit", body => {
      body.append(node("p", "Current limit: " + money(expected) + " per day. This includes all AI employees, checks and knowledge processing."));
      const amount = field(body, "Daily limit (USD)", "ceiling", "number");
      if (expected !== null) amount.value = expected / 1e6;
      body.append(node("small", "Resets at midnight UTC. A lower limit can pause new work immediately. Use zero for free calls only."));
      return async () => {
        const value = Math.round(Number(amount.value) * 1e6);
        if (!confirm("Set the company daily limit to " + money(value) + "?")) return;
        await api("/budget", {method:"PUT", body:JSON.stringify({expected, value})});
        return "Company daily limit updated.";
      };
    });
  };

  function choice(group, title, value, selected = false) {
    const label = node("label","","model-choice"), option = node("input");
    option.type = "checkbox";
    option.value = value;
    option.checked = selected;
    label.append(option, node("span", title));
    group.append(label);
    return option;
  }
  const csv = input => input.value.split(",").map(v => v.trim()).filter(Boolean);
  const items = group => [...group.querySelectorAll(":checked")].map(box => box.value);

  function audiencePicker(body, current) {
    const label = node("label","Who can use this model?");
    const access = node("select");
    access.append(new Option("All teams", "all"), new Option("Selected teams or AI employees", "chosen"));
    label.append(access);
    const group = node("div", "", "model-audience");
    group.hidden = true;
    body.append(label, group);
    const find = field(group, "Find a team or AI employee", "", "search", true);
    const options = node("div", "", "model-options"), status = node("small");
    status.setAttribute("role","status");
    group.append(status, options);
    const more = node("details");
    more.append(node("summary","Enter additional IDs"));
    const rawTeams = field(more,"Team IDs, separated by commas","teams","text",true);
    const rawSeats = field(more,"AI employee IDs, separated by commas","seats","text",true);
    group.append(more);
    let loaded = false;
    const filter = () => {
      const query = find.value.trim().toLowerCase();
      const rows = [...options.children];
      for (const row of rows) row.hidden = !row.textContent.toLowerCase().includes(query);
      const count = rows.filter(r => !r.hidden).length;
      status.textContent = count + (count === 1 ? " match. " : " matches. ") + items(options).length + " selected.";
    };
    find.oninput = options.onchange = filter;
    access.onchange = async () => {
      group.hidden = access.value === "all";
      if (group.hidden || loaded) return;
      loaded = true;
      status.textContent = "Loading teams and AI employees...";
      try {
        const [teams, seats] = await Promise.all([api("/teams"), api("/seats")]);
        if (!current()) return;
        for (const [kind, rows] of [["Team", teams.items], ["AI employee", seats.items.filter(s => !s.disabled)]]) {
          const counts = new Map();
          for (const row of rows) {
            const name = row.label || row.name;
            counts.set(name,(counts.get(name) || 0) + 1);
          }
          for (const row of rows) {
            const name = row.label || row.name;
            const text = counts.get(name) === 1 ? name : name + " (" + row.id + ")";
            choice(options, kind + ": " + text, row.id).name = kind;
          }
        }
        filter();
      } catch {
        loaded = false;
        status.textContent = "Could not load the directory. Use verified IDs below or reopen the list.";
      }
    };
    return () => {
      if (access.value === "all") return {teams:[], seats:[]};
      const teams = csv(rawTeams), seats = csv(rawSeats);
      for (const box of options.querySelectorAll(":checked")) (box.name === "Team" ? teams : seats).push(box.value);
      if (!teams.length && !seats.length) throw new Error("Choose at least one team or AI employee.");
      return {teams, seats};
    };
  }

  byId("model-add").onclick = () => edit("Add a model", "Add model", (body, current) => {
    body.append(node("p", "Register a local model, hosted provider or company gateway. No requests are sent until you use it."));
    const pair = node("div","","model-pair");
    const label = field(pair, "Display name", "label");
    label.placeholder = "Operations assistant";
    label.maxLength = 160;
    const model = field(pair, "Provider model name", "model");
    model.placeholder = "Name from the provider";
    body.append(pair);
    const endpoint = field(body, "Chat completions URL", "endpoint", "url");
    endpoint.placeholder = "https://gateway.example.org/v1/chat/completions";
    const costLine = node("div","","model-pair");
    const token = field(costLine, "Access token (optional)", "credential", "password", true);
    const cost = field(costLine, "Maximum per call (USD)", "cost", "number");
    cost.max = "1000";
    cost.placeholder = "0.05";
    body.append(costLine, node("small", "Reserve this amount for each request. Use zero only for a free model."));
    const audience = audiencePicker(body, current);
    const data = node("fieldset"), sourceOptions = node("div","","source-options");
    const custom = node("details");
    custom.append(node("summary","Additional data sources"),
      node("small", "Include each required collection or connection ID in its source name. For example: knowledge.collection.<id> or connection.<id without hyphens>."));
    const names = field(custom, "Source names, separated by commas", "sources", "text", true);
    for (const [id, text] of sources) choice(sourceOptions, text, id, ["model.probe","role.replay"].includes(id));
    data.append(node("legend","What can be sent to this model?"), sourceOptions,
      node("small", "Only selected inputs are allowed. Mailboxes and knowledge collections also require their own source names. Employees still need source access."), custom);
    body.append(data);
    const review = node("label", "Quote review limit");
    const tokens = node("select");
    tokens.name = "quote_review_tokens";
    tokens.append(new Option("512 tokens (standard)", "512"), new Option("2,048 tokens (extended)", "2048"));
    review.append(tokens, node("small", "Only when checking knowledge answers. Longer reviews may cost more."));
    const replies = node("label", "Task replies");
    const responseMode = node("select");
    responseMode.name = "direct_task_replies";
    responseMode.append(new Option("Provider default", "default"), new Option("Direct answer", "direct"));
    replies.append(responseMode, node("small", "For planning and reports. Choose Direct answer only if the model supports skipping extra reasoning."));
    const limits = node("div", "", "model-pair");
    limits.append(replies, review);
    body.append(limits);
    const compatibility = node("details");
    compatibility.append(node("summary", "Provider JSON compatibility"),
      node("small", "If the provider rejects JSON mode, choose where to rely on prompts instead. Replies still need valid JSON."));
    const omitFormat = choice(compatibility, "Knowledge answers and quote checks", "omit_knowledge_answer_response_format");
    const omitWorker = choice(compatibility, "Worker calls, replay and interviews", "omit_worker_response_format");
    compatibility.append(node("small", "Guided interviews still request a schema. Run checks always tests the provider's JSON mode."));
    body.append(compatibility);
    return async () => {
      const selected = [...new Set([...items(sourceOptions),...csv(names)])];
      if (!selected.length) throw new Error("Select at least one permitted data source.");
      const url = new URL(endpoint.value);
      if (url.username || url.password || url.search || url.hash ||
          (url.protocol !== "https:" && !(url.protocol === "http:" && ["localhost","127.0.0.1","[::1]"].includes(url.hostname)))) {
        throw new Error("Enter an HTTPS address without credentials, query parameters or a fragment. Local models can use HTTP on localhost.");
      }
      const profile = { label:label.value.trim(), endpoint:endpoint.value.trim(), model:model.value.trim(),
        data:{scope:"sources", names:selected}, max_call_micros:Math.round(Number(cost.value) * 1e6), ...audience() };
      if (tokens.value === "2048") profile.quote_review_tokens = 2048;
      if (responseMode.value === "direct") profile.direct_task_replies = true;
      if (omitFormat.checked) profile.omit_knowledge_answer_response_format = true;
      if (omitWorker.checked) profile.omit_worker_response_format = true;
      const request = JSON.stringify({profile, credential:token.value || null});
      token.value = "";
      await api("/models", {method:"POST",body:request});
      return "Model added. Use Run checks to test compatibility before assigning work.";
    };
  });

  function showResults(target, run) {
    target.replaceChildren();
    if (!run) { target.append(node("p", "No checks recorded.")); return; }
    if (!run.results) { target.append(node("p", "No completed result. Check again before starting another run.")); return; }
    const table = node("div", "", "model-probe");
    const labels = { json_object: "JSON response", tool_call: "Tool call", context_16k_bytes: "16 KiB sample", image_input: "Image input" };
    if (run.results.json_schema) labels.json_schema = "Guided responses";
    for (const [type, label] of Object.entries(labels)) {
      const verdict = run.results[type];
      table.append(stat(label, verdict.charAt(0).toUpperCase() + verdict.slice(1), verdict === "verified" ? "" : "failed"));
    }
    target.append(table, node("p", "Checked " + new Date(run.completed_at).toLocaleString() + ". These samples do not qualify the model for a role."));
    if (["inconclusive", "rejected"].includes(run.results.json_schema)) {
      target.append(node("p", "For Role Studio, try short answers and a compact duty outline. The model did not return the required structure."));
    }
  }

  function profileRow({ id, profile, enabled }) {
    const ticket = session, row = node("details"), result = node("div", "", "model-result");
    row.dataset.id = id;
    result.setAttribute("role","status");
    const path = "/models/" + id + "/probe";
    const title = node("strong", profile.label);
    const head = node("summary"), identity = node("span"), controls = node("div","","model-actions");
    const permitted = profile.data.scope === "all_authorized" || profile.data.names.includes("model.probe");
    const limit = profile.teams.length + profile.seats.length;
    const access = !enabled ? "Revoked" : limit ? "Restricted" : "All teams";
    const badge = node("span", access, enabled ? "badge" : "badge revoked");
    identity.append(title, node("small", profile.model + " / " + new URL(profile.endpoint).host));
    head.append(identity, badge, node("span", profile.max_call_micros == null ? "No call limit set" :
      money(profile.max_call_micros) + " max / call", "model-cost"));
    const details = node("dl", "", "model-access"), data = new Map(sources);
    const entry = (label, value) => {
      const definition = node("dd", value);
      details.append(node("dt", label), definition);
      return definition;
    };
    entry("Data access", profile.data.scope === "all_authorized" ? "All authorized sources" :
      profile.data.names.map(key => data.get(key) || key).join(", ") || "No sources");
    if (limit) {
      const access = entry("Audience", "");
      const show = (ids, directory, label) => {
        const names = new Map(directory.map(item => [item.id, item.label || item.name]));
        for (const key of ids) {
          const line = node("div", label + ": " + (names.get(key) || key));
          if (names.has(key)) line.append(node("small", " (" + key + ")"));
          access.append(line);
        }
      };
      row.addEventListener("toggle", async () => {
        if (!row.open || access.childElementCount || !row.isConnected) return;
        access.textContent = "Checking team and employee names...";
        const [teams, seats] = await Promise.allSettled([
          profile.teams.length ? api("/teams") : null,
          profile.seats.length ? api("/seats") : null,
        ]);
        if (ticket !== session || !row.isConnected) return;
        access.replaceChildren();
        show(profile.teams, teams.value?.items || [], "Team");
        show(profile.seats, seats.value?.items || [], "AI employee");
      });
    }
    entry("Endpoint", profile.endpoint);
    entry("Task replies", profile.direct_task_replies ? "Direct answer" : "Provider default");
    entry("Quote review limit", profile.quote_review_tokens === 2048 ? "2,048 tokens" : "512 tokens");
    entry("Knowledge answers", profile.omit_knowledge_answer_response_format ? "JSON by prompt only" : "Provider JSON mode");
    entry("Workers and interviews", profile.omit_worker_response_format ? "JSON by prompt only" : "Provider JSON mode");
    entry("Model ID", id);
    row.append(head, details, controls);
    const read = node("button", "Last result", "secondary");
    read.type = "button";
    read.onclick = async () => {
      read.disabled = true;
      try { showResults(result, await api(path)); }
      catch (error) { if (ticket === session) say(error.message, true); }
      finally { read.disabled = false; }
    };
    controls.append(read);
    if (enabled && permitted && profile.max_call_micros != null) {
      const button = node("button", probes.has(id) ? "Retry checks" : "Run checks");
      const choice = node("label", "", "model-schema-check");
      const schema = node("input");
      schema.type = "checkbox";
      schema.checked = probes.get(id)?.includeSchema || false;
      schema.disabled = probes.has(id);
      choice.append(schema, "Check guided responses for Role Studio");
      const estimate = node("small");
      estimate.setAttribute("role", "status");
      const price = () => {
        const samples = schema.checked ? 5 : 4;
        const cost = profile.max_call_micros * samples;
        button.disabled = !probes.has(id) && (available === null || available < cost);
        estimate.textContent = button.disabled
          ? available === null ? "Set a daily limit before running checks." : "Not enough budget for these checks. Required: " + money(cost) + "."
          : samples + " samples, no company data. Maximum reservation: " + money(cost) + ".";
      };
      button.type = "button";
      schema.onchange = price;
      price();
      button.onclick = async () => {
        if (ticket !== session || button.disabled) return;
        const options = probes.get(id) || { key: crypto.randomUUID(), includeSchema: schema.checked };
        probes.set(id, options);
        schema.disabled = true;
        button.disabled = true;
        button.textContent = "Checking...";
        try {
          const run = await api(path + (options.includeSchema ? "?include_schema=true" : ""),
            { method: "POST", headers: { "Idempotency-Key": options.key } });
          if (ticket !== session) return;
          probes.delete(id);
          // A failed balance refresh must not offer a new paid request as a retry.
          showResults(result, run);
          button.textContent = "Checks recorded";
          try { await refresh("Compatibility checks recorded.", run); }
          catch { if (ticket === session) say("Checks recorded. Refresh to see the latest budget.", true); }
        } catch (error) {
          if (ticket === session) {
            say(error.message, true);
            button.textContent = "Retry checks";
            button.disabled = false;
          }
        }
      };
      controls.append(button);
      controls.before(choice);
      row.append(estimate);
    } else if (enabled) row.append(node("small", "Checks need a per-call limit and permission to send compatibility samples."));
    row.append(result);
    return { row, result };
  }

  function balance(budget) {
    ceiling = budget.daily_ceiling;
    const reserved = budget.task_reservations + budget.probe_reservations + budget.processing_reservations;
    available = ceiling === null ? null : Math.max(0, ceiling - reserved);
    const summary = node("div", "", "model-summary");
    summary.append(stat("Available today", money(available)), stat("Reserved", money(reserved)),
      stat("Daily limit", money(ceiling)));
    totals.replaceChildren(summary);
    if (ceiling !== null) {
      const meter = node("progress");
      meter.setAttribute("aria-label", "Daily budget reserved");
      meter.setAttribute("aria-valuetext", money(reserved) + " reserved of " + money(ceiling));
      meter.max = Math.max(1, ceiling);
      meter.value = Math.min(reserved, meter.max);
      totals.append(meter);
    } else totals.append(node("small", "Set a limit before checking or using a model."));
    const foot = node("div", "", "model-breakdown"), details = node("details");
    details.append(node("summary", "Reservation details"),
      stat("AI employee tasks", money(budget.task_reservations)),
      stat("Compatibility checks", money(budget.probe_reservations)),
      stat("Other processing", money(budget.processing_reservations)),
      node("small", "Each call reserves its maximum cost. See Company usage for recorded spend."));
    foot.append(details, node("small", budget.day + " / Resets at midnight UTC"));
    if (openUsage) foot.append(action("View company usage", openUsage, "quiet"));
    totals.append(foot);
    byId("model-limit").textContent = ceiling === null ? "Set daily limit" : "Edit daily limit";
  }

  async function refresh(message, run) {
    const ticket = ++generation;
    const [budget, models] = await Promise.all([api("/budget"), api("/models")]);
    if (ticket !== generation) return;
    balance(budget);
    const expanded = new Set([...list.querySelectorAll("details[open]")].map(row => row.dataset.id));
    list.replaceChildren();
    search.hidden = models.items.length < 4;
    if (search.hidden || message && !run) search.value = "";
    const rows = models.items.map(item => {
      const { row, result } = profileRow(item);
      row.open = expanded.has(item.id) || run?.profile_id === item.id;
      if (run?.profile_id === item.id) showResults(result, run);
      list.append(row);
      return row;
    });
    const empty = node("div", "", "model-start");
    list.append(empty);
    if (!rows.length) {
      empty.append(node("h3", "No models yet"),
        node("p", "Connect a local model, a hosted provider or your company gateway."));
    } else {
      empty.append(node("p", "No matching models."));
      search.oninput = () => {
        const q = search.value.trim().toLowerCase();
        for (const row of rows) row.hidden = !row.querySelector("summary").textContent.toLowerCase().includes(q);
        empty.hidden = rows.some(row => !row.hidden);
      };
      search.oninput();
    }
    say(message || "");
    panel.hidden = false;
  }
  byId("refresh-models").onclick = () => refresh().catch(error => say(error.message, true));
  return { clear, connect:refresh, refresh };
}
