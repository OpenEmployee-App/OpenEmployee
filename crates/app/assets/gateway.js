import { gatewayActivity, exactCost } from "./usage-apps.js";

// Gateway keys are machine credentials, independent of desk sessions.
export async function modelGateway({ api, node, button, input, field, form, page, run, active, selected, reload, onLeave }) {
  const base = "/gateway/services";
  const [{ items }, models, teams] = await Promise.all([api(base), api("/models"), api("/teams")]);
  if (!active()) return;
  const money = n => n.toLocaleString("en-US", { style: "currency", currency: "USD", maximumFractionDigits: 9 });
  const utc = time => new Date(time).toISOString().slice(0, 19).replace("T", " ") + " UTC";
  const state = record => record.revoked_at ? "Revoked" : Date.parse(record.expires_at) <= Date.now() ? "Expired" : "Active";
  const send = (path, body) => api(path, { method: "POST", body: JSON.stringify(body) });
  const selector = node("select");
  selector.add(new Option("New service", ""));
  for (const service of items) selector.add(new Option(service.label + " / " + state(service) + " / " + service.id.slice(0, 8), service.id));
  selector.value = selected || "";
  selector.onchange = () => reload(selector.value);
  const service = items.find(s => s.id === selected);
  if (!service) page.append(node("p", "Give an external application access to selected models. A service key cannot access workers, company search or tasks."));
  page.append(field("Gateway service", selector));
  if (service) inspect(service);
  else create();

  function create() {
    const label = input("text", { required: true, maxLength: 160 });
    const expires = input("datetime-local", { required: true });
    const numeric = (value, min, max, step = 1) => input("number", { value, min, max, step, required: true });
    const team = node("select");
    team.add(new Option("Company-wide profiles only", ""));
    for (const row of teams.items) team.add(new Option(row.label, row.id));
    const rate = numeric(30, 1, 60000), budget = numeric(0, 0, 1000000, .000001);
    const tokens = numeric(100000, 1, 1e12), output = numeric(2048, 1, 131072);
    const bindings = node("div"), rows = new Map();
    const add = button("Add another model", binding);
    const editor = form(async () => {
      const mapping = Array.from(rows.values(), row => ({
        alias: row.alias.value.trim(), profile_id: row.profile.value, operation: row.operation.value
      }));
      if (new Set(mapping.map(row => row.alias)).size !== mapping.length) throw new Error("Choose a different alias for each model.");
      const created = await send(base, {
        label: label.value.trim(), team_id: team.value || null, expires_at: new Date(expires.value + "Z").toISOString(),
        requests_per_minute: Number(rate.value), daily_ceiling: Math.round(Number(budget.value) * 1e6),
        daily_tokens: Number(tokens.value), max_output_tokens: Number(output.value), models: mapping
      });
      if (active()) await reload(created.id, "Service created. Issue a key to connect an application.");
    });
    editor.append(field("Service name", label), field("Service expires / UTC", expires), field("Profile access", team),
      node("p", "Choose a separate profile for each endpoint. The profile must allow gateway.external data and have an approved call ceiling."),
      bindings, add, field("Requests per 60 seconds", rate), field("Daily reservation limit / USD", budget),
      field("Daily token allowance", tokens), field("Maximum output tokens per chat", output),
      node("p", "Each request reserves the size of its input in bytes plus its maximum output tokens. Daily limits reset at midnight UTC."),
      button("Create service"));
    page.append(editor);
    team.onchange = () => { for (const row of rows.values()) profiles(row.profile); };
    function profiles(picker) {
      const previous = picker.value;
      picker.replaceChildren(new Option("Choose an approved profile", ""));
      for (const m of models.items) {
        const p = m.profile;
        if (!m.enabled || p.max_call_micros == null ||
            !(p.data?.scope === "all_authorized" || p.data?.names?.includes("gateway.external")) ||
            (p.teams?.length || p.seats?.length) && !p.teams?.includes(team.value)) continue;
        picker.add(new Option(p.label + " / " + p.model + " / " + money(p.max_call_micros / 1e6), m.id));
      }
      picker.value = previous;
    }
    function binding() {
      const panel = node("fieldset", "", "gateway-model");
      const alias = input("text", { required: true, maxLength: 96, pattern: "[A-Za-z0-9][A-Za-z0-9._\\-]*" });
      const profile = node("select"), operation = node("select");
      profile.required = true;
      profiles(profile);
      operation.add(new Option("Chat completions", "chat"));
      operation.add(new Option("Embeddings", "embeddings"));
      panel.append(node("legend", "Model binding"), field("External alias", alias),
        field("Operation", operation), field("Approved profile / per-call limit", profile));
      if (rows.size) panel.append(button("Remove model", () => { rows.delete(panel); panel.remove(); add.disabled = false; }));
      rows.set(panel, { alias, profile, operation });
      bindings.append(panel);
      add.disabled = rows.size >= 32;
    }
    binding();
  }

  function inspect(service) {
    const url = base + "/" + service.id;
    const live = state(service) === "Active";
    const totals = node("div", "", "gateway-today");
    const activeTeam = teams.items.find(t => t.id === service.team_id);
    page.append(node("p", (service.team_id ? activeTeam?.label || service.team_id : "Company-wide profiles")
      + " / Expires " + utc(service.expires_at)), node("h3", "Today / UTC"), totals);

    function showToday({ today, today_coverage: coverage }) {
      // Legacy totals coalesced missing measurements to zero. Only display a
      // measurement when its coverage is available from the same snapshot.
      if (!today || !coverage) {
        totals.replaceChildren(node("small", "Today's totals are unavailable. Refresh to check again."));
        return;
      }
      const summary = node("div", "", "local-stats gateway-usage");
      const { requests } = today;
      const { dispatched, metered, pending, finished_unpriced: unpriced, tokens, known_nanos: known } = coverage;
      const measured = tokens == null ? (requests ? "Unknown" : "0") : BigInt(tokens).toLocaleString();
      const spend = known == null ? (requests ? "Unknown" : "$0.00") : exactCost(known);
      const metric = (name, number, detail) => {
        const stat = node("div", "", "usage-stat");
        stat.append(node("span", name, "eyebrow"), node("strong", number));
        if (detail) stat.append(node("small", detail));
        summary.append(stat);
      };
      metric("Requests", requests.toLocaleString(), [
        pending && pending.toLocaleString() + " pending",
        requests > dispatched && (requests - dispatched).toLocaleString() + " without a recorded attempt"
      ].filter(Boolean).join(" / "));
      metric("Reported tokens", measured, metered < dispatched
        ? metered.toLocaleString() + " of " + dispatched.toLocaleString() + " measured" : "");
      metric("Known spend", spend, unpriced ? unpriced.toLocaleString() + " finished without a price" : "");
      totals.replaceChildren(summary,
        node("small", money(today.reserved_micros / 1e6) + " of " + money(service.daily_ceiling / 1e6) + " reserved"),
        node("small", today.reserved_tokens.toLocaleString() + " of " + service.daily_tokens.toLocaleString() + " tokens reserved"));
    }

    showToday(service);
    page.append(node("small", service.requests_per_minute + " requests per 60 seconds / " + service.max_output_tokens + " maximum output tokens"));
    const activity = button("View application usage", () => gatewayActivity({
      api, node, button, parent:page, trigger:activity, service:service.id
    }));
    activity.setAttribute("aria-haspopup", "dialog");
    page.append(activity);
    requestLookup();
    page.append(node("h3", "Approved destinations"), node("small", "Service ID: " + service.id),
      node("small", "Client base URL: " + location.origin + "/api/v1/gateway/v1"));
    for (const { alias, operation, profile_id } of service.models) {
      const profile = models.items.find(m => m.id === profile_id);
      page.append(node("p", alias + " / " + operation + " / " + (profile?.profile.label || profile_id) + (profile?.enabled ? "" : " (unavailable)")));
    }
    page.append(node("h3", "Service keys"));
    if (live) issue();
    else page.append(node("p", "This service can no longer call models or issue keys."));
    for (const key of service.keys) {
      const section = node("div", "", "gateway-key");
      section.append(node("strong", key.id), node("small", (live ? state(key) : "Inactive") + " / Expires " + utc(key.expires_at)),
        node("small", key.last_used ? "Last used " + utc(key.last_used) : "Never used"));
      if (live && state(key) === "Active") section.append(revoke("key", url + "/keys/" + key.id));
      page.append(section);
    }
    if (live) page.append(revoke("service", url));

    function requestLookup() {
      const id = input("search", { placeholder: "Client request ID (UUID)", autocomplete: "off",
        spellcheck: false, size: 36, maxLength: 45 });
      id.setAttribute("aria-label", "Client request ID");
      const result = node("div", "", "gateway-request-result");
      result.setAttribute("role", "status");
      let revision = 0;
      id.oninput = () => { ++revision; result.replaceChildren(); };
      const search = form(async () => {
        const current = ++revision;
        const entered = id.value.trim().toLowerCase();
        result.replaceChildren();
        if (!/^(?:[a-f0-9]{32}|[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12})$/.test(entered)) {
          result.textContent = "Enter the UUID used as the application's Idempotency-Key.";
          return;
        }
        let record;
        try {
          record = await send(url + "/requests/lookup", { request_id: entered, include_today: true });
        } catch (error) {
          if (!active() || revision !== current) return;
          if ([401, 403].includes(error.status)) {
            page.replaceChildren(node("p", "Administrator access is required. Refresh to check your access."));
            return;
          }
          if (error.status !== 404) throw error;
          result.textContent = "No reservation found for this request on this service.";
          return;
        }
        if (!active() || revision !== current) return;
        if (record.service_id !== service.id || record.request_id.replaceAll("-", "") !== entered.replaceAll("-", ""))
          throw new Error("The result did not match this service and request.");
        showToday(record);
        const status = {
          reserved: "Reserved / no provider attempt recorded", pending: "Provider result pending",
          success: "Provider succeeded / client delivery not tracked", invalid: "Unusable provider reply",
          unavailable: "Provider unavailable", rejected: "Request rejected"
        }[record.status];
        const price = record.cost_nanos === null ? "Cost unknown" :
          ({ reported: "Reported", estimate: "Estimated", free: "Free" }[record.cost_source]
          + " " + exactCost(record.cost_nanos));
        const usage = record.input_tokens === null ? "Tokens unknown" :
          record.input_tokens.toLocaleString() + " in / " + record.output_tokens.toLocaleString() + " out";
        result.append(node("strong", status), node("small", record.alias + " / " + utc(record.reserved_at)),
          node("p", price + " / " + usage),
          node("small", "Reserved: " + money(record.reserved_micros / 1e6) + " / " +
            record.reserved_tokens.toLocaleString() + " tokens"));
        if (record.call_id) result.append(node("small", "Usage ID: " + record.call_id));
      }, "local-filter");
      search.append(id, button("Look up"));
      page.append(node("h3", "Find a request"), search, result);
    }

    function issue() {
      const until = new Date(service.expires_at).toISOString().slice(0, 19);
      const date = input("datetime-local", { required: true, step: 1, max: until, value: until });
      const editor = form(async () => {
        const result = await send(url + "/keys", { expires_at: new Date(date.value + "Z").toISOString() });
        if (!active()) return;
        const panel = node("section", "", "gateway-secret gateway-key");
        const secret = input("password", { readOnly: true, autocomplete: "off", value: result.secret, spellcheck: false });
        delete result.secret;
        const dismiss = () => {
          discard();
          if (active()) reload(service.id, "Key issued.");
        };
        const discard = () => {
          clearTimeout(timer);
          secret.value = "";
          panel.remove();
        };
        const timer = setTimeout(dismiss, 60000);
        onLeave(discard);
        panel.append(node("strong", "New key / " + result.id),
          node("p", "Store this value now. It disappears in one minute or when you leave this page."),
          field("One-time service key", secret), button("Reveal and select key", () => {
            secret.type = "text";
            secret.focus();
            secret.select();
          }),
          button("Done", dismiss));
        editor.replaceWith(panel);
        panel.scrollIntoView({ block: "nearest" });
        return "Key issued. This is the only time the value is available.";
      });
      editor.append(field("Key expires / UTC", date), button("Issue key"));
      page.append(editor);
    }

    function revoke(kind, path) {
      const panel = node("details", "", "gateway-key");
      panel.append(node("summary", "Revoke " + kind),
        node("p", kind === "service" ? "This ends access for every key on this service." : "The application needs a different active key to continue."),
        button("Confirm revocation", () => run(async () => {
          await api(path, { method: "DELETE" });
          if (active()) await reload(service.id, "Access revoked.");
        })));
      return panel;
    }
  }
}
