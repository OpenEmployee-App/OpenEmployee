import { issueTextProblem } from "./issue-publication.js";
import { roleLibrary } from "./role-library.js";

const controlLabel = type => type === "date" ? "Date" : type === "count" ? "Whole number" : type === "single_choice" ? "Choose one" : "Text";
const githubCreate = "tracker.issue.create";
const linearCreate = "tracker.linear.issue.create";
const dcCreate = "tracker.jira.data_center.issue.create";
const jiraCreate = "tracker.jira.cloud.issue.create";

function issueRule({byId, node, draft}) {
  const panel = node("fieldset", "", "role-issues");
  const mode = node("select"), title = node("input"), body = node("textarea");
  const linearMode = node("select"), jiraMode = node("select"), dcMode = node("select");
  const fields = node("div", "", "role-issue-text");
  const chat = node("div", "", "role-issue-chat");
  const slack = node("input"), teams = node("input");
  slack.type = teams.type = "checkbox";
  chat.setAttribute("role", "group");
  const sources = node("span");
  chat.append(sources, labeled("Slack requests", slack), labeled("Teams requests", teams));
  const status = node("p"), error = node("p", "", "error");
  error.setAttribute("role", "alert");
  status.id = "role-issue-guidance";
  mode.setAttribute("aria-describedby", status.id);
  linearMode.setAttribute("aria-describedby", status.id);
  dcMode.setAttribute("aria-describedby", status.id);
  jiraMode.setAttribute("aria-describedby", status.id);
  let writing = false;
  function labeled(text, input) {
    const label = node("label", text);
    label.append(input);
    return label;
  }
  mode.append(new Option("Off", "off"), new Option("Only for tasks I choose", "selective"),
    new Option("For each direct assignment", "all_tasks"),
    new Option("Direct and queue assignments", "direct_and_queue"));
  const publishers = [
    {select:linearMode, name:"Linear", key:"linear_chat", tasks:"linear_tasks", tool:linearCreate},
    {select:jiraMode, name:"Jira Cloud", key:"jira_cloud_chat", tasks:"jira_cloud_tasks", tool:jiraCreate},
    {select:dcMode, name:"Jira Data Center", key:"jira_data_center_chat", tasks:"jira_data_center_tasks", tool:dcCreate},
  ];
  const selectedPublisher = () => publishers.find(({select, key, tasks}) =>
    [key, tasks, "direct_and_queue"].includes(select.value));
  for (const {select, key, tasks} of publishers) select.append(new Option("Off", "off"),
    new Option("Only for tasks I choose", "selective"), new Option("Selected chat requests", key),
    new Option("For each direct assignment", tasks), new Option("Direct and queue assignments", "direct_and_queue"));
  for (const input of [title, body]) {
    input.dir = "auto";
    input.autocomplete = "off";
  }
  body.rows = 3;
  fields.append(labeled("Public issue title", title), labeled("Public description", body), error);
  panel.append(node("legend", "Issue drafts", "visually-hidden"), labeled("GitHub issues", mode),
    labeled("Linear issues", linearMode), labeled("Jira Cloud issues", jiraMode),
    labeled("Jira Data Center issues", dcMode), status, chat, fields);
  const options = node("details", "", "role-issue-options");
  const summary = node("summary", "Issue drafts");
  options.append(summary, panel);
  byId("role").prepend(options);

  function display() {
    const selected = selectedPublisher();
    const chatOnly = selected && selected.select.value === selected.key;
    const routed = (selected?.select || mode).value === "direct_and_queue";
    const github = mode.value === "all_tasks" || mode.value === "direct_and_queue";
    const automatic = github || !!selected;
    // Exactly one provider can prepare a draft. Manual publication remains independent.
    for (const item of mode.options) {
      item.disabled = !!selected && ["all_tasks", "direct_and_queue"].includes(item.value);
    }
    for (const {select, key, tasks} of publishers) {
      for (const option of select.options) {
        option.disabled = (github || (!!selected && selected.key !== key))
          && [key, tasks, "direct_and_queue"].includes(option.value);
      }
    }
    const channels = [slack.checked && "Slack", teams.checked && "Teams"].filter(Boolean);
    const manual = [mode.value === "selective" && "GitHub", linearMode.value === "selective" && "Linear",
      jiraMode.value === "selective" && "Jira Cloud",
      dcMode.value === "selective" && "Jira Data Center"].filter(Boolean);
    const selectedSources = [!chatOnly && "direct", routed && "queue", ...channels].filter(Boolean);
    summary.textContent = selected ? selected.name + " issues: " + (selectedSources.join(", ") || "choose a channel")
      : github && channels.length
      ? "GitHub issues: " + ["direct", routed && "queue", ...channels].filter(Boolean).join(", ")
      : routed ? "GitHub issues: direct and queue"
      : github ? "GitHub issues: direct only"
      : manual.length ? manual.join(", ") + " issues: selected tasks" : "Issue drafts";
    sources.textContent = chatOnly ? "Include" : "Also include";
    chat.setAttribute("aria-label", (chatOnly ? "Prepare " : "Also prepare ") + (selected?.name || "GitHub") + " drafts for");
    chat.hidden = fields.hidden = !automatic;
    slack.disabled = teams.disabled = !automatic;
    title.disabled = body.disabled = !automatic;
    title.required = body.required = automatic;
    status.textContent = selected
      ? (chatOnly ? "Choose one or both channels. " : "") +
        "A team owner, reviewer or company admin must approve each " + selected.name + " draft" +
        (selected.select === linearMode ? "." : " in Work Desk.") + " Task details stay private."
      : github ? "A team owner, reviewer or company admin must approve each draft. Use one repository and posting account."
      : manual.length ? "A reviewer chooses the task and writes the issue. Posting requires a separate grant and approval."
      : "Choose a tracker to prepare issues for review.";
    slack.setCustomValidity(chatOnly && !channels.length ? "Choose Slack or Teams." : "");
    const validate = (text, limit) => !automatic || !text ? "" :
      text.trim() ? issueTextProblem(text.trim(), limit) : "Enter public text.";
    const titleProblem = validate(title.value, 200);
    const bodyProblem = validate(body.value, 2048) || (selected && selected.select !== linearMode
      && body.value.trim().split("\n").length > 64 ? "Use at most 64 lines for Jira." : "");
    title.setCustomValidity(titleProblem);
    body.setCustomValidity(bodyProblem);
    error.textContent = titleProblem ? "Title: " + titleProblem : bodyProblem ? "Description: " + bodyProblem : "";
  }

  function load(role) {
    if (writing) return;
    options.hidden = panel.disabled = !Array.isArray(role?.capabilities) || !Array.isArray(role.duties);
    const rule = role?.issue_publication;
    mode.value = rule?.mode === "all_tasks" ? (rule.include_routed === true ? "direct_and_queue" : "all_tasks")
      : !panel.disabled && role.capabilities.includes(githubCreate) ? "selective" : "off";
    for (const {select, key, tool, tasks} of publishers) select.value = rule?.mode === key ? key
      : rule?.mode === tasks ? (rule.include_routed === true ? "direct_and_queue" : tasks)
      : !panel.disabled && role.capabilities.includes(tool) ? "selective" : "off";
    options.open = dcMode.value !== "off" || mode.value !== "off" || linearMode.value !== "off" || jiraMode.value !== "off";
    title.value = rule?.public_title ?? "";
    body.value = rule?.public_body ?? "";
    slack.checked = rule?.include_slack === true;
    teams.checked = rule?.include_teams === true;
    display();
  }

  function write() {
    if (panel.disabled) return;
    const pack = JSON.parse(draft.value);
    for (const [control, tool] of [[mode, githubCreate], [linearMode, linearCreate], [jiraMode, jiraCreate], [dcMode, dcCreate]]) {
      if (control.value === "off") pack.capabilities = pack.capabilities.filter(item => item !== tool);
      else if (!pack.capabilities.includes(tool)) pack.capabilities.push(tool);
    }
    const selected = selectedPublisher();
    const routed = (selected?.select || mode).value === "direct_and_queue";
    if (selected || mode.value === "all_tasks" || mode.value === "direct_and_queue") pack.issue_publication = {
      mode:selected ? (routed ? selected.tasks : selected.select.value) : "all_tasks",
      public_title:title.value.trim(), public_body:body.value.trim(),
      ...(routed ? { include_routed:true } : {}),
      ...(slack.checked ? { include_slack:true } : {}),
      ...(teams.checked ? { include_teams:true } : {})
    };
    else {
      slack.checked = teams.checked = false;
      title.value = body.value = "";
      delete pack.issue_publication;
    }
    display();
    // Notify the existing editor and invalidate the old publication result
    // without moving the cursor in the public text fields.
    writing = true;
    try {
      draft.value = JSON.stringify(pack, null, 2);
      draft.dispatchEvent(new Event("input"));
    } finally { writing = false; }
  }
  mode.onchange = linearMode.onchange = jiraMode.onchange = dcMode.onchange = write;
  slack.onchange = teams.onchange = write;
  title.oninput = body.oninput = write;
  return load;
}

export function roleStudio({ byId, node, api, teach }) {
  const draft = byId("manifest"), packFile = byId("role-file"), example = byId("guide-file");
  const duty = byId("guide-duty"), capability = byId("guide-capability");
  const controls = byId("guide-controls"), record = byId("record-guide"), status = byId("guide-notice");
  const issues = issueRule({byId, node, draft});
  const overview = byId("role-summary"), notice = byId("role-import-status");
  const form = byId("role"), raw = byId("role-definition"), guide = byId("teach-browser");
  let chosen, revision = 0;
  const access = byId("role-permission"), publish = byId("publish");
  let allowed = null, check = 0, checking = false;
  const hasDraft = () => !form.hidden && !overview.hidden;
  const library = roleLibrary({byId, node, api, permission, teach, choose(pack) {
    byId("role-editor").open = true;
    packFile.value = "";
    raw.open = false;
    draft.value = JSON.stringify(pack, null, 2);
    draft.dispatchEvent(new Event("input"));
    overview.tabIndex = -1;
    overview.focus();
    overview.scrollIntoView({block:"start"});
  }});

  function permission(value) {
    check++;
    checking = false;
    allowed = value === true;
    updateAccess();
  }

  function updateAccess() {
    publish.hidden = !hasDraft() || !allowed;
    access.hidden = !hasDraft() || allowed === true;
    if (access.hidden) { access.replaceChildren(); return; }
    if (allowed === null) {
      if (!checking) checkAccess();
      return;
    }
    access.textContent = "You can review this draft. A role publisher can make it available to your team.";
  }

  async function checkAccess() {
    const ticket = ++check;
    checking = true;
    access.textContent = "Checking publication access...";
    try {
      const data = await api("/role-templates");
      if (ticket === check) permission(data.can_publish);
    } catch {
      if (ticket !== check) return;
      checking = false;
      const retry = node("button", "Check again", "quiet");
      retry.type = "button";
      retry.onclick = checkAccess;
      access.replaceChildren("Could not check publication access. ", retry);
    }
  }

  function review(role) {
    const visible = role && typeof role.title === "string" && role.title.trim() &&
      typeof role.mission === "string" && role.mission.trim() &&
      Array.isArray(role.duties) && role.duties.length > 0 &&
      role.duties.every(d => typeof d?.description === "string") &&
      Array.isArray(role.capabilities) && role.capabilities.every(c => typeof c === "string");
    overview.hidden = !visible;
    updateAccess();
    if (!visible) { overview.replaceChildren(); return; }
    const title = node("h3", role.title), mission = node("p", role.mission);
    title.dir = mission.dir = "auto";
    const parts = node("div", "", "role-sections");
    function section(label, rows) {
      const detail = node("details");
      detail.open = !!overview.querySelector('[data-section="' + label + '"][open]');
      detail.dataset.section = label;
      const summary = node("summary", label);
      summary.append(node("span", String(rows.length), "role-count"));
      const list = node("ul");
      for (const text of rows) {
        const item = node("li", text);
        item.dir = "auto";
        list.append(item);
      }
      detail.append(summary, list);
      parts.append(detail);
    }
    section("Duties", role.duties.map(d => d.description));
    section("Requested tools", role.capabilities);
    if (Array.isArray(role.browser_guides) && role.browser_guides.length) {
      section("Portal guides",role.browser_guides.map(item =>
        item.capability + " / " + item.field + " (" + controlLabel(item.control).toLowerCase() + "): " +
        item.submit_labels.join(" or ")));
    }
    overview.replaceChildren(title, mission, parts);
  }

  function resetControls() {
    revision++;
    record.disabled = true;
    chosen = null;
    controls.replaceChildren();
    example.value = "";
    status.textContent = "";
  }

  function clear() {
    library.clear();
    check++;
    checking = false;
    allowed = null;
    byId("role-editor").open = false;
    resetControls();
    issues(null);
    review(null);
    form.hidden = raw.open = false;
    byId("publish").removeAttribute("aria-disabled");
    guide.hidden = true;
    notice.replaceChildren();
    packFile.value = "";
    byId("teach-browser").open = false;
    example.disabled = true;
    duty.replaceChildren();
    capability.replaceChildren();
  }

  function configure() {
    resetControls();
    notice.replaceChildren();
    notice.classList.remove("error");
    form.hidden = false;
    guide.hidden = true;
    duty.replaceChildren();
    capability.replaceChildren();
    try {
      const role = JSON.parse(draft.value);
      review(role);
      issues(role);
      const actions = role.capabilities.filter(name =>
        !["workspace.browser", githubCreate, linearCreate, jiraCreate, dcCreate,
          "tracker.linear.issue.comment", "tracker.jira.cloud.issue.comment", "tracker.jira.data_center.issue.comment"].includes(name));
      if (!role.capabilities.includes("workspace.browser") || !actions.length || !role.duties.length) {
        status.textContent = "The draft must already declare workspace.browser, an action, and a duty.";
        return;
      }
      duty.append(...role.duties.map(item => new Option(item.description, item.id)));
      capability.append(...actions.map(name => new Option(name, name)));
      guide.hidden = false;
      status.textContent = "Example pages stay in this browser. Check the labels before adding a guide.";
    } catch {
      review(null);
      issues(null);
      status.textContent = "Import a role pack or enter a valid draft first.";
    }
    finally { example.disabled = !duty.value || !capability.value; }
  }

  packFile.addEventListener("change", async () => {
    const file = packFile.files[0], ticket = ++revision;
    if (!file) return;
    // Never leave an older role publishable under the new file name.
    form.hidden = overview.hidden = guide.hidden = access.hidden = true;
    notice.textContent = "Opening role pack…";
    notice.classList.remove("error");
    try {
      if (file.size > 256 * 1024) throw new Error();
      const role = JSON.parse(await file.text());
      if (ticket !== revision) return;
      review(role);
      if (overview.hidden) throw new Error();
      draft.value = JSON.stringify(role, null, 2);
      raw.open = false;
      configure();
    } catch {
      if (ticket !== revision) return;
      packFile.value = "";
      notice.classList.add("error");
      notice.textContent = file.size > 256 * 1024
        ? "Choose a role pack up to 256 KiB." : "Couldn’t open this role pack. Check the file and try again.";
      if (draft.value.trim()) {
        const restore = node("button", "Return to previous draft", "secondary");
        restore.type = "button";
        restore.onclick = () => {
          if (ticket !== revision) return;
          configure();
          if (overview.hidden) { raw.open = true; draft.focus(); }
          else { overview.tabIndex = -1; overview.focus(); }
        };
        notice.append(" ", restore);
      } else form.hidden = false;
    }
  });
  draft.addEventListener("input", configure);
  configure();
  for (const field of [duty, capability]) field.addEventListener("change", resetControls);
  example.addEventListener("change", async () => {
    const file = example.files[0], ticket = ++revision;
    controls.replaceChildren();
    record.disabled = true;
    chosen = null;
    if (!file) return;
    if (file.size > 32768) { status.textContent = "Choose a page up to 32 KiB."; return; }
    let forms;
    try {
      const html = new TextDecoder("utf-8",{fatal:true}).decode(await file.arrayBuffer());
      if (ticket !== revision) return;
      // Never keep the example's values in the selected guide.
      forms = inspectForms(html).map(({field,action,submit_label,choices,date,count}) =>
        ({field,action,submit_label,control:count ? "count" : date ? "date" : choices ? "single_choice" : "text"}));
    } catch {
      if (ticket === revision) status.textContent = "Could not read the example. Choose a UTF-8 HTML file.";
      return;
    }
    status.textContent = forms.length ? "Which action should the employee recognize?"
      : "Choose a form with one field and one submit button. Dates and whole numbers need a minimum and maximum.";
    for (const form of forms) {
      const kind = controlLabel(form.control);
      const button = node("button", form.submit_label, "secondary");
      button.append(node("small", kind + ": " + form.field + " · " + form.action));
      button.type = "button";
      button.setAttribute("aria-pressed", "false");
      button.addEventListener("click", () => {
        chosen = form;
        for (const other of controls.children) other.setAttribute("aria-pressed", String(other === button));
        const role = JSON.parse(draft.value);
        const existing = role.browser_guides?.find(item => item.capability === capability.value);
        const labels = new Set([...(existing?.submit_labels || []), form.submit_label]);
        const duplicate = forms.filter(item => item.action === form.action && item.field === form.field &&
          labels.has(item.submit_label)).length > 1;
        const proof = role.duties.find(item => item.id === duty.value)?.evidence;
        const conflict = existing && (existing.duty !== duty.value || existing.field !== form.field ||
          (existing.control ?? "text") !== form.control);
        const problem = duplicate ? "Ambiguous action. Use an example with one matching action per record."
          : conflict ? "This action is already taught for a different duty, field or type of control."
          : labels.size > 8 ? "An action can have up to eight alternative button labels."
          : new Set(Array.from(labels, text => text.toLowerCase())).size !== labels.size
            ? "This label differs from another label only in capitalization."
          : "";
        record.disabled = !!problem;
        const review = form.control === "date" ? "A person must approve the exact date for each change. "
          : form.control === "count" ? "A person must approve the exact count for each change. " : "";
        status.textContent = problem || review + "After saving, check: " + (proof?.join(" ") || "The record must show the approved value.");
      });
      controls.append(button);
    }
  });

  byId("walkthrough").addEventListener("submit", event => {
    event.preventDefault();
    if (!chosen || record.disabled) return;
    try {
      const role = JSON.parse(draft.value);
      role.browser_guides ||= [];
      const existing = role.browser_guides.find(item => item.capability === capability.value);
      if (existing) {
        if (existing.field !== chosen.field || existing.duty !== duty.value ||
            (existing.control ?? "text") !== chosen.control) throw new Error("Check the existing guide first.");
        if (!existing.submit_labels.includes(chosen.submit_label)) existing.submit_labels.push(chosen.submit_label);
      } else {
        role.browser_guides.push({ duty: duty.value, capability: capability.value, field: chosen.field,
          ...(chosen.control !== "text" ? {control: chosen.control} : {}), submit_labels: [chosen.submit_label] });
      }
      draft.value = JSON.stringify(role, null, 2);
      draft.dispatchEvent(new Event("input"));
      status.textContent = "Guide added to the draft. Review Portal guides before publishing.";
      status.tabIndex = -1;
      status.focus();
    } catch (error) { status.textContent = error.message; }
  });
  return { clear, hasDraft, editorRevision: () => revision, canPublish: () => hasDraft() && allowed === true,
    publicationDenied: () => permission(false) };
}
