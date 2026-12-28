// Operators provide the definition. Setup never contacts the MCP server or discovers tools.
const limit = 256 * 1024;
const bytes = text => new TextEncoder().encode(text).length;
const record = obj => obj !== null && typeof obj === "object" && !Array.isArray(obj);
const fields = (obj, names) => record(obj) && Object.keys(obj).every(key => names.includes(key));
const identifier = text => typeof text === "string" && /^[a-z0-9][a-z0-9._-]{0,95}$/i.test(text);
const uuid = text => typeof text === "string" && /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(text);
const named = label => typeof label === "string" && /[^\s\p{Cc}\p{Cf}]/u.test(label);
function identified(server) {
  if (!uuid(server.id)) throw new Error("Missing server identity");
  return named(server.label) ? server : {...server, label:"MCP server " + server.id};
}
const pointer = text => typeof text === "string" && text.startsWith("/result/") && text.length > 8 && bytes(text) <= 512;
const choices = {
  text: value => typeof value === "string" && bytes(value) <= 4096,
  integer: Number.isSafeInteger, boolean: value => typeof value === "boolean",
  object: record, list: Array.isArray
};

function definition(text) {
  if (bytes(text) > limit) throw new Error("Choose a definition up to 256 KiB.");
  let data;
  try {
    data = JSON.parse(text, (key, value) => {
      if (/^(?:credential|password|secret|authorization|headers?|token|api[_-]?key|access[_-]?token)$/i.test(key) ||
          (typeof value === "string" && /[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(value)) ||
          (typeof value === "number" && !Number.isSafeInteger(value))) throw new Error();
      return value;
    });
  } catch {
    throw new Error("Check the JSON. Remove credentials, headers, control characters and unsupported numbers.");
  }
  if (!fields(data, ["provider", "label", "endpoint", "operations"]) || data.provider !== "mcp" ||
      !named(data.label) || bytes(data.label) > 160) {
    throw new Error("Provide only label, provider (mcp), endpoint and operations. Choose the team separately.");
  }
  const address = data.endpoint;
  const problem = "Use an HTTPS base URL without a login, query or fragment. HTTP is for localhost only.";
  if (typeof address !== "string" || !/^https?:\/\/[a-z0-9.[\]:-]+(?:\/[a-z0-9._-]+)*\/?$/i.test(address) ||
      address.split("/").some(part => part === "." || part === "..") || !URL.canParse(address)) throw new Error(problem);
  const url = new URL(address);
  if (url.protocol !== "https:" && !["localhost","127.0.0.1","[::1]"].includes(url.hostname)) throw new Error(problem);
  data.endpoint = url.href.replace(/\/$/, "");
  if (!Array.isArray(data.operations) || !data.operations.length || data.operations.length > 128) {
    throw new Error("List between 1 and 128 approved tools.");
  }
  const seen = new Set();
  for (const [index, op] of data.operations.entries()) {
    const invalid = reason => { throw new Error("Tool " + (index + 1) + ": " + reason); };
    if (!fields(op, ["capability","method","path","resource_depth","arguments","mcp","verification"]) ||
        !identifier(op.capability) || seen.has(op.capability) || op.method !== "post") {
      invalid("Use a unique capability, method post and only MCP fields.");
    }
    seen.add(op.capability);
    if (!Array.isArray(op.path) || !op.path.length || op.path.length > 32 ||
        !op.path.every(s => fields(s, ["kind","text"]) && s.kind === "literal" && identifier(s.text))) {
      invalid("Use a fixed path made of literal segments.");
    }
    const tool = op.mcp, args = op.arguments === undefined ? {} : op.arguments, check = op.verification;
    if (!record(args) || Object.keys(args).length > 64 ||
        (op.resource_depth != null && !(Number.isInteger(op.resource_depth) && op.resource_depth >= 1 && op.resource_depth <= 8)) ||
        !fields(tool, ["name","protocol_version","resource_argument"]) || !identifier(tool.name) ||
        !["2025-06-18","2025-11-25"].includes(tool.protocol_version) ||
        (tool.resource_argument != null && (!identifier(tool.resource_argument) || Object.hasOwn(args, tool.resource_argument)))) {
      invalid("Check the tool name, protocol version, resource and arguments.");
    }
    for (const [name, rule] of Object.entries(args)) {
      if (!identifier(name) || !fields(rule, ["kind","required","allowed"]) ||
          typeof rule.kind !== "string" || !Object.hasOwn(choices, rule.kind) ||
          (Object.hasOwn(rule, "required") && typeof rule.required !== "boolean") ||
          (Object.hasOwn(rule, "allowed") && (!Array.isArray(rule.allowed) || !rule.allowed.every(choices[rule.kind])))) {
        invalid("Check each input name, type and allowed values.");
      }
    }
    const receipt = fields(check, ["kind","pointer"]) && check.kind === "receipt";
    const match = fields(check, ["kind","receipt","pointer","argument"]) && check.kind === "response_match" &&
      pointer(check.receipt) && identifier(check.argument) && Object.hasOwn(args, check.argument) && args[check.argument].required;
    if (check?.kind === "mcp_record") {
      const names = [check.resource_field, check.receipt_field].concat(check.fields);
      if (!fields(check, ["kind","resource_field","receipt_field","fields"]) || !tool.resource_argument ||
          !Array.isArray(check.fields) || !check.fields.length || check.fields.length > 16 ||
          !names.every(identifier) || new Set(names).size !== names.length) {
        invalid("Set a resource input and distinct names for the record ID, receipt and 1–16 returned fields.");
      }
    } else if (!(receipt || match) || !pointer(check.pointer)) {
      invalid("Use a path inside /result/ for the receipt and any matched value.");
    }
    if (bytes(JSON.stringify(op)) > 65536) invalid("Reduce this tool definition to 64 KiB or less.");
  }
  return data;
}

export function mcpSetup({ api, node, byId }) {
  const root = byId("mcp");
  const container = root.closest("[data-space=tools]");
  const visible = () => !root.hidden && !root.parentElement.hidden && !container.hidden;
  let version = 0;
  function wipe() {
    for (const input of root.querySelectorAll("input[type=password]")) input.value = "";
  }
  function clear() {
    version++;
    root.inert = false;
    wipe();
    root.replaceChildren();
    root.hidden = true;
  }
  function activate() {
    if (!visible()) return wipe();
    if (!root.childElementCount) list(false);
  }
  const observer = new MutationObserver(activate);
  for (const target of [root.parentElement, container]) {
    observer.observe(target, {attributes:true, attributeFilter:["hidden"]});
  }
  window.addEventListener("pagehide", wipe);
  function button(label, run, style = "secondary") {
    const item = node("button", label, style);
    item.type = "button";
    item.onclick = run;
    return item;
  }
  function field(label, input) {
    const item = node("label", label);
    item.append(input);
    return item;
  }
  function focus(item) {
    if (visible()) {
      item.focus({preventScroll:true});
      item.scrollIntoView({block:"nearest"});
    }
  }
  function page(label, navigate = true) {
    const ticket = ++version;
    wipe();
    const header = node("div", "", "tool-heading");
    const title = node("h2", label);
    title.tabIndex = -1;
    header.append(title);
    const status = node("p", "", "notice");
    status.setAttribute("role", "status");
    status.tabIndex = -1;
    const body = node("div", "", "mcp-body");
    root.replaceChildren(header, status, body);
    if (navigate) focus(title);
    const say = (message, error = false) => {
      status.textContent = message;
      status.classList.toggle("error", error);
      if (error) focus(status);
    };
    return { header, body, say, active: () => ticket === version };
  }
  function facts(pairs) {
    const facts = node("dl", "", "mcp-facts");
    for (const [name, value] of pairs) facts.append(node("dt", name), node("dd", value));
    return facts;
  }
  function actions(...controls) {
    const footer = node("div", "", "mcp-setup-actions");
    footer.append(...controls);
    return footer;
  }
  function back(view) {
    view.header.append(button("All servers", () => list(), "quiet"));
  }
  const count = n => n === 1 ? "1 tool" : n + " tools";
  const scope = server => server.team_id ? server.team_label || "Team unavailable" : "Company";
  const state = (text, good) => node("span", text, "badge" + (good ? "" : " revoked"));
  const pages = (view, host, id, draw) => {
    const next = button("Load more", () => load(after));
    let after;
    async function load(cursor) {
      next.disabled = true;
      const query = new URLSearchParams({limit:25});
      if (id) query.set("connection_id", id);
      if (cursor) query.set("after", cursor);
      try {
        const data = await api("/connections/mcp?" + query);
        if (!view.active()) return;
        view.say("");
        const selected = draw(data, !cursor, cursor);
        after = data.next_after;
        next.remove();
        if (after) {
          next.disabled = false;
          host.append(next);
        }
        if (cursor && selected) focus(selected);
      } catch (error) {
        if (!view.active()) return;
        host.replaceChildren();
        const denied = [401,403,404].includes(error.status);
        view.say(denied ? "Access changed. Check your administrator account." :
          "Could not load the latest settings. Refresh before making changes.", true);
        if (!denied) host.append(button("Try again", () => id ? detail(id) : list()));
      }
    }
    view.say("Checking server settings…");
    load();
  };
  function list(navigate = true) {
    const view = page("MCP servers", navigate);
    const rows = node("div", "", "mcp-inventory-rows");
    view.body.append(rows);
    pages(view, view.body, "", (data, first) => {
      if (first) {
        view.header.append(button("Refresh", () => list(), "quiet"), button("Add server", () => add(), ""));
        if (!data.items.length) {
          const start = node("div", "", "tool-empty");
          start.append(node("h3", "No servers registered"),
            node("p", "Add a Streamable HTTP server, then approve the tools your teams need."));
          rows.append(start);
        }
      }
      let target;
      for (const itemData of data.items) {
        const server = identified(itemData);
        const item = button("", () => detail(server.id), "mcp-inventory-row");
        const label = node("span");
        label.append(node("strong", server.label), node("small", server.origin || "Check the registered address"));
        item.append(label, node("span", scope(server)), node("span", count(server.tool_count)),
          state(server.enabled ? "Enabled" : "Revoked", server.enabled));
        target ||= item;
        rows.append(item);
      }
      return target;
    });
  }

  function profile(tool, endpoint) {
    const box = node("section", "", "mcp-tool");
    const name = node("h4", tool.name);
    const factsList = [["Capability", tool.capability], ["Protocol", tool.protocol_version]];
    if (endpoint) factsList.unshift(["Destination", endpoint]);
    factsList.push(["Resource input", tool.resource_argument || "Not sent to the tool"]);
    if (tool.resource_depth) factsList.push(["Resource depth", String(tool.resource_depth)]);
    if (tool.record) {
      factsList.push(["Verification", "Exact record"], ["Match record ID", tool.record.resource_field],
        ["Receipt field", tool.record.receipt_field], ["Returned fields", tool.record.fields.join(", ")]);
    } else {
      factsList.push(["Verification", tool.verification === "receipt" ? "Receipt" :
        "Receipt and match " + tool.match_argument]);
    }
    if (tool.receipt) factsList.push(["Receipt path", tool.receipt]);
    if (tool.match_path) factsList.push(["Match path", tool.match_path]);
    const head = node("div", "", "tool-heading");
    head.append(name, node("span", "Can change data", "badge tool-attention"));
    box.append(head, facts(factsList));
    if (tool.arguments.length) {
      const args = node("ul", "", "mcp-args");
      for (const arg of tool.arguments) {
        const row = node("li");
        row.append(node("strong", arg.name), node("span", arg.kind + (arg.required ? " · Required" : " · Optional")));
        if (arg.allowed_count) row.append(node("code", arg.values ? JSON.stringify(arg.values) : arg.allowed_count + " allowed"));
        args.append(row);
      }
      box.append(args);
    }
    return box;
  }
  function detail(id, message = "") {
    const view = page("Server settings");
    back(view);
    const rows = node("div", "", "mcp-inventory-rows");
    let server;
    pages(view, view.body, id, (data, first, cursor) => {
      if (data.server.id !== id) throw new Error();
      if (first) {
        server = identified(data.server);
        const head = node("div", "", "tool-heading");
        head.append(node("h3", server.label), state(server.enabled ? "Enabled" : "Revoked", server.enabled));
        if (server.enabled) head.append(button("Revoke server", () => revoke(server)));
        view.header.append(button("Refresh", () => detail(id)));
        const tools = node("div", "", "mcp-grid");
        for (const tool of data.tools) {
          const card = profile(tool);
          if (server.enabled && server.origin) card.append(button("Set up access", () => binding(server, tool)));
          tools.append(card);
        }
        view.body.append(head, facts([["Server", server.origin || "Address unavailable"],["Scope", scope(server)],
          ...(server.team_id ? [["Team ID",server.team_id]] : []), ["Connection ID", id]]),
          node("h3", "Registered tools"), tools, node("h3", "Team access"), rows);
        if (!data.items.length) rows.append(node("p", "No team access has been approved.", "tool-empty"));
        if (server.origin || !server.enabled) view.say(message);
        else view.say("Check the registered server address before approving access.", true);
      }
      let target;
      for (const item of data.items) {
        const row = node("details");
        const summary = node("summary");
        const team = node("span");
        team.append(node("strong", item.team_label), node("small", item.capability));
        summary.append(team, node("span", item.resource),
          state(!item.enabled ? "Revoked" : item.active ? "Available" :
            item.expires_at && Date.parse(item.expires_at) <= Date.now() ? "Expired" : "Inactive", item.active));
        target ||= summary;
        const tool = data.tools.find(tool => tool.capability === item.capability);
        const info = [["Team ID", item.team_id], ["Tool", tool?.name || "Unavailable"],
          [item.include_children ? "Includes children" : "Exact resource", item.resource],
          ["Approvals", item.require_review ? "Every use" : "Role and policy rules"],
          ["Input limits", item.restricted_arguments.join(", ") || "Tool defaults"],
          ["Expires", item.expires_at ? new Date(item.expires_at).toLocaleString() : "No set expiration"],
          ["Binding ID", item.id]];
        row.append(summary, facts(info));
        if (data.server.enabled && item.active && uuid(item.id)) {
          row.append(button("Revoke team access", () => revoke(server, {
            id:item.id, cursor, info:[["Team", item.team_label], ["Capability", item.capability], ...info]
          })));
        }
        rows.append(row);
      }
      return target;
    });
  }

  function revoke(server, binding) {
    const view = page(binding ? "Revoke team access" : "Revoke server");
    const cancel = () => detail(server.id);
    const target = binding ? "binding/" + binding.id : "connection/" + server.id;
    const info = [["Server", server.origin || "Address unavailable"], ["Connection ID", server.id]];
    if (binding) {
      info.push(...binding.info);
    } else {
      info.push(["Scope", scope(server)], ...(server.team_id ? [["Team ID", server.team_id]] : []),
        ["Registered tools", String(server.tool_count)]);
    }
    const controls = actions(button("Cancel", cancel), button("Confirm revocation", submit, ""));
    view.body.append(node("h3", server.label), facts(info),
      node("p", binding
        ? "Every employee using this approval will lose it. Other approvals still apply. To restore access, approve a new scope and assign it again."
        : "Every team and employee will lose all tools on this server. Its saved credential will be removed. To restore access, register a new server and approve access again."),
      node("p", "Revocation cannot undo a call already sent."), controls);
    function denied(error) {
      if (![401,403,404].includes(error.status)) return false;
      view.body.replaceChildren(button("All servers", () => list()));
      view.say("Access changed. Check your administrator account and the server.", true);
      return true;
    }
    async function submit() {
      if (!view.active() || !controls.isConnected) return;
      controls.remove();
      view.say("Revoking access…");
      try {
        await api("/access/" + target + "/revoke", {method:"POST", redirect:"error"});
      } catch (error) {
        if (!view.active() || denied(error)) return;
        // A lost response may follow a successful write. Read the same
        // inventory page and require the exact ID; never repeat the POST.
        const query = new URLSearchParams({connection_id:server.id, limit:25});
        if (binding?.cursor) query.set("after", binding.cursor);
        try {
          const data = await api("/connections/mcp?" + query);
          const row = binding ? data.items.find(item => item.id === binding.id) : data.server;
          if (data.server.id !== server.id || row?.enabled !== false) throw new Error();
        } catch (failure) {
          if (!view.active() || denied(failure)) return;
          view.body.append(button("Check settings", cancel));
          return view.say("Revocation not confirmed. Check the current settings before trying again.", true);
        }
      }
      if (view.active()) detail(server.id, binding ? "Team access revoked." : "Server revoked.");
    }
  }

  async function teams(view, selected, company) {
    view.say("Loading teams…");
    let items;
    try {
      ({items} = await api("/teams"));
    } catch {
      if (view.active()) view.say("Could not load teams. Return to the server list and try again.", true);
      return;
    }
    if (!view.active()) return;
    view.say("");
    const picker = node("select");
    picker.required = true;
    picker.append(new Option("Choose a team", ""));
    if (company) picker.append(new Option("Company · set access per team", "company"));
    const labels = new Set(), repeated = new Set();
    for (const {label} of items) {
      if (labels.has(label)) repeated.add(label);
      labels.add(label);
    }
    for (const {label, id} of items) {
      const option = new Option(label + (repeated.has(label) ? " · " + id : ""), id);
      option.dataset.label = label;
      picker.append(option);
    }
    if (selected) picker.value = selected;
    return picker;
  }
  function selection(picker) {
    const id = picker.value;
    return {id: id === "company" ? null : id, label: picker.selectedOptions[0].dataset.label || "Company"};
  }
  async function add(draft = "", selected = "") {
    const view = page("Add an MCP server");
    back(view);
    const picker = await teams(view, selected, true);
    if (!picker) return;
    const form = node("form", "", "mcp-form");
    const editor = node("textarea");
    editor.value = draft;
    editor.required = true;
    editor.rows = 10;
    editor.spellcheck = false;
    editor.autocomplete = "off";
    editor.placeholder = "Paste the server definition here";
    const file = node("input");
    file.type = "file";
    file.hidden = true;
    file.accept = ".json,application/json";
    const upload = button("Upload JSON", () => file.click());
    const submit = node("button", "Review server");
    const line = node("div", "", "tool-heading");
    const label = node("label", "Server definition");
    editor.id = "mcp-definition";
    label.htmlFor = editor.id;
    line.append(label, upload, file);
    const read = value => {
      try { return definition(value); }
      catch (error) {
        editor.value = "";
        view.say(error.message, true);
      }
    };
    file.onchange = async () => {
      const [source] = file.files;
      file.value = "";
      if (!source || !view.active()) return;
      editor.value = "";
      if (source.size > limit) return view.say("Choose a JSON file up to 256 KiB.", true);
      upload.disabled = editor.disabled = submit.disabled = true;
      try {
        const text = await source.text();
        if (!view.active()) return;
        if (read(text)) {
          editor.value = text;
          view.say("Definition loaded. Review it before saving.");
        }
      } catch {
        if (view.active()) view.say("Could not read this file. Choose a JSON definition.", true);
      } finally {
        upload.disabled = editor.disabled = submit.disabled = false;
        if (view.active() && editor.value) focus(submit);
      }
    };
    form.onsubmit = event => {
      event.preventDefault();
      if (!view.active() || submit.disabled) return;
      const checked = read(editor.value);
      if (checked) review(checked, selection(picker));
    };
    const helper = node("p", "Paste or upload JSON without credentials. Only the tools you list will be registered. ");
    const example = node("a", "Download example");
    example.href = "/assets/mcp-example.json";
    example.download = "invoice-connection.json";
    const lookup = node("a", "Lookup example");
    lookup.href = "/assets/mcp-lookup.json";
    lookup.download = "order-lookup.json";
    helper.append(example, " · ", lookup);
    form.append(field("Server scope", picker), line, editor, helper,
      actions(button("Cancel", () => list()), submit));
    view.body.append(form);
  }

  function commit(view, path, form, send, done, recover) {
    form.onsubmit = async event => {
      event.preventDefault();
      if (!view.active() || root.inert) return;
      const payload = send();
      if (!payload) return;
      root.inert = true;
      view.say("Saving…");
      let saved;
      try {
        saved = await api(path, {method:"POST", body:JSON.stringify(payload), redirect:"error"});
      } catch (error) {
        if (!view.active()) return;
        if ([400,401,403,404,409,413,422].includes(error.status)) {
          root.inert = false;
          view.say([401,403,404].includes(error.status) ? "Access changed. Check your administrator account and the server." :
            path === "/connections" ? "Server not registered. Check the definition and credential settings." :
            "Access not approved. Check the resource and the team’s permissions.", true);
          return;
        }
      } finally {
        if (view.active()) root.inert = false;
      }
      if (!view.active()) return;
      if (saved && uuid(saved.id)) return done(saved);
      form.remove();
      view.say("Save not confirmed. Check the latest settings before trying again.", true);
      view.body.append(button("Check settings", recover));
    };
  }
  function review(server, team) {
    const view = page("Review server");
    back(view);
    const tools = node("div", "", "mcp-grid");
    for (const op of server.operations) {
      const rule = op.verification;
      tools.append(profile({
        ...op.mcp, capability:op.capability, resource_depth:op.resource_depth,
        verification:rule.kind, match_argument:rule.argument, receipt:rule.receipt || rule.pointer,
        record:rule.kind === "mcp_record" ? rule : null,
        match_path:rule.kind === "response_match" ? rule.pointer : null,
        arguments:Object.entries(op.arguments || {}).map(([name, item]) =>
          ({...item, name, allowed_count:item.allowed?.length, values:item.allowed}))
      }, server.endpoint + "/" + op.path.map(part => part.text).join("/")));
    }
    const form = node("form", "", "mcp-form");
    form.autocomplete = "off";
    const token = node("input");
    token.type = "password";
    token.autocomplete = "off";
    token.spellcheck = false;
    form.append(field("Bearer token (optional)", token),
      node("p", "Saving registers these tools. No team or employee gets access yet."),
      actions(button("Edit definition", () => add(JSON.stringify(server, null, 2), team.id || "company")),
        node("button", "Register server")));
    view.body.append(node("h3", server.label), facts([["Scope", team.label], ...(team.id ? [["Team ID", team.id]] : []),
      ["Transport", "Streamable HTTP · " + count(server.operations.length)]]), tools, form);
    commit(view, "/connections", form, () => {
      const value = token.value;
      token.value = "";
      if (value && (!/^[!-~]{1,16384}$/.test(value) || JSON.stringify(server).includes(value))) {
        view.say("Use a token without spaces. Keep it out of the definition.", true);
        return;
      }
      return {...server, team_id:team.id, ...(value ? {credential:value} : {})};
    }, saved => detail(saved.id, "Server registered. No team access has been approved."), () => list());
  }

  async function binding(server, tool, draft) {
    const view = page("Set up team access");
    const cancel = () => detail(server.id);
    view.header.append(button("Back to server", cancel, "quiet"));
    const form = node("form", "", "mcp-form");
    const picker = server.team_id ? null : await teams(view, draft?.team.id, false);
    if (!server.team_id && !picker) return;
    if (picker && picker.options.length === 1) return view.say("Create a team in Administration first.", true);
    const teamInfo = picker ? field("Team", picker) : facts([["Team", server.team_label]]);
    const resource = node("input");
    resource.value = draft?.resource || "";
    resource.required = true;
    resource.autocomplete = "off";
    resource.spellcheck = false;
    resource.maxLength = 384;
    const expires = node("input");
    expires.type = "datetime-local";
    expires.value = draft?.expiry || "";
    form.append(teamInfo, field("Exact resource", resource),
      node("p", tool.resource_depth ? "Use " + (tool.resource_depth === 1 ? "one ID." :
        tool.resource_depth + " IDs separated by a slash.") : "Use an exact ID or path. Subitems are excluded."),
      field("Expires at (local time, optional)", expires),
      actions(button("Cancel", cancel), node("button", "Review access")));
    view.body.append(node("h3", server.label), profile(tool), form);
    form.onsubmit = event => {
      event.preventDefault();
      if (!view.active()) return;
      const parts = resource.value.split("/");
      if (!parts.every(item => /^[a-z0-9._:@=+!~-]{1,192}$/i.test(item) && item !== "." && item !== "..") ||
          (tool.resource_depth && parts.length !== tool.resource_depth)) {
        return view.say("Check the resource ID and number of parts. Spaces and wildcards are not allowed.", true);
      }
      const team = picker ? selection(picker) : {id:server.team_id, label:server.team_label};
      const expiry = expires.value;
      if (expiry && !(Date.parse(expiry) > Date.now())) return view.say("Choose an expiration in the future.", true);
      approve(server, tool, {team, resource:resource.value, expiry});
    };
  }
  function approve(server, tool, draft) {
    const view = page("Review team access");
    const cancel = () => detail(server.id);
    view.header.append(button("Cancel", cancel, "quiet"));
    const expiry = draft.expiry ? new Date(draft.expiry) : null;
    const form = node("form", "", "mcp-form");
    form.append(actions(button("Edit access", () => binding(server, tool, draft)),
      node("button", "Approve team access")));
    view.body.append(node("h3", server.label), profile(tool),
      facts([["Connection ID", server.id], ["Server", server.origin], ["Team", draft.team.label],
        ["Team ID", draft.team.id], ["Exact resource", draft.resource],
        ["Expires", expiry ? expiry.toLocaleString() + " · " + expiry.toISOString() : "No expiration"],
        ["Allowed inputs", "As registered"], ["Approval", "Required on every use"]]),
      node("p", "This makes the tool available for employee setup. It won’t change any employee’s tools."), form);
    commit(view, "/bindings", form, () => {
      if (expiry && expiry <= new Date()) return view.say("This access has expired. Edit the expiration.", true);
      return { team_id:draft.team.id, grant:{ connection:server.id, capability:tool.capability,
        resource:draft.resource, include_children:false, require_review:true, expires_at:expiry } };
    }, () => detail(server.id, "Team access approved. Assign the tool separately to an AI employee."), cancel);
  }
  return {clear, connect: () => { root.hidden = false; activate(); }};
}
