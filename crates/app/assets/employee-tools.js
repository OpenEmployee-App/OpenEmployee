import { labelRoster } from "./employee-labels.js";

// This catalogue describes deployed connections. It never invokes an app.
export function employeeTools({api,node,seat,button,icon}) {
  const box = node("details","","employee-tools");
  const summary = node("summary","Connected tools");
  box.append(summary);
  let version = 0, timer, expiry;
  box.ontoggle = () => {
    version++;
    clearTimeout(timer);
    clearTimeout(expiry);
    box.replaceChildren(summary);
    if (!box.open) return;
    const controls = node("div","","tool-filters");
    const input = node("input");
    input.type = "search";
    input.placeholder = "Find an app or action";
    input.setAttribute("aria-label","Search connected tools");
    const refresh = button("Refresh tools",() => load(),"secondary");
    refresh.prepend(icon("rounds"));
    controls.append(input,refresh);
    const status = node("p","","tool-status");
    status.setAttribute("role","status");
    const list = node("ul");
    const more = button("Load more tools",() => load(cursor),"secondary");
    let cursor;
    box.append(controls,status,list,more);
    function entry(tool) {
      const row = node("li","","tool-entry");
      if (tool.expires_at != null) row.dataset.expires = tool.expires_at;
      row.tabIndex = -1;
      const app = tool.provider.replace(/[_-]/g," ").replace(/^./,c => c.toUpperCase());
      const label = node("span","","tool-title");
      const title = node("strong",tool.title);
      title.dir = "auto";
      label.append(title,node("small",app + " · " + (tool.scope === "subtree" ? "Includes subitems" : "One resource")));
      const kind = node("span",tool.effect === "read" ? "Read only" : "Can change data","badge");
      kind.dataset.effect = tool.effect;
      const policy = node("span",tool.review === "required" ? "Approval required" : "Checked at use","tool-policy");
      const details = node("details");
      details.append(node("summary","Details"),node("p","Inputs: " + tool.required_inputs + " required, " +
        tool.optional_inputs + " optional."), node("p",tool.expires_at ?
        "Expires " + new Date(tool.expires_at).toLocaleString() : "No set expiration."),
        node("code",tool.capability),node("small","Binding: " + tool.id));
      row.append(label,kind,policy,details);
      return row;
    }
    // A loaded page can outlive a binding. Hide expired rows locally even
    // if the response arrived late; the broker still checks each use.
    function expire() {
      clearTimeout(expiry);
      if (!box.open || !controls.isConnected) return;
      const now = Date.now();
      let next = Infinity;
      for (const row of list.querySelectorAll("[data-expires]")) {
        const at = Date.parse(row.dataset.expires);
        if (at > now) {
          next = Math.min(next, at);
          continue;
        }
        if (row.contains(document.activeElement)) refresh.focus();
        row.remove();
        status.textContent = "Tools with expired access are hidden. Refresh to check for changes.";
      }
      if (Number.isFinite(next)) expiry = setTimeout(expire, Math.min(next - now, 60_000));
    }
    function load(after, delay = 0) {
      if (after && more.hasAttribute("aria-disabled")) return;
      const token = ++version;
      const current = () => token === version && box.open && controls.isConnected;
      clearTimeout(timer);
      const q = input.value.trim();
      if (!after) {
        clearTimeout(expiry);
        cursor = null;
        more.hidden = true;
        list.replaceChildren();
      }
      if (new TextEncoder().encode(q).length > 128) {
        status.textContent = "Try a shorter search.";
        return;
      }
      more.setAttribute("aria-disabled","true");
      status.textContent = "Checking tools…";
      const params = new URLSearchParams({limit:10});
      if (q) params.set("q",q);
      if (after) params.set("after",after);
      timer = setTimeout(async () => {
        if (!current()) return;
        try {
          const page = await api("/seats/" + seat.id + "/tools?" + params);
          if (!current()) return;
          const entries = page.items.map(entry);
          list.append(...entries);
          cursor = page.next_after;
          status.textContent = list.childElementCount ? "Each request still needs an access check." :
            q ? "No matching tools." : "No live tools are available to this employee.";
          expire();
          if (document.activeElement === more) (entries.find(row => row.isConnected) || refresh).focus();
          more.hidden = !cursor;
          more.removeAttribute("aria-disabled");
        } catch (error) {
          if (!current()) return;
          if (document.activeElement === more) refresh.focus();
          clearTimeout(expiry);
          list.replaceChildren();
          cursor = null;
          more.hidden = true;
          status.textContent = [401,403,404].includes(error.status) ? "Access changed. Refresh the directory." :
            "Could not load connected tools. Try refreshing.";
        }
      },delay);
    }
    input.oninput = () => load(null,180);
    load();
  };
  return box;
}

// Keep review drafts inside one open disclosure. Refreshing the directory
// replaces the employee object, so resume on the newly authorized panel only.
const revisit = new WeakMap();
export function revisitMcp(panel, result) {
  revisit.get(panel)?.(result);
}

// Do not build a replacement selection from partial or ambiguous scopes.
function checkedPage(page, pages) {
  const names = new Map(), tools = new Set(), scopes = new Set();
  const uuid = value => /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(value);
  if (!Array.isArray(page.items) ||
      (page.next_after && (!uuid(page.next_after) || pages.includes(page.next_after)))) return false;
  for (const tool of page.items) {
    const id = tool.connection_id, key = id + "/" + tool.name;
    if (!uuid(id) || !tool.name || !tool.label || (names.has(id) && names.get(id) !== tool.label) ||
        tools.has(key) || !/^[0-9a-f]{64}$/.test(tool.revision) ||
        typeof tool.require_release_signoff !== "boolean" || !tool.bindings?.length) return false;
    names.set(id, tool.label);
    tools.add(key);
    for (const b of tool.bindings) {
      if (!uuid(b.id) || scopes.has(b.id) || !b.capability || !b.resource ||
          ![b.can_enable,b.enabled,b.include_children,b.require_review].every(v => typeof v === "boolean") ||
          (!b.can_enable && !b.enabled) || !Array.isArray(b.restricted_arguments) ||
          (b.expires_at != null && !Number.isFinite(Date.parse(b.expires_at)))) return false;
      scopes.add(b.id);
    }
  }
  const servers = labelRoster(Array.from(names, ([id,name]) => ({id,name})));
  for (const tool of page.items) {
    const server = servers.find(s => s.id === tool.connection_id);
    tool.display = server.label || server.name;
  }
  return true;
}

export function employeeMcp({api, node, seat, button, icon, current, writes, changed, unavailable}) {
  const box = node("details", "", "mcp-tools");
  const summary = node("summary", "MCP tools");
  const status = node("p", "", "notice");
  status.setAttribute("role", "status");
  status.tabIndex = -1;
  const body = node("div");
  box.append(summary, status, body);
  const path = "/seats/" + encodeURIComponent(seat.id) + "/mcp-tools";
  let version = 0, resume;
  const visible = () => box.open && box.isConnected && current();
  const valid = token => visible() && version === token && !writes.has(seat.id);
  function clear(text = "", error = false) {
    body.replaceChildren();
    status.textContent = text;
    status.classList.toggle("error", error);
    return ++version;
  }
  function action(text, run, style = "secondary") {
    const token = version;
    const item = button(text, () => {
      if (valid(token) && item.isConnected && !item.disabled) run();
    }, style);
    return item;
  }
  function refreshButton() {
    const trigger = action("Refresh access", () => load([], {focus:true}));
    trigger.prepend(icon("rounds"));
    return trigger;
  }
  function blocked(text) {
    clear(text, true);
    body.append(refreshButton());
    status.focus();
  }
  async function load(pages, result = {}) {
    if (!visible()) return;
    if (writes.has(seat.id)) { clear("Saving access..."); return; }
    const token = clear("Checking access...");
    if (result.focus) status.focus();
    const after = pages.at(-1);
    try {
      const page = await api(path + (after ? "?after=" + encodeURIComponent(after) : ""));
      if (!valid(token)) return;
      if (!checkedPage(page, pages)) return blocked("Incomplete access list. Refresh before making changes.");
      show(page, pages, result);
    } catch (error) {
      if (!valid(token)) return;
      if ([401,403,404].includes(error.status)) return unavailable();
      blocked(result.lost ? "Save not confirmed. Refresh access to check the current settings."
        : "Could not check MCP tools. Refresh access to try again.");
    }
  }
  revisit.set(box, result => {
    resume = result;
    box.open = true;
    summary.focus();
  });
  box.ontoggle = () => {
    clear();
    const result = resume;
    resume = undefined;
    if (visible()) load(result?.pages || [], result);
  };

  function show(page, pages, result = {}) {
    const selected = page.items.find(t => t.connection_id === result.connection_id && t.name === result.name);
    const enabled = selected?.bindings.filter(b => b.enabled).map(b => b.id);
    const matches = enabled && enabled.length === result.ids?.length && enabled.every(id => result.ids.includes(id));
    // Another editor can replace the selection after our PUT but before
    // this read. Never present the superseded selection as current.
    let note = "";
    if (result.lost) {
      note = matches ? "The save response was lost. The current scope list matches your selection."
        : "Save not confirmed. Check the current scopes before making changes.";
    } else if (result.saved) {
      if (matches) note = "MCP access saved.";
      else if (selected) note = "Access changed again after your save. Review the current scopes.";
      else note = "This tool is no longer on this page. Refresh access to check the current tools.";
    }
    clear(note, Boolean(note && !matches));
    const header = node("div", "", "mcp-head");
    const refresh = refreshButton();
    header.append(node("small", "These tools can change data."), refresh);
    body.append(header);
    const servers = new Map();
    for (const tool of page.items) {
      const {connection_id:id, display:label, name, bindings} = tool;
      if (!servers.has(id)) {
        const group = node("section", "", "mcp-server");
        const heading = node("h4");
        heading.append(node("bdi", label));
        group.append(heading);
        servers.set(id, group);
        body.append(group);
      }
      const enabled = bindings.filter(b => b.enabled).length;
      const restricted = bindings.filter(b => !b.can_enable).length;
      const state = node("span", enabled ? "On" : "Off", "badge");
      const count = node("small", enabled + " of " + bindings.length + " selected");
      if (restricted) {
        state.classList.add("restricted");
        const all = restricted === bindings.length;
        state.textContent = all ? "Removal only" : "Limited";
        if (!all) count.append(node("span", restricted + " removal only"));
      }
      if (!enabled) state.classList.add("off");
      const row = node("div", "", "mcp-row");
      const edit = action(enabled ? "Edit scopes" : "Choose scopes", () => editTool(tool, pages));
      edit.setAttribute("aria-label", edit.textContent + " for " + name + " on " + label);
      row.append(node("code", name), state, count, edit);
      servers.get(id).append(row);
    }
    if (!servers.size) body.append(node("p", pages.length || page.next_after
      ? "No available tools on this page." : "No approved MCP tools for this employee."));
    const pager = node("div", "", "mcp-actions");
    if (pages.length) pager.append(action("Previous servers", () => load(pages.slice(0,-1), {focus:true})));
    if (page.next_after) pager.append(action("Next servers", () => load([...pages,page.next_after], {focus:true})));
    if (pager.childElementCount) body.append(pager);
    if (result.focus) (note ? status : refresh).focus();
  }

  function scopeInfo(binding, tool) {
    const info = node("span", "", "mcp-scope-info");
    const resource = node("strong", binding.resource);
    const detail = [binding.capability, binding.include_children ? "Includes subitems" : "Exact item"];
    if (binding.require_review) detail.push("Approval required");
    if (!binding.can_enable) detail.push("Removal only");
    info.append(resource, node("small", detail.join(" · ")));
    if (binding.restricted_arguments.length) {
      info.append(node("small", "Restricted inputs: " + binding.restricted_arguments.join(", ")));
    }
    if (binding.expires_at) {
      info.append(node("small", "Expires " + new Date(binding.expires_at).toLocaleString(undefined,
        {dateStyle:"medium",timeStyle:"long"})));
    }
    if (tool.bindings.some(b => b !== binding && b.resource === binding.resource)) {
      info.append(node("small", "Scope " + binding.id));
    }
    return info;
  }

  function editor(tool, title) {
    clear();
    const heading = node("h4", title);
    heading.tabIndex = -1;
    const where = node("div", "", "mcp-context");
    where.append(node("bdi", seat.label || seat.name), " / ", node("bdi", tool.display),
      " / ", node("code", tool.name));
    body.append(heading, where);
    if (tool.bindings.some(b => !b.can_enable)) {
      body.append(node("p", "You can keep or remove scopes marked “Removal only”. Current rules prevent adding them back after saving.", "mcp-restriction"));
    }
    heading.focus();
  }
  function editTool(tool, pages, ids = tool.bindings.filter(b => b.enabled).map(b => b.id)) {
    editor(tool, "Choose access");
    const group = node("fieldset", "", "mcp-scopes");
    group.append(node("legend", "Approved scopes", "visually-hidden"));
    const controls = new Map();
    const choices = () => tool.bindings.filter(b => controls.get(b).checked);
    const next = action("Review changes", () => review(tool, pages, choices()), "");
    const undo = node("small", "Cancel to discard unsaved removals.", "mcp-discard");
    const update = () => {
      next.disabled = !tool.bindings.some(b => controls.get(b).checked !== b.enabled);
      undo.hidden = !tool.bindings.some(b => !b.can_enable && !controls.get(b).checked);
    };
    for (const binding of tool.bindings) {
      const label = node("label"), input = node("input");
      input.type = "checkbox";
      input.autocomplete = "off";
      input.checked = ids.includes(binding.id);
      input.disabled = !binding.can_enable && !input.checked;
      input.onchange = () => {
        const focused = input === document.activeElement;
        input.disabled = !binding.can_enable && !input.checked;
        update();
        // A disabled checkbox drops keyboard focus back to the document.
        if (focused && input.disabled) {
          const following = Array.from(controls.values()).slice(tool.bindings.indexOf(binding) + 1);
          (following.find(control => !control.disabled) || next).focus();
        }
      };
      label.append(input, scopeInfo(binding, tool));
      controls.set(binding, input);
      group.append(label);
    }
    const buttons = node("div", "", "mcp-actions");
    buttons.append(next, action("Cancel", () => load(pages, {focus:true})));
    if (tool.bindings.some(b => b.enabled)) {
      buttons.append(action("Turn off tool", () => review(tool, pages, []), "quiet"));
    }
    body.append(group, undo, buttons);
    update();
  }

  function review(tool, pages, choices) {
    const ids = choices.map(b => b.id);
    const expanding = choices.some(b => !b.enabled);
    if (choices.some(b => !b.enabled && !b.can_enable)) {
      return blocked("Access changed. Refresh the approved scopes.");
    }
    editor(tool, choices.length ? "Review access" : "Turn off this tool?");
    const group = node("div", "", "mcp-scopes");
    for (const binding of tool.bindings) {
      const selected = ids.includes(binding.id);
      if (!selected && !binding.enabled) continue;
      const mode = !selected ? "Remove" : binding.enabled ? "Keep" : "Add";
      const row = node("div");
      row.append(node("span",mode,"badge " + mode.toLowerCase()), scopeInfo(binding, tool));
      group.append(row);
    }
    body.append(group);
    if (expanding && tool.require_release_signoff) {
      body.append(node("p","Adding access pauses this employee. An owner must resume work after release approval.","mcp-warning"));
    }
    const buttons = node("div", "", "mcp-actions");
    const confirm = action(choices.length ? "Save access" : "Confirm turn off", async () => {
      if (choices.some(b => !b.enabled && b.expires_at && Date.parse(b.expires_at) <= Date.now())) {
        return blocked("A selected scope expired. Refresh the approved scopes.");
      }
      clear("Saving access...");
      status.focus();
      const result = {pages, connection_id:tool.connection_id, name:tool.name, ids, focus:true};
      writes.set(seat.id, result);
      try {
        await api(path, {method:"PUT", body:JSON.stringify({
          connection_id:tool.connection_id, name:tool.name,
          expected_revision:tool.revision, enabled_bindings:ids
        })});
        result.saved = true;
      } catch (error) {
        if (writes.get(seat.id) !== result) return;
        if ([401,403,404,409,422].includes(error.status)) {
          writes.delete(seat.id);
          if ([401,403,404].includes(error.status)) return unavailable();
          if (visible()) blocked(error.status === 409
            ? "Access changed or work is in progress. Refresh before reviewing again."
            : "This selection is unavailable. Refresh the approved scopes.");
          return;
        }
        result.lost = true;
      }
      if (writes.get(seat.id) === result) await changed(result, visible());
    }, "");
    buttons.append(confirm, action("Back", () => editTool(tool, pages, ids)),
      action("Cancel", () => load(pages, {focus:true})));
    body.append(buttons);
  }
  return box;
}
