export function searchProviders({ api, byId, node }) {
  const root = byId("web-search"), tools = root.closest("[data-space=tools]");
  const visible = () => !root.hidden && !root.parentElement.hidden && !tools.hidden;
  const path = "/connections/search";
  const post = (suffix, body) => api(path + suffix, { method:"POST", body:JSON.stringify(body) });
  const providerName = provider => provider === "brave.search" ? "Brave Search" : "SearXNG";
  const teamName = row => row.team_needs_id ? row.team + " / " + (row.team_id || row.plan.team_id) : row.team || "Company";
  let version = 0;
  function wipe() {
    for (const field of root.querySelectorAll("input[type=password]")) field.value = "";
  }
  function clear() {
    version++;
    wipe();
    root.hidden = true;
    root.replaceChildren();
  }
  function activate() {
    if (!visible()) return wipe();
    if (!root.childElementCount) list(false);
  }
  const observer = new MutationObserver(activate);
  for (const el of [root.parentElement,tools]) observer.observe(el, {attributes:true,attributeFilter:["hidden"]});
  window.addEventListener("pagehide", wipe);
  const button = (text, run, style = "secondary") =>
    Object.assign(node("button", text, style), {type:"button", onclick:run});
  function focus(control) {
    if (visible() && control.isConnected) control.focus();
  }
  function view(title, move = true) {
    wipe();
    const ticket = ++version;
    const header = node("div", "", "tool-heading"), heading = node("h2", title);
    heading.tabIndex = -1;
    header.append(heading);
    const body = node("div", "", "search-settings");
    const notice = node("p", "", "notice");
    notice.tabIndex = -1;
    notice.setAttribute("role", "status");
    root.replaceChildren(header, notice, body);
    if (move) focus(heading);
    function say(text, failed = false) {
      notice.textContent = text;
      notice.classList.toggle("error", failed);
      if (failed) focus(notice);
    }
    return {header, body, say, active:() => ticket === version};
  }

  function facts(pairs) {
    const dl = node("dl");
    for (const [k,v] of pairs) dl.append(node("dt",k), node("dd", String(v)));
    return dl;
  }
  function actions(...controls) {
    const row = node("div", "", "search-actions");
    row.append(...controls);
    return row;
  }
  function failure(current, retry) {
    current.say("Could not load the current settings. Check your administrator access and try again.", true);
    current.body.replaceChildren(button("Try again",retry));
  }
  const state = row => !row.enabled ? "Revoked" : !row.valid ? "Needs review"
    : !row.bindings ? "No team access" : !row.workers ? "Ready to assign" : "Assigned";
  function list(move = true) {
    const current = view("Web search", move);
    current.body.className = "search-list";
    const rows = node("div", "", "search-providers");
    current.body.append(rows);
    const add = button("Add provider", () => configure(), "");
    const more = button("Load more", () => load(more.dataset.after));
    current.header.append(button("Refresh", () => list(), "quiet"),add);
    async function load(after) {
      more.disabled = true;
      try {
        const data = await api(path + (after ? "?after=" + after : ""));
        if (!current.active()) return;
        let first;
        for (const row of data.items) {
          const entry = button("", () => details(row.id), "search-row");
          const name = node("div");
          name.append(node("strong",row.label),node("small",providerName(row.provider)));
          const scope = node("div",teamName(row));
          scope.append(node("small",row.enabled && row.valid ? row.workers + (row.workers === 1 ? " employee" : " employees") : ""));
          entry.append(name,scope,node("span",state(row),"badge" + (row.enabled ? "" : " revoked")));
          rows.append(entry);
          first ||= entry;
        }
        if (!rows.childElementCount) {
          const empty = node("div", "", "tool-empty");
          empty.append(node("h3","No search providers"), node("p","Choose SearXNG or Brave Search for a team. A reviewer approves each query."));
          current.body.replaceChildren(empty);
        }
        more.remove();
        if (data.next_after) {
          more.dataset.after = data.next_after;
          more.disabled = false;
          current.body.append(more);
        }
        if (after && first) focus(first);
      } catch {
        if (current.active()) failure(current, () => list());
      }
    }
    load();
  }

  async function details(id, saved = false) {
    const current = view("Search provider");
    current.header.append(button("All providers", () => list(), "quiet"));
    async function revoke() {
      if (!current.active()) return;
      current.body.inert = true;
      try {
        await api("/access/connection/" + id + "/revoke", {method:"POST"});
      } catch {
        // The response may have been lost. Read back before offering a retry.
      }
      if (current.active()) details(id);
    }
    try {
      const row = await api(path + "?connection_id=" + id);
      if (!current.active()) return;
      if (saved && row.enabled && row.valid && row.bindings) current.say("Provider saved. Select it when setting up an AI employee.");
      current.body.append(node("h3",row.label), facts([
        ["Provider",providerName(row.provider)],["Destination",row.origin || "Unavailable"],
        ["Team",teamName(row)],["Status",state(row)],
        ["AI employees", row.enabled && row.valid ? row.workers : "Unavailable"],
        ["Query approval","Always required"],["Connection ID",row.id]
      ]));
      if (!row.enabled) {
        current.body.append(node("p","This provider can no longer receive queries."));
        return;
      }
      current.body.append(node("p",row.valid
        ? "Only AI employees with search access on this connection can propose a query. Each query goes to this provider only."
        : "This connection no longer meets the search requirements. Review its configuration before use."));
      const ask = button("Revoke access", () => {
        const accept = button("Revoke provider",revoke,"");
        const cancel = button("Cancel", () => { confirm.replaceWith(ask); focus(ask); });
        const confirm = node("div");
        confirm.append(node("p","Stop this provider for all linked employees? Saved results will remain."), actions(cancel,accept));
        ask.replaceWith(confirm);
        focus(cancel);
      });
      current.body.append(ask);
    } catch {
      if (current.active()) failure(current, () => details(id));
    }
  }

  function field(text, control, hint) {
    const label = node("label",text);
    label.append(control);
    if (hint) label.append(node("small",hint));
    return label;
  }
  async function configure(previous) {
    const current = view("Add a search provider");
    const form = node("form","","search-settings");
    const label = Object.assign(node("input"),{required:true,maxLength:160,placeholder:"Research desk",value:previous?.label || ""});
    const team = Object.assign(node("select"),{required:true});
    const provider = Object.assign(node("select"),{required:true});
    const base = Object.assign(node("input"),{type:"url",required:true,autocomplete:"off",spellcheck:false,
      maxLength:2048,placeholder:"https://search.example.org",value:previous?.search.endpoint || ""});
    const explain = node("p");
    explain.setAttribute("role","status");
    const endpoint = field("SearXNG base URL",base,"Use your own service or the approved private instance. Omit /search.");
    const next = Object.assign(node("button","Review provider"),{type:"submit"});
    function select() {
      const managed = provider.value === "brave_search";
      endpoint.hidden = base.disabled = managed;
      explain.textContent = managed ? "Brave receives each approved query. Enter the subscription key after review."
        : "SearXNG can forward queries to its configured search engines.";
    }
    try {
      const [teams, settings] = await Promise.all([api("/teams"),api(path)]);
      if (!current.active()) return;
      if (!teams.items.length) {
        current.body.append(node("p","Create a team before adding a search provider."),button("All providers",() => list()));
        return;
      }
      team.add(new Option("Choose a team",""));
      for (const row of teams.items) {
        const duplicate = teams.items.some(other => row.id !== other.id && row.label === other.label);
        team.add(new Option(row.label + (duplicate ? " / " + row.id : ""),row.id));
      }
      team.value = previous?.team_id || "";
      provider.add(new Option("SearXNG - private or existing instance","searxng"));
      const brave = new Option("Brave Search - managed","brave_search");
      brave.disabled = !settings.credential_key;
      provider.add(brave);
      if (previous && (!brave.disabled || previous.search.provider === "searxng")) provider.value = previous.search.provider;
      provider.onchange = select;
      select();
      form.append(field("Name",label),field("Team",team),field("Provider",provider),endpoint,explain);
      if (brave.disabled) form.append(node("small","Configure the installation credential key to enable Brave Search."));
      form.append(actions(button("Cancel",() => list()),next));
      current.body.replaceChildren(form);
      focus(label);
    } catch {
      if (current.active()) failure(current, () => configure(previous));
      return;
    }
    form.onsubmit = async event => {
      event.preventDefault();
      if (form.inert || !current.active()) return;
      form.inert = true;
      const plan = {id:previous?.id || crypto.randomUUID(),label:label.value.trim(),team_id:team.value,
        search:provider.value === "brave_search" ? {provider:provider.value} :
          {provider:provider.value,endpoint:base.value.trim()}};
      try {
        const saved = await post("/preview",plan);
        if (!current.active()) return;
        const reviewed = saved.review?.plan;
        if (!saved.digest || reviewed?.id !== plan.id || reviewed.team_id !== plan.team_id ||
            reviewed.label !== plan.label || reviewed.search.provider !== plan.search.provider ||
            reviewed.search.endpoint !== plan.search.endpoint || !saved.review.require_review) {
          throw new Error();
        }
        review(saved.review, saved.digest);
      } catch {
        if (current.active()) current.say("Check the team, name and approved base address. Use HTTPS or a loopback address without a query or credentials.",true);
      } finally {
        form.inert = false;
      }
    };
  }

  function review(info, digest) {
    const current = view("Review search provider"), plan = info.plan;
    const managed = plan.search.provider === "brave_search";
    const form = node("form","","search-settings");
    form.append(facts([["Name",plan.label],["Team",teamName(info)],["Provider",providerName(info.provider)],
      ["Destination",info.endpoint],["Query approval","Every query"]]),
      node("p","Saving allows this team to select the provider during employee setup. No queries are sent now."));
    const key = Object.assign(node("input"),{type:"password",autocomplete:"off",required:true,maxLength:4096,spellcheck:false});
    if (managed) form.append(field("Brave subscription key",key,"Stored encrypted for this connection."));
    const back = button("Back",() => configure(plan));
    const save = Object.assign(node("button","Save provider"),{type:"submit"});
    form.append(actions(back,save));
    current.body.append(form);
    focus(managed ? key : back);
    form.onsubmit = async event => {
      event.preventDefault();
      if (form.inert || !current.active()) return;
      form.inert = true;
      const body = {plan,digest,credential:managed ? key.value : undefined};
      key.value = "";
      try {
        const result = await post("", body);
        if (!current.active()) return;
        if (result.id !== plan.id || result.digest !== digest) throw new Error();
        details(plan.id, true);
      } catch (error) {
        if (!current.active()) return;
        if (error.status === 422) {
          form.inert = false;
          current.say("Check the subscription key and installation settings, then try again.",true);
          return;
        }
        recovery(plan, digest);
      } finally {
        body.credential = undefined;
      }
    };
  }

  function recovery(plan, digest) {
    const current = view("Check provider setup");
    const check = button("Check saved provider", async () => {
      check.disabled = true;
      try {
        const row = await api(path + "?connection_id=" + plan.id);
        if (!current.active()) return;
        if (row.id === plan.id && row.digest === digest && row.enabled && row.valid &&
            row.team_id === plan.team_id && row.label === plan.label && row.bindings > 0) {
          await details(plan.id, true);
          return;
        }
        current.say("The saved provider does not match this review. Inspect the connection before continuing.",true);
      } catch (error) {
        if (!current.active()) return;
        if (error.status === 404) {
          current.say("No saved provider found. Review these details before saving again.");
          current.body.replaceChildren(button("Review setup", () => configure(plan)));
          focus(current.body.firstChild);
          return;
        }
        current.say("Could not confirm the saved provider. Check your connection and try again.",true);
      } finally { check.disabled = false; }
    },"");
    current.body.append(node("p","The save response was interrupted. Check for the connection before making another change."),
      facts([["Name",plan.label],["Connection ID",plan.id]]),
      actions(button("All providers", () => list()), check));
    focus(check);
  }

  return { clear, connect() { root.hidden = false; activate(); } };
}
