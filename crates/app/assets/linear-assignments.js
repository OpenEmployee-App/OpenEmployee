import { linearAssignees } from "./linear-assignees.js";

const catalog = "/connections/linear-assignments";
const uuid = value => typeof value === "string" && !/^0{8}-0{4}-0{4}-0{4}-0{12}$/.test(value) &&
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(value);
const key = /^[A-Z][A-Z0-9]{1,9}$/;
const fields = [["workspace_id", "Workspace ID"], ["reader_id", "Reader user ID"],
  ["team_id", "Linear team ID"], ["team_key", "Team key"]];
const same = (a, b) => a.local_team === b.local_team && fields.every(([name]) => a[name] === b[name]);
const valid = (scope, row) => scope?.local_team === row.local_team &&
  fields.slice(0, 3).every(([name]) => uuid(scope[name])) &&
  new Set([scope.workspace_id, scope.reader_id, scope.team_id]).size === 3 && key.test(scope.team_key);
const path = row => "/connections/" + row.id + "/linear-assignment";

export async function linearAssignments({ api, page, node, button, input, field, run, active, icon, distinguish, focus }) {
  const body = node("section", "", "linear-setup");
  page.append(body);
  let actor, selected;
  const current = () => active() && body.isConnected;
  const action = (text, work, style = "secondary") => button(text, () => run(async () => {
    if (current()) await work();
  }), style);
  function display(...content) {
    if (!current()) return;
    body.replaceChildren(...content);
    const title = body.querySelector("h3");
    if (title) title.tabIndex = -1;
    focus(title);
  }
  const back = () => action("All connections", () => list());
  function unavailable() {
    display(node("h3", "Connection unavailable"),
      node("p", "Your access or the connection changed. Refresh Administration to check again."));
  }

  async function load(query) {
    const result = await api(catalog + query);
    if (!current() || !uuid(result.actor_id) || (actor && result.actor_id !== actor) ||
        !Array.isArray(result.items) || result.items.some(row =>
          !uuid(row.id) || !uuid(row.local_team) || !row.label || !row.team ||
          typeof row.waiting !== "boolean" || typeof row.bound !== "boolean")) throw new Error();
    actor = result.actor_id;
    return result;
  }

  async function list() {
    const rows = new Map();
    let cursor;
    try {
      do {
        const result = await load(cursor ? "?after=" + cursor : "");
        for (const row of result.items) {
          if (rows.has(row.id)) throw new Error();
          rows.set(row.id, row);
        }
        const next = result.next_after;
        if (next !== null && (!uuid(next) || next !== result.items.at(-1)?.id || next <= cursor)) throw new Error();
        cursor = next;
      } while (cursor);
    } catch (error) {
      if ([401,403].includes(error.status)) return unavailable();
      return display(node("h3", "Could not load connections"), action("Try again", list));
    }
    if (!rows.size) return display(node("h3", "No eligible Linear connections"),
      node("p", "Register a Linear connection for one team with read access. Use a new connection for issues already linked by hand."));
    const records = node("ul", "", "local-records");
    let previous;
    const names = new Map(distinguish([...rows.values()].map(row => [row.id, row.label])));
    const search = input("search", {placeholder:"Find a connection or team"});
    search.setAttribute("aria-label", search.placeholder);
    const empty = node("p", "No matching connections.");
    for (const row of [...rows.values()].sort((a,b) => a.label.localeCompare(b.label))) {
      const item = node("li");
      const open = action("", () => choose(row), "local-record");
      if (row.id === selected) previous = open;
      const info = node("span", "", "local-info");
      info.append(node("strong", names.get(row.id)), node("small", row.team));
      const state = node("span", row.waiting ? "Waiting" : row.bound ? "Linked" : "Set up", "local-state");
      if (row.bound && !row.waiting) state.dataset.status = "Enabled";
      open.append(info, state, icon("right"));
      item.append(open);
      records.append(item);
    }
    empty.hidden = true;
    search.oninput = () => {
      for (const row of records.children) {
        row.hidden = !row.querySelector(".local-info").textContent.toLowerCase().includes(search.value.toLowerCase().trim());
      }
      empty.hidden = !records.querySelector("li:not([hidden])");
    };
    display(node("p", "Link each connection to one Linear team for assigned issues."),
      ...(rows.size > 6 ? [search] : []), records, empty);
    if (current() && selected) focus(previous || records.querySelector("button"));
  }

  async function refresh(row) {
    const result = await load("?connection_id=" + row.id);
    const [fresh] = result.items;
    if (result.items.length !== 1 || fresh.id !== row.id || fresh.local_team !== row.local_team ||
        fresh.label !== row.label || fresh.team !== row.team) throw new Error();
    return fresh;
  }

  async function choose(row) {
    selected = row.id;
    try {
      row = await refresh(row);
      if (row.bound) return readback(row);
      if (row.waiting) return display(node("h3", "Linear asked us to wait"),
        node("p", "Try again later. No changes were made."), back());
      edit(row);
    } catch { unavailable(); }
  }

  function details(row, scope) {
    const dl = node("dl");
    for (const [label, value] of [["Connection", row.label], ["OpenEmployee team", row.team],
      ...fields.map(([name, label]) => [label, scope[name]])]) {
      dl.append(node("dt", label), node("dd", value));
    }
    const ids = node("details");
    ids.append(node("summary", "Connection details"), node("p", "Connection ID: " + row.id),
      node("p", "OpenEmployee team ID: " + row.local_team));
    return [dl, ids];
  }

  function edit(row, saved = {}) {
    const editor = node("form", "", "local-form");
    const fieldsByName = {};
    const alert = node("small");
    alert.setAttribute("role", "alert");
    for (const [name, label] of fields) {
      const control = input("text", { required:true, autocomplete:"off", spellcheck:false, value:saved[name] || "",
        placeholder:name === "team_key" ? "OPS" : "Paste ID" });
      fieldsByName[name] = control;
      editor.append(field(label, control));
    }
    const buttons = node("div", "", "local-buttons");
    buttons.append(back(), button("Review setup"));
    editor.append(alert, buttons);
    editor.onsubmit = event => {
      event.preventDefault();
      if (!current() || !editor.isConnected || page.inert) return;
      const scope = { local_team:row.local_team };
      const seen = new Set();
      for (const [name, label] of fields) {
        const control = fieldsByName[name];
        const value = control.value.trim();
        const teamKey = name === "team_key";
        const clean = teamKey ? value.toUpperCase() : value.toLowerCase();
        if (teamKey ? !key.test(clean) : !uuid(clean) || seen.has(clean)) {
          alert.textContent = teamKey ? "Use 2 to 10 letters or numbers, starting with a letter."
            : seen.has(clean) ? "The three Linear IDs must be different." : "Enter a valid " + label + ".";
          control.focus();
          return;
        }
        scope[name] = clean;
        seen.add(clean);
      }
      const controls = node("div", "", "local-buttons");
      controls.append(action("Edit", () => edit(row, scope)), action("Verify and link", () => save(row, scope), ""));
      display(node("h3", "Review setup"), ...details(row, scope),
        node("p", "OpenEmployee will check the reader and team with Linear. Once linked, this connection cannot switch teams."), controls);
      body.querySelector("h3").focus();
    };
    display(node("h3", row.label), node("p", "For " + row.team + ". Ask your Linear workspace owner for these IDs and the team key."), editor);
  }

  async function readback(row, expected) {
    try {
      const scope = await api(path(row));
      if (!current()) return;
      const fresh = await refresh(row);
      if (!fresh.bound || !valid(scope, row)) return unavailable();
      if (expected && !same(expected, scope)) return display(node("h3", "A different setup was saved"),
        node("p", "Review the saved connection before continuing."), back());
      const buttons = node("div", "", "local-buttons");
      buttons.append(back(), action("Find assignee", () => linearAssignees({
        api, page, node, button, input, field, run, current, action, display, distinguish,
        icon, back, refresh, same, uuid, unavailable, row, scope, actor
      }), ""));
      display(node("h3", "Linked to " + scope.team_key), ...details(row, scope), buttons);
    } catch (error) {
      if (!current()) return;
      if ([401,403].includes(error.status)) return unavailable();
      if (error.status === 404 && expected) {
        let fresh;
        try { fresh = await refresh(row); } catch { return unavailable(); }
        if (!fresh.bound && !fresh.waiting) return display(node("h3", "No setup saved"),
          node("p", "Review the details before trying again."), action("Edit setup", () => edit(row, expected)), back());
      }
      display(node("h3", "Setup not confirmed"), node("p", "Check the saved setup before trying again."),
        action("Check saved setup", () => readback(row, expected)), back());
    }
  }

  async function save(row, scope) {
    let fresh;
    try { fresh = await refresh(row); } catch { return unavailable(); }
    if (!current()) return;
    if (fresh.bound) return readback(row, scope);
    if (fresh.waiting) return choose(row);
    try {
      await api(path(row), {method:"POST", body:JSON.stringify(scope)});
    } catch (error) {
      if (!current()) return;
      if ([401,403,404].includes(error.status)) return unavailable();
      if ([400,409,422,429].includes(error.status)) {
        try { fresh = await refresh(row); } catch { return unavailable(); }
        if (fresh.bound) return readback(row, scope);
        if (fresh.waiting) return choose(row);
        return display(node("h3", "Linear could not verify this setup"),
          node("p", "Check the workspace, reader and team with the Linear owner."),
          action("Edit setup", () => edit(row, scope)), back());
      }
    }
    // Recover a lost response by reading the exact saved scope. Never retry a POST here.
    if (current()) return readback(row, scope);
  }

  await list();
}
