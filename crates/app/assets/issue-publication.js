const size = text => new TextEncoder().encode(text).length;

const jiraScope = item => item?.jira_cloud || item?.jira_data_center;
const trackerName = item => item.jira_data_center ? "Jira Data Center" : item.jira_cloud ? "Jira Cloud" : item.linear ? "Linear" : "GitHub";

export function postingReferences(node, scope) {
  const details = node("details", "", "posting-references " + (scope.cloud_id || scope.jira_dc_site ? "jira-references" : "linear-references"));
  details.append(node("summary", "Posting account and IDs"));
  const list = node("dl");
  for (const [label, id] of [["Posting account", scope.author_id], ["Workspace", scope.workspace_id],
    ["Team", scope.team_id], ["Cloud site", scope.cloud_id], ["Data Center site", scope.jira_dc_site], ["Project", scope.project_id],
    ["Issue type", scope.issue_type_id], ["Connection", scope.connection], ["Issue", scope.issue_id],
    ["Assigned user", scope.assignee_id], ["Comment", scope.comment_id], ["Delivery reference", scope.reference]]) {
    if (!id) continue;
    const row = node("div");
    row.append(node("dt", label), node("dd", id));
    list.append(row);
  }
  details.append(list);
  return details;
}

export function issueTextProblem(text, limit) {
  if (!text) return "";
  if (/<!--|-->/.test(text)) return "Remove HTML comment markers.";
  if (/[\u0000-\u0009\u000b-\u001f\u007f-\u009f]/.test(text)) return "Remove tabs and control characters.";
  return size(text) > limit ? "Shorten this by " + (size(text) - limit) + " bytes." : "";
}

// A draft lives only in the open task. Recheck its exact audience before
// showing it again, including after a request whose response was lost.
export function issuePublication({api, node, task, pending, current, reload}) {
  const path = "/tasks/" + encodeURIComponent(task.id) + "/issue-publication";
  let draft;
  const same = (a,b) => a && b && a.connection === b.connection &&
    a.repository === b.repository && a.author_id === b.author_id &&
    a.linear?.workspace_id === b.linear?.workspace_id &&
    a.linear?.team_id === b.linear?.team_id && a.linear?.team_key === b.linear?.team_key &&
    ["cloud_id", "jira_dc_site", "project_id", "project_key", "issue_type_id", "issue_type", "author_id"]
      .every(key => jiraScope(a)?.[key] === jiraScope(b)?.[key]);

  function render({published, choices}, active) {
    const box = node("div", "", "issue-compose");
    if (published) {
      draft = null;
      box.append(node("strong", jiraScope(published) ? trackerName(published) + " " + published.number
        : published.linear ? "Linear " + published.number : published.repository + "#" + published.number));
      const scope = jiraScope(published) || published.linear;
      if (scope) box.append(postingReferences(node, {...scope, issue_id:published.issue_id}));
      else box.append(node("small", "GitHub issue ID " + published.issue_id + " · Account ID " + published.author_id));
      box.append(node("small", "The task owner stays the same."));
      return box;
    }
    if (!choices.length) { draft = null; return null; }
    if (!choices.some(item => same(item, draft?.target))) draft = null;
    const trackers = new Set(choices.map(trackerName));
    const repositoryOnly = trackers.size === 1 && trackers.has("GitHub");
    const show = node("button", trackers.size > 1 ? "Draft an issue" : "Draft a " + [...trackers][0] + " issue", "secondary");
    show.type = "button";
    show.onclick = () => { if (active() && show.isConnected) compose(true); };
    box.append(show);

    function compose(focus) {
      const form = node("form");
      const select = node("select"), name = node("input"), body = node("textarea");
      const destination = node("div", "", "issue-destination");
      const titleError = node("p", "", "error"), bodyError = node("p", "", "error");
      const status = node("p");
      status.setAttribute("role", "status");
      status.tabIndex = -1;
      const submit = node("button", "Request approval"), cancel = node("button", "Discard", "secondary");
      cancel.type = "button";
      const buttons = node("div", "", "issue-buttons");
      buttons.append(submit, cancel);
      const label = (text, field, error) => {
        const item = node("label", text);
        item.append(field);
        if (error) {
          error.setAttribute("role", "alert");
          error.id = field === name ? "issue-title-error" : "issue-body-error";
          field.setAttribute("aria-describedby", error.id);
        }
        return item;
      };
      for (const field of [select, name, body]) {
        field.required = true;
        field.autocomplete = "off";
      }
      name.dir = body.dir = "auto";
      body.rows = 5;
      if (choices.length > 1) select.add(new Option(repositoryOnly ? "Choose a repository" : "Choose a destination", ""));
      for (const item of choices) select.add(new Option((jiraScope(item) ? trackerName(item) + " " + jiraScope(item).project_key
        + " · " + jiraScope(item).issue_type : item.linear ? "Linear " + item.linear.team_key : item.repository) +
        " · " + item.label + " · " + item.author_id, item.connection));
      if (draft) {
        select.value = draft.target.connection;
        name.value = draft.title;
        body.value = draft.body;
      }
      if (choices.length > 1) form.append(label(repositoryOnly ? "Repository" : "Destination", select));
      const selected = () => choices.find(item => item.connection === select.value);
      let displayed;
      function update() {
        const target = selected();
        name.disabled = body.disabled = !target;
        if (displayed !== target) {
          displayed = target;
          destination.replaceChildren();
          if (jiraScope(target)) destination.append(node("strong", trackerName(target) + " · " + jiraScope(target).project_key),
            node("small", target.label + " · " + jiraScope(target).issue_type),
            postingReferences(node, {...jiraScope(target), connection:target.connection}));
          else if (target?.linear) destination.append(node("strong", "Linear · " + target.linear.team_key),
            node("small", target.label), postingReferences(node, {...target.linear, connection:target.connection}));
          else if (target) destination.append(node("strong", target.repository),
            node("small", target.label + " · GitHub account ID " + target.author_id));
        }
        draft = target ? {target, title:name.value, body:body.value} : null;
        titleError.textContent = issueTextProblem(name.value.trim(), 200);
        bodyError.textContent = jiraScope(target) && body.value.trim().split("\n").length > 64
          ? "Use no more than 64 lines for " + trackerName(target) + "." : issueTextProblem(body.value.trim(), 2048);
        name.setAttribute("aria-invalid", String(!!titleError.textContent));
        body.setAttribute("aria-invalid", String(!!bodyError.textContent));
        submit.disabled = !target || !name.value.trim() || !body.value.trim() ||
          !!titleError.textContent || !!bodyError.textContent;
      }
      select.onchange = () => {
        if (draft && !same(draft.target, selected()) && (name.value || body.value)) {
          if (!confirm("Discard the draft and change the posting destination?")) {
            select.value = draft.target.connection;
            return;
          }
          name.value = body.value = "";
        }
        update();
      };
      name.oninput = body.oninput = update;
      cancel.onclick = () => {
        if (!active() || !form.isConnected || pending.has(task.id)) return;
        draft = null;
        box.replaceChildren(show);
        show.focus();
      };
      form.append(destination, label("Issue title", name, titleError), titleError,
        label("Description", body, bodyError), bodyError,
        node("small", "Only include details everyone with access to this issue can read. Approval is required before posting."),
        status, buttons);
      box.replaceChildren(form);
      update();
      if (focus) (selected() ? name : select).focus();
      form.onsubmit = async event => {
        event.preventDefault();
        if (!active() || !form.isConnected || pending.has(task.id) || submit.disabled) return;
        const request = {revision:task.revision, connection:selected().connection,
          title:name.value.trim(), body:body.value.trim()};
        for (const field of [name,body,select,cancel,submit]) field.disabled = true;
        status.textContent = "Requesting approval…";
        status.focus();
        const write = api(path, {method:"POST", body:JSON.stringify(request)});
        pending.set(task.id, write);
        let failure;
        try { await write; }
        catch (error) { failure = error; }
        finally { if (pending.get(task.id) === write) pending.delete(task.id); }
        if (!current()) return;
        if (!failure || [401,403,404,409].includes(failure.status)) {
          draft = null;
          await reload(failure ? "unavailable" : "submitted");
          return;
        }
        if (!box.isConnected) return;
        const check = node("button", "Check approval status", "secondary");
        check.type = "button";
        check.onclick = async () => {
          if (!active() || !check.isConnected || check.disabled) return;
          check.disabled = true;
          status.textContent = "Checking for a saved proposal…";
          status.focus();
          try {
            const detail = await api("/tasks/" + encodeURIComponent(task.id));
            if (!active() || !check.isConnected) return;
            if (detail.can_review && !detail.review && detail.task.state === "queued" &&
                detail.task.revision === task.revision && detail.task.seat_id === task.seat_id) {
              const latest = await api(path);
              if (!active() || !check.isConnected) return;
              if (!latest.published && latest.choices.some(item => same(item, draft?.target))) {
                const restored = render(latest, active);
                box.replaceWith(restored);
                const note = restored.querySelector("[role=status]");
                note.textContent = "No request was saved. Check the draft before trying again.";
                note.focus();
                return;
              }
            }
          } catch (error) {
            if (!active() || !check.isConnected) return;
            if (![401,403,404].includes(error.status)) {
              status.textContent = "Couldn’t check the request. Try checking again.";
              check.disabled = false;
              check.focus();
              return;
            }
          }
          draft = null;
          await reload("check");
        };
        status.textContent = "We couldn’t confirm the request. Check its status before trying again.";
        box.replaceChildren(status, check);
        if (active()) check.focus();
      };
    }
    if (draft) compose(false);
    return box;
  }

  return {read: () => api(path), render};
}
