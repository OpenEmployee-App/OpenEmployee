// Only review and confirmation contact the tracker. Never request issue content for the picker.
export function issueImport({ api, byId, node, completed }) {
  const dialog = byId("assignment-dialog"), editor = byId("assign"), panel = byId("issue-review");
  const type = byId("assignment-kind"), option = byId("issue-work-option");
  const picker = byId("issue-picker"), issue = byId("issue-address"), hint = byId("issue-hint");
  const close = dialog.querySelector("[data-dismiss]");
  let employee, choices = [], generation = 0, sending = false;

  const service = row => row.linear ? "Linear" : row.jira_dc_site ? "Jira Data Center" : row.jira_cloud_id ? "Jira Cloud" : "GitHub";
  function source(rows) {
    const providers = new Set(rows.map(service));
    const name = providers.size === 1 ? service(rows[0]) : "Tracker";
    option.textContent = name === "Tracker" ? "Assigned tracker issue" : "Assigned " + name + " issue";
    byId("issue-address-label").textContent = name + " issue";
    return name === "Tracker" ? "The tracker" : name;
  }

  function mode() {
    const selected = type.value === "issue";
    option.hidden = option.disabled = !selected && !choices.length;
    picker.hidden = issue.disabled = !selected;
    return selected;
  }

  function reset() {
    generation++;
    sending = false;
    employee = undefined;
    choices = [];
    close.disabled = false;
    panel.replaceChildren();
    panel.hidden = true;
    editor.hidden = false;
    byId("assignment-heading").textContent = "New task";
    issue.replaceChildren();
    mode();
  }

  dialog.addEventListener("cancel", event => { if (sending) event.preventDefault(); });
  dialog.addEventListener("close", () => { if (!dialog.open) reset(); });
  editor.addEventListener("input", () => { generation++; });

  async function load(seat) {
    if (!dialog.open || !panel.hidden || employee === seat) return;
    generation++;
    employee = seat;
    choices = [];
    source(choices);
    issue.replaceChildren(new Option("Choose an issue", ""));
    hint.textContent = seat ? "Checking available issues..." : "Choose an active AI employee.";
    mode();
    if (!seat) return;
    const identity = issue.firstChild;
    try {
      const rows = await api("/seats/" + seat + "/issue-imports");
      if (identity !== issue.firstChild || !dialog.open) return;
      choices = rows;
      const tracker = source(rows);
      const names = rows.map(row => (row.linear || row.jira_cloud_id || row.jira_dc_site ? service(row) + " " + row.number
        : row.repository + " #" + row.number) + " - " + row.label);
      for (const [index, row] of rows.entries()) {
        const label = names[index];
        const unique = names.indexOf(label) === names.lastIndexOf(label);
        issue.append(new Option(unique ? label : label + " / " + row.connection, String(index)));
      }
      hint.textContent = rows.length
        ? tracker + " controls who owns this task. Check the issue there before assigning it."
        : "No available issues for this employee. Choose another employee or type of work.";
      mode();
    } catch {
      if (identity === issue.firstChild) {
        employee = undefined;
        hint.textContent = "Could not load issues. Choose the employee again.";
      }
    }
  }

  const post = input => api("/issue-imports", { method:"POST", body:JSON.stringify(input) });

  async function preview() {
    const row = choices[issue.value];
    if (!row || employee !== byId("seat").value) throw new Error("Choose an available issue.");
    const title = byId("title").value.trim(), instructions = byId("task-instructions").value.trim() || title;
    const bytes = value => new TextEncoder().encode(value).length;
    if (!title || bytes(title) > 220) throw new Error("Enter a task title of up to 220 bytes.");
    if (bytes(instructions) > 4096) throw new Error("Shorten the instructions to fit 4,096 bytes.");
    if (byId("input").value.trim()) {
      throw new Error("Clear Advanced input under Standard task before importing an issue.");
    }
    const draft = { seat_id:employee, title, instructions, connection:row.connection, number:row.number };
    const current = ++generation;
    const result = await post({action:"preview", draft});
    if (generation !== current || !dialog.open) return;
    const provider = service(row), jira = Boolean(row.jira_cloud_id || row.jira_dc_site);
    const sameScope = row.linear ? ["local_team", "workspace_id", "reader_id", "team_id", "team_key"]
      .every(k => row.linear[k] && row.linear[k] === result.linear?.[k]) : result.linear === undefined;
    if (result.status !== "review" || !result.review || !result.digest || !result.issue_id || !result.assignee ||
        !sameScope ||
        result.jira_dc_site !== row.jira_dc_site || (row.jira_dc_site && !result.assignee.startsWith("jira-key:")) ||
        result.jira_cloud_id !== row.jira_cloud_id || result.project !== row.project || result.repository !== row.repository ||
        !Object.keys(draft).every(k => result.draft?.[k] === draft[k])) {
      throw new Error("The tracker or assignment changed. Review the issue again.");
    }
    byId("assignment-heading").textContent = "Review assignment";
    const heading = node("h3", result.draft.title);
    heading.tabIndex = -1;
    const note = node("p", result.draft.instructions, "issue-instructions");
    const details = node("dl");
    const field = (name, value) => details.append(node("dt", name), node("dd", value));
    field(provider + " issue", jira || row.linear ? row.label + " / " + row.number : result.repository + " #" + result.draft.number);
    if (row.jira_dc_site) field("User key", result.assignee.slice("jira-key:".length));
    else if (jira) field("Account ID", result.assignee);
    else if (!row.linear) field("Assignee", "@" + result.assignee);
    field("AI employee", result.worker);
    const more = node("details");
    more.append(node("summary", "Issue details"), node("p", "Permanent ID " + result.issue_id));
    if (jira) more.append(node("p", row.jira_dc_site ? "Jira site: " + row.jira_dc_site : "Jira Cloud ID: " + row.jira_cloud_id),
      node("p", "Connection: " + row.connection));
    if (row.linear) more.append(node("p", "Linear user ID: " + result.assignee),
      node("p", "Workspace: " + row.linear.workspace_id),
      node("p", "Linear team: " + row.linear.team_key + " / " + row.linear.team_id),
      node("p", "Reader: " + row.linear.reader_id), node("p", "Connection: " + row.connection));
    const alert = node("p", "", "notice error");
    alert.setAttribute("role", "alert");
    alert.tabIndex = -1;
    const edit = node("button", "Edit task", "secondary"), confirm = node("button", "Assign task");
    const actions = node("div");
    actions.append(edit, confirm);
    panel.replaceChildren(heading);
    if (result.draft.instructions !== result.draft.title) panel.append(note);
    panel.append(details, more, node("p", "The task will follow the " + provider + " assignee. Nothing will be posted to " + provider + "."), alert, actions);
    editor.hidden = true;
    panel.hidden = false;
    heading.focus();
    edit.onclick = () => {
      generation++;
      panel.hidden = true;
      panel.replaceChildren();
      byId("assignment-heading").textContent = "New task";
      editor.hidden = false;
      issue.focus();
    };
    confirm.onclick = async () => {
      if (sending || generation !== current) return;
      sending = confirm.disabled = close.disabled = edit.disabled = true;
      alert.textContent = "";
      let task;
      try {
        const receipt = await post({action:"confirm", review:result.review, digest:result.digest});
        task = receipt.task_id;
      } catch (error) {
        if (generation !== current) return;
        const uncertain = !error.status || error.status >= 500;
        more.open = false;
        confirm.hidden = !uncertain;
        confirm.textContent = "Retry confirmation";
        alert.textContent = uncertain
          ? "Confirmation was interrupted. Retry to recover this assignment."
          : error.message;
        alert.focus();
      } finally {
        if (generation === current) sending = confirm.disabled = close.disabled = edit.disabled = false;
      }
      if (task && generation === current) await completed(task, provider);
    };
  }

  return { load, reset, mode, preview };
}
