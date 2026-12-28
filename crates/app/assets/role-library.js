// The library only fills the editor. Publication and employee setup remain
// separate actions, each checked by the service.
export function roleLibrary({byId, node, api, permission, choose, teach}) {
  const open = byId("role-browse"), dialog = byId("role-library");
  const title = node("h2", "Starting roles");
  title.id = "library-heading";
  const close = button("Close", () => dialog.close(), "quiet");
  const top = node("div", "", "library-top");
  top.append(title, close);
  const browse = node("div", "", "library-list"), preview = node("div", "", "library-preview");
  const search = node("input"), status = node("p"), results = node("ul");
  Object.assign(search, {type:"search", placeholder:"Search by role or duty", autocomplete:"off"});
  search.setAttribute("aria-label", "Search by role or duty");
  status.setAttribute("role", "status");
  results.setAttribute("aria-label", "Matching roles");
  const retry = button("Try again", load, "secondary");
  browse.append(search, status, results, retry);
  dialog.append(top, browse, preview);
  let rows = [], request = 0;

  function button(text, action, style) {
    const control = node("button", text, style);
    control.type = "button";
    control.onclick = action;
    return control;
  }

  function filter() {
    const terms = search.value.trim().toLocaleLowerCase().split(/\s+/);
    results.replaceChildren();
    for (const row of rows) {
      const {pack} = row;
      if (!terms.every(term => row.text.includes(term))) continue;
      const item = node("li"), link = button("", () => inspect(row, link), "secondary");
      link.setAttribute("aria-label", pack.title);
      link.append(node("strong", pack.title), node("span", pack.mission.split(/(?<=\.)\s/)[0]));
      item.append(link);
      results.append(item);
    }
    const count = results.childElementCount;
    status.textContent = !rows.length ? "No starting roles are available. You can still import a role pack."
      : count ? count + (count === 1 ? " role" : " roles")
      : "No roles found. Try another duty or start a new interview.";
    results.scrollTop = 0;
  }

  function inspect({pack, practice_count}, link) {
    const back = button("Back to roles", () => {
      preview.hidden = true;
      browse.hidden = false;
      link.focus();
    }, "quiet");
    const heading = node("h3", pack.title);
    heading.tabIndex = -1;
    const duties = node("ul"), tools = node("details");
    for (const duty of pack.duties) duties.append(node("li", duty.description));
    tools.append(node("summary", "Requested tools (" + pack.capabilities.length + ")"),
      node("p", pack.capabilities.join(", ")));
    const about = node("div", "", "library-about");
    about.append(heading, node("p", pack.mission), node("h4", "Responsibilities"), duties, tools,
      node("small", practice_count + (practice_count === 1 ? " practice example" : " practice examples") + " for this version."));
    const footer = node("div", "", "library-actions");
    const interview = button("Start interview", () => {
      dialog.close();
      teach(pack);
    }, "secondary");
    const actions = () => {
      const launch = byId("interview-start");
      footer.replaceChildren();
      if (!launch.hidden && !launch.disabled) footer.append(interview);
      footer.append(use);
    };
    const use = button("Use this role", () => {
      if (byId("manifest").value.trim()) {
        const confirm = button("Replace draft", apply);
        const keep = button("Keep draft", () => { actions(); use.focus(); }, "secondary");
        const warning = node("p", "Replace your current draft? Unsaved changes will be lost.");
        warning.id = "library-replace";
        confirm.setAttribute("aria-describedby", warning.id);
        keep.setAttribute("aria-describedby", warning.id);
        footer.replaceChildren(warning, keep, confirm);
        keep.focus();
      } else apply();
    });
    function apply() {
      dialog.close();
      choose(pack);
    }
    actions();
    preview.replaceChildren(back, about, footer);
    browse.hidden = true;
    preview.hidden = false;
    heading.focus();
    dialog.scrollTop = 0;
  }

  async function load() {
    const ticket = ++request;
    rows = [];
    retry.hidden = preview.hidden = true;
    browse.hidden = false;
    search.value = "";
    search.readOnly = true;
    results.replaceChildren();
    status.textContent = "Loading roles...";
    search.focus();
    try {
      const data = await api("/role-templates");
      if (ticket !== request || !dialog.open) return;
      rows = data.items.map(item => {
        const {pack} = item;
        const text = [pack.title, pack.mission, ...pack.duties.map(d => d.description), ...pack.capabilities];
        return {...item, text:text.join(" ").toLocaleLowerCase()};
      }).sort((a,b) => a.pack.title.localeCompare(b.pack.title));
      permission(data.can_publish);
      search.readOnly = false;
      filter();
    } catch {
      if (ticket !== request || !dialog.open) return;
      status.textContent = "Could not load roles. Your draft is unchanged.";
      retry.hidden = false;
      if (document.activeElement === search) retry.focus();
    }
  }

  function clear() {
    request++;
    if (dialog.open) dialog.close();
    rows = [];
    search.value = status.textContent = "";
    results.replaceChildren();
    preview.replaceChildren();
  }
  search.oninput = filter;
  open.onclick = () => { dialog.showModal(); load(); };
  dialog.onclose = () => { if (!dialog.open) clear(); };
  return {clear};
}
