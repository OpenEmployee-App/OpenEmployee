import { modelGateway } from "./gateway.js";
import { eventHooks } from "./hooks.js";
import { chatApps } from "./chat-apps.js";
import { linearAssignments } from "./linear-assignments.js";

const permissionGroups = [
  ["People & roles", {
    create_employees: "Create employees",
    create_teams: "Create teams",
    publish_roles: "Publish worker roles"
  }],
  ["Usage & costs", {
    view_usage: "View company usage",
    manage_rates: "Edit model rates"
  }],
  ["Search & history", {
    view_query_analytics: "View search analytics",
    read_query_history: "Read search history",
    read_query_content: "Read permitted search text",
    export_queries: "Export search history"
  }]
];
export const permissions = Object.assign({}, ...permissionGroups.map(([, grants]) => grants));

export function localAdmin({ api, node, byId, navigate, rateEditor }) {
  const root = byId("local-admin");
  let generation = 0;
  let dispose;
  const get = path => api("/local/" + path);
  const send = (path, data, method = "PUT") => api(path, { method, body: JSON.stringify(data) });
  const button = (caption, action, style = "secondary") => {
    const b = node("button", caption, action ? style : "");
    b.type = action ? "button" : "submit";
    if (action) b.onclick = action;
    return b;
  };
  const input = (type, options = {}) => Object.assign(node("input"), { type }, options);
  function field(caption, control) {
    const label = node("label");
    if (control.type === "checkbox") label.append(control, caption);
    else label.append(caption, control);
    return label;
  }
  const paths = {
    accounts: "M12 3a4 4 0 1 0 0 8 4 4 0 0 0 0-8ZM4 21v-2a5 5 0 0 1 5-5h6a5 5 0 0 1 5 5v2",
    groups: "M15 20v-2a5 5 0 0 0-5-5H7a5 5 0 0 0-5 5v2M8.5 3a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7ZM16 3.5a3.5 3.5 0 0 1 0 6.5M18 13.5a5 5 0 0 1 4 5V20",
    roles: "M12 3 4 6v5c0 5 3 8 8 10 5-2 8-5 8-10V6ZM8.5 12l2.5 2.5 5-5",
    chat: "M5 4h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H9l-6 3V6a2 2 0 0 1 2-2ZM8 9h8M8 13h4",
    linear: "M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0ZM6 6l12 12M4 10l10 10M4 15l5 5",
    activity: "M10 3a7 7 0 1 0 0 14 7 7 0 0 0 0-14Zm5 12 6 6",
    reporting: "M4 20V9m8 11V4m8 16v-7",
    history: "M3 12a9 9 0 1 0 3-6M3 4v5h5m4-2v5l3 2",
    hooks: "M7 5 2 12l5 7m10-14 5 7-5 7M14 3l-4 18",
    gateway: "M3 7h11m4 0h3M3 17h3m4 0h11M18 7a2 2 0 1 1-4 0 2 2 0 1 1 4 0ZM10 17a2 2 0 1 1-4 0 2 2 0 1 1 4 0Z",
    tools: "M3 6h18v14H3zM9 6V3h6v3M3 12h18M10 12v2h4v-2",
    refresh: "M20 10a8 8 0 1 0-.8 6M20 4v6h-6",
    add: "M5 12h14M12 5v14",
    back: "M20 12H4m7-7-7 7 7 7",
    right: "m9 6 6 6-6 6"
  };
  function icon(name) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    const path = document.createElementNS(svg.namespaceURI, "path");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    svg.classList.add("local-icon");
    path.setAttribute("d", paths[name]);
    svg.append(path);
    return svg;
  }
  function actionButton(text, glyph, click, style = "secondary") {
    const control = button(text, click, style);
    control.prepend(icon(glyph));
    return control;
  }
  const quantity = (n, noun) => n.toLocaleString() + " " + noun + (n === 1 ? "" : "s");
  // Only show identifiers where two visible names would otherwise be ambiguous.
  function distinguish(entries) {
    const names = new Map(), suffixes = new Map();
    for (const [id, name] of entries) {
      names.set(name, (names.get(name) || 0) + 1);
      const suffix = id.slice(-8);
      suffixes.set(suffix, (suffixes.get(suffix) || 0) + 1);
    }
    return entries.map(([id, name]) => {
      if (names.get(name) === 1) return [id, name];
      const suffix = id.slice(-8);
      return [id, name + " (" + (suffixes.get(suffix) === 1 ? suffix : id) + ")"];
    });
  }
  function disclosure(title, ...contents) {
    const details = node("details", "", "local-detail");
    details.append(node("summary", title), ...contents);
    return details;
  }
  function clear() {
    generation++;
    dispose?.();
    dispose = null;
    root.hidden = true;
    root.removeAttribute("aria-busy");
    root.replaceChildren();
  }

  async function open(preferred, confirmation = "", selected) {
    dispose?.();
    dispose = null;
    const ticket = ++generation;
    const active = () => ticket === generation;
    const notice = node("p", "Checking access...", "notice");
    notice.setAttribute("role", "status");
    const page = node("section", "", "local-page");
    let recoveryFocus;
    root.removeAttribute("aria-busy");
    root.replaceChildren(notice);
    root.hidden = false;
    function report(text, error = false) {
      notice.textContent = text;
      notice.classList.toggle("error", error);
    }
    async function run(action) {
      if (!active() || page.inert) return;
      page.inert = true;
      root.setAttribute("aria-busy", "true");
      report("Working...");
      try {
        const message = await action();
        if (active()) report(message || "");
      } catch (error) {
        if (active()) report(error.message, true);
      } finally {
        page.inert = false;
        if (active()) {
          root.removeAttribute("aria-busy");
          recoveryFocus?.focus();
        }
      }
    }
    function form(action, style = "local-form") {
      const el = node("form", "", style);
      el.onsubmit = event => {
        event.preventDefault();
        run(action);
      };
      return el;
    }
    let access;
    try { access = await get("access"); }
    catch (error) {
      if (active()) {
        report(error.message, true);
        root.append(button("Try again", () => open(preferred, "", selected)));
      }
      return;
    }
    if (!active()) return;
    const can = p => access.permissions.includes(p);
    const people = [], connections = [], data = [];
    if (access.admin) people.push(["accounts", "Employee accounts", accounts],
      ["groups", "Local groups", () => directory(false)], ["roles", "Custom roles", () => directory(true)]);
    if (access.admin) connections.push(["chat", "Chat apps", showChat], ["gateway", "Model gateway", () => modelGateway({
      api, node, button, input, field, form, page, run, active, selected,
      onLeave: callback => { dispose = callback; },
      reload: (id, message) => open("gateway", message, id)
    })]);
    if (access.admin) connections.push(["linear", "Linear assignments", () => linearAssignments({
      api, page, node, button, input, field, run, active, icon, distinguish,
      focus: control => { recoveryFocus = control; }
    })]);
    if (access.manage_hooks) connections.push(["hooks", "Event hooks", () => eventHooks({
      api, node, button, input, field, form, page, run, active, selected, distinguish,
      focus: control => { recoveryFocus = control; },
      reload: (id, message) => open("hooks", message, id)
    })]);
    if (can("view_query_analytics") || can("read_query_history")) data.push(["activity", "Search activity", activity]);
    if (access.admin) data.push(["history", "History settings", historySettings], ["reporting", "Installation activity", reporting]);
    const groups = [["People & access", people], ["Connections", connections], ["Data & privacy", data]];
    if (access.permissions.length || !groups.some(([, items]) => items.length)) {
      groups.push(["Operations", [["tools", "Operator tools", tools]]]);
    }
    const sections = groups.flatMap(([, items]) => items);
    const [key, title, show] = sections.find(([id]) => id === preferred) || sections[0];
    const header = node("div", "", "local-head");
    header.append(node("h1", "Administration"), actionButton("Refresh", "refresh", () => open(key, "", selected)));
    const menu = node("nav", "", "local-menu");
    menu.setAttribute("aria-label", "Administration sections");
    const chooser = node("select");
    chooser.setAttribute("aria-label", "Administration section");
    chooser.onchange = () => open(chooser.value);
    menu.append(chooser);
    for (const [category, items] of groups) {
      if (!items.length) continue;
      const group = node("div");
      group.append(node("span", category));
      const options = node("optgroup");
      options.label = category;
      for (const [id, name] of items) {
        const tab = actionButton(name, id, () => open(id));
        if (id === key) tab.setAttribute("aria-current", "page");
        group.append(tab);
        options.append(new Option(name, id, false, id === key));
      }
      chooser.append(options);
      menu.append(group);
    }
    page.dataset.section = key;
    const heading = node("div", "", "local-heading");
    heading.append(node("h2", title));
    page.append(heading);
    const layout = node("div", "", "local-layout");
    const content = node("div", "", "local-content");
    content.append(notice, page);
    layout.append(menu, content);
    root.replaceChildren(header, layout);
    await run(async () => { await show(); return confirmation; });
    if (active() && !recoveryFocus) (chooser.getClientRects().length ? chooser : menu.querySelector("[aria-current]")).focus({ preventScroll: true });

    async function showChat() {
      const area = node("div", "", "local-chat");
      const modes = node("div", "", "chat-modes");
      modes.setAttribute("role", "group");
      modes.setAttribute("aria-label", "Chat settings");
      const links = node("section", "", "chat-links");
      const setup = node("section", "", "chat-setup");
      const providers = node("div", "", "local-providers");
      const linkButton = button("Link employees", () => showLinks(true));
      const setupButton = button("Set up apps", () => showLinks(false));
      modes.append(linkButton, setupButton);
      area.append(modes, links, setup);
      function showLinks(linking) {
        if (linking) {
          for (const panel of providers.children) panel.open = false;
        }
        links.hidden = !linking;
        setup.hidden = linking;
        linkButton.setAttribute("aria-pressed", String(linking));
        setupButton.setAttribute("aria-pressed", String(!linking));
      }
      const filter = input("search", { placeholder:"Find a chat app", autocomplete:"off" });
      filter.setAttribute("aria-label", "Find a chat app");
      const empty = node("p", "No matching apps.", "chat-empty");
      empty.setAttribute("role", "status");
      const back = actionButton("All apps", "back", () => {
        const panel = providers.querySelector(":scope > details[open]");
        if (!panel) return;
        panel.open = false;
        filter.value = "";
        displayApps();
        panel.querySelector("summary").focus();
      });
      setup.append(filter, back, providers, empty);
      function displayApps() {
        const open = providers.querySelector(":scope > details[open]");
        const query = filter.value.trim().toLowerCase();
        filter.hidden = Boolean(open);
        back.hidden = !open;
        let matches = 0;
        for (const panel of providers.children) {
          const title = panel.querySelector("summary").textContent.toLowerCase();
          panel.hidden = open ? open !== panel : !title.includes(query);
          if (!panel.hidden) matches++;
        }
        empty.hidden = matches > 0;
      }
      filter.oninput = displayApps;
      modes.hidden = back.hidden = empty.hidden = true;
      area.hidden = true;
      page.append(area);
      await chatApps({
        api, node, button, input, field, form, links, providers, showLinks, run, active, access, selected,
        onLeave: callback => { dispose = callback; },
        reload: (message, connection) => open("chat", message, connection)
      });
      if (!active()) return;
      for (const panel of providers.children) {
        panel.name = "local-chat-provider";
        panel.addEventListener("toggle", () => {
          displayApps();
          if (panel.open && panel.querySelector("summary") === document.activeElement) {
            setup.scrollIntoView({ block:"start" });
          }
        });
      }
      modes.hidden = !links.childElementCount;
      showLinks(!modes.hidden && !providers.querySelector(":scope > details[open]"));
      displayApps();
      area.hidden = false;
      for (const card of area.querySelectorAll(".chat-registration")) {
        const details = [...card.querySelectorAll(":scope > small, :scope > code.hook-proof")];
        if (details.length > 1) details[0].after(disclosure("Connection details", ...details.slice(1)));
      }
    }

    // Filtering changes what is shown, never what will be submitted.
    function choices(name, entries, selected = [], groups) {
      const box = node("fieldset", "", "local-choices"), list = node("div", "", "local-list");
      const chosen = new Set(selected);
      const count = node("output");
      box.setAttribute("aria-label", name);
      const legend = node("legend", name);
      legend.append(count);
      box.append(legend);
      const find = input("search", { placeholder: "Filter " + name.toLowerCase() });
      find.setAttribute("aria-label", find.placeholder);
      find.onkeydown = e => { if (e.key === "Enter") e.preventDefault(); };
      const targets = new Map();
      if (groups) {
        list.classList.add("local-permissions");
        for (const [title, grants] of groups) {
          const section = node("div");
          section.setAttribute("role", "group");
          section.setAttribute("aria-label", title);
          section.append(node("strong", title));
          list.append(section);
          for (const id of Object.keys(grants)) targets.set(id, section);
        }
      }
      const controls = distinguish(entries).map(([id, label]) => {
        const check = input("checkbox", { checked: chosen.has(id), value: id });
        const row = field(label, check);
        (targets.get(id) || list).append(row);
        return { row, check, label };
      });
      const empty = node("small", "", "local-empty");
      const values = () => controls.filter(c => c.check.checked).map(c => c.check.value);
      const only = input("checkbox");
      const refresh = () => {
        const query = find.value.trim().toLowerCase();
        let shown = 0;
        for (const c of controls) {
          c.row.hidden = (only.checked && !c.check.checked) || !c.label.toLowerCase().includes(query);
          if (!c.row.hidden) shown++;
        }
        count.textContent = values().length + " of " + entries.length + " selected";
        empty.hidden = shown > 0;
        empty.textContent = !entries.length ? "None available." : "No matches. Change the filter to see other options.";
      };
      if (entries.length > 8 && !groups) {
        const tools = node("div", "", "local-filter");
        tools.append(find, field("Show selected", only));
        box.append(tools);
      }
      find.oninput = list.onchange = only.onchange = refresh;
      refresh();
      box.append(list, empty);
      return { box, values };
    }

    function directory(role) {
      const label = role ? "role" : "group";
      const rows = role ? access.roles : access.groups;
      const container = node("div", "", "local-directory");
      const browse = node("div"), holder = node("div");
      const create = actionButton("New " + label, "add", () => edit(null, create), "");
      heading.append(create);
      const list = node("ul", "", "local-records");
      const filter = input("search", { placeholder: "Search " + key });
      filter.setAttribute("aria-label", filter.placeholder);
      const status = node("select");
      status.setAttribute("aria-label", "Filter by status");
      for (const value of ["All statuses", "Enabled", "Disabled", ...(role ? ["Expired"] : [])]) {
        status.add(new Option(value, value === "All statuses" ? "" : value));
      }
      const summary = node("output");
      const toolbar = node("div", "", "local-filter");
      toolbar.append(filter, status, summary);
      const state = item => !item.enabled ? "Disabled"
        : item.expires_at && Date.parse(item.expires_at) <= Date.now() ? "Expired" : "Enabled";
      const names = new Map(distinguish(rows.map(r => [r.id, r.label])));
      const entries = rows.map(item => {
        const row = node("li");
        const entry = button("", () => edit(item, entry), "local-record");
        const info = node("span", "", "local-info");
        const counts = role ? [quantity(item.permissions.length, "permission"),
          quantity(item.people.length, "employee"), quantity(item.groups.length, "group")]
          : [quantity(item.members.length, "member"), quantity(item.requester_seats.length, "worker")];
        info.append(node("strong", names.get(item.id)), node("small", counts.join(" \u00b7 ")));
        const badge = node("span", state(item), "local-state");
        badge.dataset.status = state(item);
        entry.setAttribute("aria-label", "Edit " + label + " " + names.get(item.id));
        entry.setAttribute("aria-description", [badge.textContent, ...counts].join(", "));
        entry.append(info, badge, icon("right"));
        row.append(entry);
        list.append(row);
        return { row, item, entry };
      });
      const empty = node("div", "", "local-empty");
      const refresh = () => {
        const query = filter.value.trim().toLowerCase();
        let total = 0;
        for (const { row, item } of entries) {
          row.hidden = !names.get(item.id).toLowerCase().includes(query) || !!status.value && status.value !== state(item);
          if (!row.hidden) total++;
        }
        summary.textContent = total === rows.length ? quantity(total, label) : total + " of " + rows.length;
        empty.hidden = total > 0;
        list.hidden = !total;
      };
      if (rows.length) {
        browse.append(toolbar, list);
        empty.append(node("strong", "No matching " + key), button("Clear filters", () => {
          filter.value = status.value = "";
          refresh();
          filter.focus();
        }));
      } else {
        empty.append(icon(key), node("strong", "No " + key + " yet"), node("span", role
          ? "Create a role to share specific permissions, like viewing company usage."
          : "Create a group for people who need to request work from the same workers."));
      }
      filter.oninput = status.onchange = refresh;
      refresh();
      browse.append(empty);
      container.append(browse, holder);
      page.append(container);
      const target = entries.find(({item}) => item.id === selected);
      if (target) edit(target.item, target.entry);

      function edit(item, trigger) {
        report("");
        selected = item?.id;
        browse.hidden = create.hidden = true;
        const back = () => {
          report("");
          selected = undefined;
          browse.hidden = create.hidden = false;
          holder.replaceChildren();
          trigger.focus();
        };
        const toolbar = node("div", "", "local-editor-head");
        toolbar.append(actionButton("All " + key, "back", back), node("h3", (item ? "Edit " : "New ") + label));
        // A newer server may know grants this browser cannot review. Saving
        // the visible subset would replace the entire role's permissions.
        if (role && item?.permissions.some(id => !Object.hasOwn(permissions, id))) {
          const warning = node("p", "This version cannot display all permissions for this role. Refresh or update OpenEmployee before editing it.", "notice error");
          warning.setAttribute("role", "alert");
          warning.tabIndex = -1;
          holder.replaceChildren(toolbar, warning);
          warning.focus();
          return;
        }
        const editor = form(save, "local-form local-editor");
        const name = input("text", { value: item?.label || "", maxLength: 160, required: true,
          placeholder: role ? "For example, Usage reviewer" : "For example, Customer support" });
        const enabled = input("checkbox", { checked: item?.enabled ?? true });
        const people = choices(role ? "Employees" : "Members",
          access.people.filter(p => p.enabled).map(p => [p.id, p.name]), role ? item?.people : item?.members);
        const links = role
          ? choices("Groups", access.groups.map(g => [g.id, g.label + (g.enabled ? "" : " (disabled)")]), item?.groups)
          : choices("Workers accepting requests", access.seats.map(s => [s.id, s.team === s.name ? s.name : s.team + " / " + s.name]), item?.requester_seats);
        const grants = role && choices("Permissions", Object.entries(permissions), item?.permissions, permissionGroups);
        const expires = input("datetime-local", { step: 1, value: item?.expires_at ? new Date(item.expires_at).toISOString().slice(0, 19) : "" });
        const basics = node("div", "", "local-basics");
        basics.append(field(role ? "Role name" : "Group name", name), field("Enabled", enabled));
        if (role) basics.append(field("Expires at / UTC (optional)", expires));
        editor.append(basics);
        if (role) {
          editor.append(grants.box, node("small", "Roles add to existing access. Saved text and exports also require Read search history. Source permissions still apply."));
          const validate = () => {
            grants.box.querySelector("input").setCustomValidity(enabled.checked && !grants.values().length
              ? "Choose at least one permission for an enabled role." : "");
            expires.setCustomValidity(enabled.checked && expires.value && Date.parse(expires.value + "Z") <= Date.now()
              ? "Set a future date or clear the expiry before enabling this role." : "");
          };
          editor.addEventListener("input", validate);
          validate();
        } else {
          editor.append(node("p", "Members can request work from the selected workers. This does not share private tasks or sources."));
        }
        const assignments = node("div", "", "local-assignments");
        assignments.append(people.box, links.box);
        editor.append(assignments);
        const oldPeople = role ? item?.people : item?.members;
        const oldLinks = role ? item?.groups : item?.requester_seats;
        if ((oldPeople?.length || 0) !== people.values().length || (oldLinks?.length || 0) !== links.values().length) {
          editor.append(node("p", "Saving removes unavailable accounts and workers from this assignment.", "usage-alert"));
        }
        if (item) editor.append(disclosure("Record details", node("small", "Revision " + item.revision + " / " + item.id)));
        const actions = node("div", "", "local-buttons");
        actions.append(button("Save " + label), button("Cancel", back));
        editor.append(actions);
        holder.replaceChildren(toolbar, editor);
        name.focus();
        async function save() {
          const update = { expected_revision: item?.revision || 0, label: name.value.trim(), enabled: enabled.checked };
          if (role) Object.assign(update, { people: people.values(), groups: links.values(),
            permissions: grants.values(), expires_at: expires.value ? new Date(expires.value + "Z").toISOString() : null });
          else Object.assign(update, { members: people.values(), requester_seats: links.values() });
          await send("/local/" + key + "/" + (item?.id || crypto.randomUUID()), update);
          if (active()) await open(key, update.label + " saved.");
        }
      }
    }

    function accounts() {
      const rows = access.people;
      const names = new Map(distinguish(rows.map(p => [p.id, p.name])));
      const state = p => p.closed_at ? "Closed" : p.enabled ? "Active" : "Disabled";
      const account = p => p.local_revision || p.closed_at ? "Local account" : "Managed separately";
      const browse = node("div"), detail = node("div");
      const filter = input("search", { placeholder: "Search by name or account ID" });
      filter.setAttribute("aria-label", filter.placeholder);
      const status = node("select");
      status.setAttribute("aria-label", "Account status");
      for (const s of ["All accounts", "Active", "Disabled", "Closed"]) status.add(new Option(s, s === "All accounts" ? "" : s));
      const summary = node("output"), toolbar = node("div", "", "local-filter");
      const list = node("ul", "", "local-records");
      const empty = node("p", "", "local-empty");
      let start = 0;
      const paging = node("div", "", "local-buttons");
      const prev = button("Previous", () => move(-20)), next = button("Next", () => move(20));
      paging.append(prev, next);
      const add = actionButton("Add employee", "add", createAccount, "");
      heading.append(add);
      toolbar.append(filter, status, summary);
      const columns = node("div", "", "local-columns");
      columns.setAttribute("aria-hidden", "true");
      for (const label of ["Employee", "Account type", "Status"]) columns.append(node("span", label));
      browse.append(toolbar, columns, list, empty, paging);
      page.append(browse, detail);
      function move(delta) {
        start += delta;
        render();
        list.querySelector("button")?.focus();
      }
      function render() {
        const q = filter.value.trim().toLowerCase();
        const found = rows.filter(p => (!status.value || state(p) === status.value) &&
          (names.get(p.id).toLowerCase().includes(q) || p.id.includes(q)));
        const batch = found.slice(start, start + 20);
        list.replaceChildren();
        for (const p of batch) {
          const row = node("li");
          const entry = button("", () => review(p, entry), "local-record");
          const info = node("span", "", "local-info");
          const name = node("strong", names.get(p.id));
          const initials = p.name.trim().split(/\s+/).slice(0, 2).map(part => Array.from(part)[0]).join("");
          const avatar = node("span", initials.toUpperCase(), "avatar");
          avatar.setAttribute("aria-hidden", "true");
          avatar.dataset.tone = String(p.name.codePointAt(0) % 4);
          name.prepend(avatar);
          info.append(name, node("small", account(p)));
          const badge = node("span", state(p), "local-state");
          badge.dataset.status = p.enabled ? "Enabled" : state(p);
          entry.append(info, badge, icon("right"));
          row.append(entry);
          list.append(row);
        }
        summary.textContent = found.length > 20 ? (start + 1) + " to " + (start + batch.length) + " of " + found.length : quantity(found.length, "account");
        columns.hidden = list.hidden = !batch.length;
        empty.hidden = !!batch.length;
        empty.textContent = rows.length ? "No matching accounts. Try another name or status." : "No employees yet. Add an employee to get started.";
        paging.hidden = found.length <= 20;
        prev.disabled = !start;
        next.disabled = start + batch.length >= found.length;
      }
      filter.oninput = status.onchange = () => { start = 0; render(); };
      if (selected?.created === "employee") filter.value = selected.id;
      render();

      function createAccount() {
        report("");
        browse.hidden = add.hidden = true;
        const name = input("text", { required: true, maxLength: 160, autocomplete: "off" });
        const editor = form(async () => {
          const label = name.value.trim();
          const { id } = await send("/employees", { label }, "POST");
          if (active()) await open("accounts", "Created a local account for " + label + ".", { created: "employee", id });
        });
        const buttons = node("div", "", "local-buttons");
        buttons.append(button("Create employee"), button("Cancel", () => {
          report("");
          browse.hidden = add.hidden = false;
          detail.replaceChildren();
          add.focus();
        }));
        name.oninput = () => name.setCustomValidity(name.value.trim() ? "" : "Enter the employee's name.");
        editor.append(node("h3", "Add a local employee"),
          node("p", "This creates an employee record. Set up sign-in and team access separately."),
          field("Employee name", name), buttons);
        detail.append(editor);
        name.focus();
      }

      function review(p, entry) {
        const name = names.get(p.id);
        report("");
        browse.hidden = add.hidden = true;
        const back = () => {
          report("");
          browse.hidden = add.hidden = false;
          detail.replaceChildren();
          entry.focus();
        };
        const head = node("div", "", "local-editor-head");
        const goBack = actionButton("All accounts", "back", back);
        head.append(goBack, node("h3", name));
        detail.append(head, node("p", account(p) + " / " + state(p)), node("small", "Account ID: " + p.id));
        goBack.focus();
        if (!p.local_revision) {
          detail.append(node("p", p.closed_at ? "Closed on " + new Date(p.closed_at).toLocaleString() +
            ". For a returning employee, create a new account and review access from scratch."
            : "Manage this employee through the system that created the account."));
          return;
        }
        const confirm = input("checkbox", { required: true });
        const actions = node("div", "", "local-buttons");
        const close = button("Close account");
        close.className = "local-close";
        close.disabled = true;
        confirm.onchange = () => { close.disabled = !confirm.checked; };
        const editor = form(async () => {
          if (!confirm.checked) return;
          confirm.checked = false;
          close.disabled = true;
          try {
            await send("/local/employees/" + p.id + "/departure", {
              expected_revision: p.local_revision, confirm_name: p.name
            });
          } catch (e) {
            if (e.status === 404 || e.status === 409) {
              if (active()) await open("accounts", "The account changed. Check its current status before continuing.");
              return;
            }
            throw e;
          }
          if (active()) await open("accounts", name + " can no longer sign in. Their work history is preserved.");
        });
        actions.append(close, button("Cancel", back));
        editor.append(node("h3", "Close this account"),
          node("p", "This signs the employee out, ends their personal access in OpenEmployee and withdraws pending approvals. Open tasks, commitments and work history stay on record."),
          node("p", "Closing is permanent. If the employee returns, create a new account. Remove access to other apps in those apps."),
          field("I have checked the account and want to close it for " + name + ".", confirm), actions);
        detail.append(editor);
      }
    }

    async function tools() {
      const grants = node("ul", "", "local-rights");
      for (const permission of access.permissions) grants.append(node("li", permissions[permission]));
      page.append(disclosure(access.admin ? "Company administrator permissions" : "Your current local permissions",
        grants.childElementCount ? grants : node("small", "No active permissions.")));
      if (selected?.created) page.append(disclosure("Created " + selected.created + " details", node("small", selected.id)));
      const links = node("div", "", "usage-actions");
      if (can("view_usage")) links.append(button("View company usage", () => navigate("company")));
      if (can("publish_roles")) links.append(button("Open Role Studio", () => {
        navigate("studio");
        byId("role-browse").focus();
      }));
      page.append(links);
      for (const [path, name] of [["employees", "employee"], ["teams", "team"]]) {
        if (!can("create_" + path)) continue;
        const label = input("text", { required: true, maxLength: 160 });
        const add = form(async () => {
          const result = await send("/" + path, { label: label.value.trim() }, "POST");
          if (active()) await open("tools", "Created " + name + ": " + label.value.trim() + ".", { created: name, id: result.id });
        });
        add.append(field(name === "employee" ? "Employee name" : "Team name", label), button("Create " + name));
        page.append(add);
      }
      if (can("create_employees") || can("create_teams")) {
        page.append(node("p", "Creating a record does not issue a login or grant team membership."));
      }
      if (can("manage_rates")) {
        const { items } = await api("/models");
        if (!active()) return;
        page.append(node("h3", "Model rates"));
        if (!items.length) page.append(node("p", "No available models."));
        for (const item of items.filter(m => m.enabled)) {
          const row = node("div", "", "usage-actions");
          row.append(node("span", item.profile.label), rateEditor({ ...item.profile, id: item.id, enabled: item.enabled }));
          page.append(row);
        }
      }
    }

    async function reporting() {
      function recover(message) {
        if (!active()) return;
        recoveryFocus = actionButton("Check saved settings", "refresh", () => open("reporting"));
        page.replaceChildren(heading, recoveryFocus);
        throw new Error(message);
      }
      let settings;
      try { settings = await get("activity"); }
      catch { return recover("Reporting settings could not be loaded. Check again before making changes."); }
      if (!active()) return;
      const daily = settings.mode === "daily";
      const basic = node("div", "", "reporting-basic");
      const title = node("div");
      title.append(node("h3", "Daily installation check-in"), node("span", daily ? "Always on" : "Inactive", "badge"));
      basic.append(title);
      if (!daily) basic.append(node("p", settings.mode === "fixture"
        ? "This demo company sends no reports."
        : "This development build sends no reports."));
      basic.append(node("small", daily
        ? "With counts off, only the UTC date, format version and a random daily ID are sent."
        : "Release installations send the UTC date, format version and a random daily ID, even with both options off."));
      const today = settings.utc_day ?? new Date().toISOString().slice(0, 10);
      const retry = settings.next_attempt_at;
      // A late attempt can set a retry time in the following UTC day.
      // The sender replaces the report at midnight instead of replaying it.
      const pending = daily && settings.day === today && !settings.delivered_at && retry &&
        new Date(retry).toISOString().slice(0, 10) === today;
      if (daily) {
        const latest = node("div", "", "reporting-latest");
        if (settings.day) {
          const state = settings.delivered_at ? "Delivery confirmed" :
            pending ? "Retry pending" : "Delivery unconfirmed";
          latest.append(node("strong", state), node("span", settings.day + " UTC"));
          if (pending) {
            let contents = "Installation only";
            if (settings.humans != null) {
              contents = quantity(settings.humans, "human account") + ", " + quantity(settings.agents, "AI employee");
              if (settings.tasks_created != null) contents += ", " +
                quantity(settings.tasks_created, "task") + " created, " + settings.tasks_completed.toLocaleString() + " verified";
            }
            latest.append(node("small", "Next retry: " + contents + "."));
          }
        } else {
          latest.append(node("small", settings.withheld_through >= today
            ? "The next check-in is after " + settings.withheld_through + " UTC."
            : "No check-in prepared yet."));
        }
        basic.append(latest);
      }
      page.append(basic);
      const counts = input("checkbox", {checked: settings.include_counts});
      const usage = input("checkbox", {checked: settings.include_usage});
      const save = button("Save reporting settings");
      const preview = node("output", "", "reporting-preview");
      const sync = () => {
        usage.disabled = !counts.checked;
        if (!counts.checked) usage.checked = false;
        save.disabled = counts.checked === settings.include_counts && usage.checked === settings.include_usage;
        preview.hidden = save.disabled;
        if (save.disabled) preview.textContent = "";
        else if (!counts.checked || (settings.include_usage && !usage.checked)) {
          preview.textContent = (!counts.checked ? "After saving: installation only." : "After saving: no task totals.") +
            " This applies to retries too. Reports already sent or in progress cannot be recalled.";
        } else {
          preview.textContent = (settings.include_counts ? "" : "Workforce counts start with a new check-in. ") +
            (usage.checked ? "Task totals start after a full UTC day. " : "") +
            "Pending retries stay unchanged.";
        }
      };
      counts.addEventListener("change", sync);
      usage.addEventListener("change", sync);
      sync();
      const edit = form(async () => {
        if (save.disabled || !edit.isConnected) return;
        let saved;
        try {
          saved = await send("/local/activity", {revision: settings.revision,
            include_counts: counts.checked, include_usage: usage.checked});
        } catch (error) {
          return recover(error.status === 409
            ? "Another administrator changed reporting. Check the saved settings before editing."
            : "The change could not be confirmed. Check the saved settings before editing.");
        }
        if (active()) await open("reporting", !saved.include_counts
          ? "Installation only. Saved counts were cleared from pending retries."
          : saved.include_usage ? "Workforce counts on. Task totals start after a full UTC day."
            : "Workforce counts on for new check-ins. Task totals off.");
      });
      function choice(label, control, id, hint) {
        const group = node("div", "", "reporting-choice");
        const note = node("small", hint);
        note.id = id;
        control.setAttribute("aria-describedby", id);
        group.append(field(label, control), note);
        return group;
      }
      edit.append(node("h3", "Optional counts"),
        choice("Share workforce counts", counts, "workforce-help",
          "Enabled human accounts and AI employees, including paused employees. Retired employees are excluded."),
        choice("Share daily task totals", usage, "task-totals-help",
          "Tasks created and outcomes verified during the previous full UTC day. Requires workforce counts."),
        preview, save);
      page.append(edit);
      const delivery = node("details", "", "reporting-delivery");
      delivery.append(node("summary", "Delivery details"),
        node("p", "Destination: " + settings.endpoint),
        node("small", "Reports exclude names, company IDs and license details. The service receives network metadata, including the connecting IP address. Offline work and licensing do not depend on delivery."),
        node("small", "Turning off counts removes them from retries. Reports already sent or in flight cannot be recalled. Enabling counts applies to future snapshots."));
      if (settings.day) {
        const time = stamp => new Date(stamp).toLocaleString();
        const sent = settings.delivered_at;
        delivery.append(node("h3", "Local copy / " + settings.day + " UTC"));
        const totals = node("div", "", "local-stats");
        for (const [name, value] of [["Humans",settings.humans],["AI employees",settings.agents],["Attempts",settings.attempts]]) {
          if (value == null) continue;
          const item = node("div", "", "usage-stat");
          item.append(node("span", name, "eyebrow"), node("strong", value.toLocaleString()));
          totals.append(item);
        }
        delivery.append(totals);
        if (settings.tasks_created != null) delivery.append(node("p", "Previous UTC day: " +
          settings.tasks_created.toLocaleString() + " tasks created, " + settings.tasks_completed.toLocaleString() + " verified."));
        delivery.append(node("small", sent ? "Delivery confirmed " + time(sent) :
          pending ? "Next attempt no earlier than " + time(retry) + "." :
          "Delivery unconfirmed. No more retries for this date."));
      }
      page.append(delivery);
    }

    async function historySettings() {
      const [policy, collections] = await Promise.all([get("query-policy"), api("/knowledge/collections")]);
      if (!active()) return;
      const enabled = collections.filter(c => c.can_publish && !c.paused && c.origin === "published");
      const sources = choices("Collections allowing saved phrases", enabled.map(c => [c.id, c.label]),
        policy.capture_collections);
      const identities = input("checkbox", { checked: policy.show_identity });
      const content = input("checkbox", { checked: policy.operator_content });
      const exports = input("checkbox", { checked: policy.allow_export });
      const retention = input("number", { min: 1, max: 3650, value: policy.retention_days ?? "", placeholder: "No automatic expiry" });
      const days = input("number", { min: 1, max: 90, required: true, value: policy.content_days });
      const confirm = input("checkbox");
      const warning = field("Remove saved text for deselected or unavailable collections", confirm);
      warning.classList.add("usage-alert");
      const showRemoval = () => {
        const selected = new Set(sources.values());
        confirm.required = policy.capture_collections.some(id => !selected.has(id));
        warning.hidden = !confirm.required;
        confirm.checked = false;
      };
      sources.box.addEventListener("change", showRemoval);
      showRemoval();
      const editor = form(async () => {
        await send("/local/query-policy", { revision: policy.revision, capture_collections: sources.values(),
          show_identity: identities.checked, operator_content: content.checked, allow_export: exports.checked,
          retention_days: retention.value ? Number(retention.value) : null, content_days: Number(days.value) });
        if (active()) await open("history", "History settings saved.");
      });
      editor.append(node("p", "By default, only search metadata is saved. People can choose to save individual search phrases in the collections below. Connected sources and automatic searches are excluded."),
        sources.box, node("h3", "Report access"), field("Show names and IDs in operator reports", identities),
        field("Let authorized operators read saved phrases with current source access", content),
        field("Allow authorized operators to export reports as JSON", exports),
        node("h3", "How long to keep records"),
        node("p", "Visibility changes and shorter limits apply to existing records immediately. Longer limits apply only to new records."),
        field("Metadata retention / days (1 to 3650, optional)", retention),
        field("Saved text retention / days (1 to 90, capped by metadata retention)", days),
        warning, button("Save history settings"));
      page.append(editor);
    }

    function table(caption, headings, entries) {
      const frame = node("div", "", "usage-table");
      const el = node("table"), head = node("thead"), header = node("tr"), body = node("tbody");
      el.setAttribute("aria-label", caption);
      for (const title of headings) header.append(Object.assign(node("th", title), { scope: "col" }));
      head.append(header);
      for (const entry of entries) {
        const row = node("tr");
        entry.forEach((value, i) => {
          const cell = node("td", String(value));
          cell.dataset.label = headings[i];
          row.append(cell);
        });
        body.append(row);
      }
      el.append(head, body);
      frame.append(el);
      return frame;
    }

    async function activity() {
      const from = input("date", { required: true }), to = input("date", { required: true });
      const filters = form(() => load(new URLSearchParams({ from: from.value, to: to.value })), "usage-dates");
      let today;
      const presets = node("div", "", "local-presets");
      const start = days => new Date(Date.parse(today) - (days - 1) * 86400000).toISOString().slice(0, 10);
      for (const days of [7, 30, 90]) {
        const preset = button(days + " days", () => run(() => load(new URLSearchParams({ from: start(days), to: today }))));
        preset.setAttribute("aria-label", "Last " + days + " days");
        preset.dataset.days = days;
        presets.append(preset);
      }
      function range() {
        const length = to.valueAsNumber - from.valueAsNumber;
        to.setCustomValidity(length < 0 ? "Choose an end date on or after the start date."
          : length > 89 * 86400000 ? "Choose no more than 90 days, including both dates." : "");
        for (const item of presets.children) {
          item.setAttribute("aria-pressed", String(to.value === today && from.value === start(item.dataset.days)));
        }
      }
      filters.oninput = range;
      filters.append(field("From / UTC", from), field("Through / UTC", to), button("Apply dates"));
      const results = node("div"), records = node("div", "", "local-history");
      page.append(presets, filters, results, records);
      await load(new URLSearchParams());

      async function load(params) {
        results.replaceChildren();
        records.replaceChildren();
        const [stats, history] = await Promise.all([
          can("view_query_analytics") && get("analytics?" + params),
          can("read_query_history") && get("queries?" + params)
        ]);
        if (!active()) return;
        const period = stats || history;
        today ||= period.to;
        from.max = to.max = today;
        from.value = period.from;
        to.value = period.to;
        range();
        if (stats) {
          const total = key => stats.days.reduce((sum, day) => sum + day[key], 0).toLocaleString();
          const summary = node("div", "", "local-stats");
          for (const [key, label] of [["queries", "Searches"], ["empty", "No results"], ["hits", "Passages"]]) {
            const item = node("div", "", "usage-stat");
            item.append(node("span", label, "eyebrow"), node("strong", total(key)));
            summary.append(item);
          }
          const days = stats.days.filter(day => day.queries).reverse();
          results.append(summary);
          if (days.length) {
            const daily = disclosure("Searches by day",
              node("small", "P95 is the time by which 95% of searches finished. Days without searches are omitted."),
              table("Searches by day", ["Day / UTC", "Searches", "No results", "Passages", "P95 latency"],
                days.map(d => [d.day, d.queries, d.empty, d.hits, d.p95_ms + " ms"])));
            daily.open = !history;
            results.append(daily);
          } else if (!history) results.append(node("p", "No searches in this period.", "local-empty"));
          const rated = days.filter(day => day.rated);
          if (rated.length) results.append(disclosure("Search feedback",
            node("small", "Latest ratings by search date. Unrated searches are excluded."),
            table("Search feedback by day", ["Day / UTC", "Rated", "Helpful", "Missing information", "Not relevant", "Out of date"],
              rated.map(d => [d.day, d.rated, d.helpful, d.incomplete, d.irrelevant, d.outdated]))));
        }
        if (history) display(history, []);
      }

      function display(history, pages) {
        const params = new URLSearchParams({ from: history.from, to: history.to });
        if (pages.length) params.set("before", pages.at(-1));
        const actions = node("div", "", "local-buttons");
        const title = node("h3", "Search records / Page " + (pages.length + 1));
        title.tabIndex = -1;
        const toolbar = node("div", "", "local-history-head");
        toolbar.append(title, actions);
        records.replaceChildren(toolbar);
        if (!history.items.length) records.append(node("p", "No records in this period.", "local-empty"));
        else {
          const rows = history.items.map(r => [new Date(r.at).toISOString().slice(0, 19).replace("T", " "),
            r.actor || r.kind, r.hits, r.elapsed_ms + " ms", r.query || "Unavailable"]);
          const search = input("search", { placeholder: "Filter this page" });
          search.setAttribute("aria-label", "Filter search records on this page");
          const emptyOnly = input("checkbox");
          const counter = node("output"), filters = node("div", "", "local-filter");
          filters.append(search, field("No results only", emptyOnly), counter);
          const entries = table("Search history", ["Time / UTC", "Actor", "Results", "Latency", "Saved phrase"], rows);
          const tableRows = entries.querySelector("tbody").rows;
          const empty = node("p", "No matching records on this page.", "local-empty");
          records.append(filters, entries, empty);
          const refresh = () => {
            const query = search.value.trim().toLowerCase();
            let shown = 0;
            for (const [i, row] of rows.entries()) {
              const match = (!emptyOnly.checked || !row[2]) && row.some(value => String(value).toLowerCase().includes(query));
              tableRows[i].hidden = !match;
              if (match) shown++;
            }
            counter.textContent = shown + " of " + rows.length;
            entries.hidden = !shown;
            empty.hidden = !!shown;
          };
          search.oninput = emptyOnly.onchange = refresh;
          refresh();
          if (history.export_enabled) records.append(node("small", "Export includes the full page you can access, regardless of these filters."));
        }
        const move = next => run(async () => {
          if (next.length) params.set("before", next.at(-1));
          else params.delete("before");
          const response = await get("queries?" + params);
          if (active()) {
            display(response, next);
            setTimeout(() => { if (active()) records.querySelector("h3")?.focus(); }, 0);
          }
        });
        if (pages.length) actions.append(button("Newer records", () => move(pages.slice(0, -1))));
        if (history.next_before) actions.append(button("Older records", () => move([...pages, history.next_before])));
        if (history.export_enabled && history.items.length) actions.append(button("Export page as JSON", () => run(async () => {
          const response = await get("queries/export?" + params);
          if (!active()) return;
          const url = URL.createObjectURL(new Blob([JSON.stringify(response, null, 2)], { type: "application/json" }));
          const link = node("a");
          link.href = url;
          link.download = "search-history-" + history.from + "-page-" + (pages.length + 1) + ".json";
          link.click();
          setTimeout(() => URL.revokeObjectURL(url), 1000);
        })));

      }
    }
  }
  return { open, clear };
}
