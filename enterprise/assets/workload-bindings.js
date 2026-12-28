const base = "/enterprise/workload-bindings";
const guid = "[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}";
const states = { staged:"Needs review", reviewed:"Reviewed", expired:"Expired", stale:"Details changed" };

export function workloadBindings({ node, request, supervision, current, expired, date }, licensed) {
  const group = node("details", "", "workload");
  const header = node("summary", licensed ? "Entra registrations" : "Withdraw an Entra registration");
  const desk = node("div", "", "workload-desk");
  const selector = node("select"), filter = node("input");
  const description = node("p", licensed
    ? "Review a proposed Teams channel lookup. No Microsoft access or credentials are issued here."
    : "A local administrator can remove a registration. Company sign-in and linked passkeys cannot be used.");
  const notice = node("p", "", "notice");
  notice.setAttribute("role", "status");
  const body = node("div", "", "workload-body");
  const picker = node("div", "", "workload-picker");
  const reload = button("Refresh", () => open(selector.value));
  Object.assign(filter, { type:"search", placeholder:"Name or role", autocomplete:"off" });
  const search = field("Find an employee", filter);
  picker.append(search, field("AI employee", selector), reload);
  desk.append(description, picker, notice, body);
  group.append(header, desk);
  supervision.append(group);

  let revision = 0, roster = [], operator, timer, dialog, submitting = false;
  const active = n => current() && group.isConnected && group.open && n === revision;
  function button(text, click, style = "secondary") {
    const item = node("button", text, style);
    item.type = "button";
    item.onclick = click;
    return item;
  }
  function field(text, control) {
    const label = node("label", text);
    label.append(control);
    return label;
  }
  function facts(items) {
    const list = node("dl");
    for (const [label, content] of items) {
      const item = node("div");
      item.append(node("dt", label), node("dd", content));
      list.append(item);
    }
    return list;
  }
  function tell(text, error = false) {
    notice.classList.toggle("error", error);
    notice.textContent = text;
  }
  function busy(value) {
    submitting = value;
    selector.disabled = filter.disabled = reload.disabled = value;
    body.inert = value;
    desk.setAttribute("aria-busy", String(value));
  }
  function reset() {
    ++revision;
    clearTimeout(timer);
    dialog?.close();
    body.replaceChildren();
    tell("");
    busy(false);
    return revision;
  }
  function fail(error, n, mutation = false) {
    if (!active(n)) return;
    reset();
    if (error.status === 402) {
      tell("Enterprise has expired. Refreshing your access.", true);
      expired();
      return;
    }
    const messages = {
      403:"Use a local company administrator account to withdraw a registration.",
      409:"The registration or permission changed. Refresh and check the employee, grant and tenant.",
      422:"Check the tenant, application ID, issuer and time limit."
    };
    tell(messages[error.status] || (mutation
      ? "The change could not be confirmed. Refresh to check the registration before trying again."
      : "Could not load the registration. Refresh to try again."), true);
    reload.focus();
  }
  function choices(selected) {
    const query = filter.value.trim().toLowerCase();
    const rows = roster.filter(s => (s.name + " " + s.role.replaceAll("-", " ") + " " + s.id).toLowerCase().includes(query));
    selector.replaceChildren(new Option(rows.length ? "Choose an employee" : "No matching employees", ""));
    for (const s of rows) {
      const state = s.disabled ? " (retired)" : s.paused ? " (paused)" : "";
      selector.add(new Option(s.label + state, s.id));
    }
    selector.value = rows.some(s => s.id === selected) ? selected : "";
  }
  async function open(selected = "") {
    const n = reset();
    busy(true);
    tell("Loading employees...");
    try {
      const [people, session] = await Promise.all([request("/seats"), licensed ? request("/session") : null]);
      if (!active(n)) return;
      operator = session?.id;
      roster = people.items.filter(s => s.mode !== "replay").sort((a,b) => a.name.localeCompare(b.name));
      const names = new Map();
      for (const s of roster) names.set(s.name, (names.get(s.name) || 0) + 1);
      for (const s of roster) {
        s.label = names.get(s.name) === 1 ? s.name : s.name + " / " + s.role.replaceAll("-", " ") + " / " + s.id;
      }
      search.hidden = roster.length < 10;
      if (search.hidden) filter.value = "";
      busy(false);
      choices(selected);
      if (selector.value) return lookup();
      tell(roster.length ? "" : "No deployed AI employees.");
    } catch (error) { fail(error, n); }
  }
  group.ontoggle = () => {
    if (group.open) return open();
    reset();
    roster = [];
    filter.value = "";
    selector.replaceChildren();
  };
  filter.oninput = () => { reset(); choices(""); };
  selector.onchange = () => lookup();

  async function lookup() {
    const n = reset();
    const seat = roster.find(item => item.id === selector.value);
    if (!seat) return;
    tell("Checking registration...");
    try {
      const item = await request(base + (licensed ? "" : "/withdrawal") + "?seat_id=" + seat.id);
      if (!active(n)) return;
      tell("");
      show(n, seat, item);
    } catch (error) {
      if (!active(n)) return;
      if (error.status !== 404) return fail(error, n);
      if (!licensed) return tell("There is no registration to withdraw.");
      if (seat.paused || seat.disabled || seat.release_pending || !seat.control_revision) {
        return tell("No registration. Only active employees can start one.");
      }
      try {
        const options = [];
        const cursors = new Set();
        let cursor;
        do {
          const page = await request("/seats/" + seat.id + "/tools?q=chat.channel.read&limit=50"
            + (cursor ? "&after=" + encodeURIComponent(cursor) : ""));
          if (!active(n)) return;
          options.push(...page.items.filter(t => t.provider === "teams" && t.capability === "chat.channel.read"
            && t.effect === "read" && t.scope === "exact"));
          cursor = page.next_after;
          if (cursor && cursors.has(cursor)) throw new Error();
          cursors.add(cursor);
        } while (cursor);
        if (!options.length) return tell("No Teams channel grant found. Assign a single-channel lookup to this employee first.");
        tell("");
        create(n, seat, options);
      } catch (failure) { fail(failure, n); }
    }
  }

  function create(n, seat, tools) {
    const form = node("form", "", "workload-form"), grant = node("select");
    grant.required = true;
    if (tools.length > 1) grant.add(new Option("Select a binding ID", ""));
    for (const tool of tools) grant.add(new Option(tools.length === 1 ? "Channel details" : tool.id, tool.id));
    const grantID = node("code",grant.value);
    const grantField = field("Teams channel grant", grant);
    const scope = details("Binding ID", grantID);
    scope.hidden = !grant.value;
    grant.onchange = () => {
      grantID.textContent = grant.value;
      scope.hidden = !grant.value;
    };
    const tenant = node("input"), client = node("input"), issuer = node("input"), duration = node("select");
    for (const input of [tenant, client]) Object.assign(input, { required:true, pattern:guid,
      maxLength:36, placeholder:"xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx", title:"Enter a full UUID." });
    Object.assign(issuer, { required:true, type:"url", maxLength:512, placeholder:"https://issuer.example.com/workload",
      pattern:"https://.+", title:"Use the exact HTTPS issuer address." });
    for (const input of [tenant, client, issuer]) {
      input.autocomplete = "off";
      input.spellcheck = false;
      input.setAttribute("autocapitalize", "none");
    }
    for (const [minutes, label] of [[30,"30 minutes"],[60,"1 hour"],[240,"4 hours"],[1440,"24 hours"]]) {
      duration.add(new Option(label, String(minutes)));
    }
    const submit = node("button", "Stage registration");
    const controls = node("div", "", "workload-actions");
    controls.append(node("small", "The grant or license may end sooner."), submit);
    form.append(grantField, field("Review window", duration), scope,
      field("Directory (tenant) ID", tenant), field("Application (client) ID", client),
      field("Federation issuer", issuer), controls);
    form.onsubmit = event => {
      event.preventDefault();
      submitChange(n, seat, "", { seat_id:seat.id, expected_seat_revision:seat.control_revision,
        tenant_id:tenant.value, client_id:client.value, issuer:issuer.value,
        binding_id:grant.value, minutes:Number(duration.value) });
    };
    body.append(node("h3", "New registration"),
      node("p", "Use a dedicated application, separate from the Teams bot."),
      node("p", "Staging stops this employee’s channel lookups with stored credentials, even after withdrawal. This build cannot activate managed access.", "workload-warning"), form);
  }

  function identity(plan) {
    const i = plan.identity;
    return facts([["Directory (tenant) ID",i.tenant_id],["Application (client) ID",i.client_id],
      ["Federation issuer",i.issuer],["Worker subject",i.subject],["Assertion audience",i.audience],
      ["Graph resource",i.resource],["Requested scope",i.scope],["Application role",i.application_role]]);
  }

  function details(title, content) {
    const box = node("details");
    box.append(node("summary", title), content);
    return box;
  }

  function show(n, seat, item) {
    const plan = item.registration;
    if (licensed ? !plan || plan.authority.seat_id !== seat.id || plan.id !== item.id
      || item.provider_use !== "not_approved" || item.credential_issuance !== "unavailable" : item.seat_id !== seat.id) {
      return fail({}, n);
    }
    const heading = node("div", "", "workload-line"), actions = node("div", "", "workload-actions");
    const title = node("h3", seat.name);
    title.tabIndex = -1;
    heading.append(title);
    body.replaceChildren(heading);
    if (licensed) {
      const authority = plan.authority;
      const [team, channel] = authority.grant.resource.split("/");
      const until = Date.parse(plan.expires_at);
      const state = until <= Date.now() ? "expired" : item.status;
      heading.append(node("span", states[state], "badge"));
      body.append(node("p", "Read Teams channel details"),
        facts([["Team ID",team],["Channel ID",channel],["Review ends", date(plan.expires_at)],
          ["Action review",authority.grant.require_review || authority.policy_review ? "Required" : "Checked when used"]]),
        details("Application and federation", identity(plan)),
        details("Registration record", facts([["Registration ID",item.id],["Seat ID",seat.id],
          ["Binding ID",authority.binding_id],["Registration digest",item.digest]])));
      if (state === "staged") {
        if (authority.owner_id === operator) {
          actions.append(button("Review registration", () => confirm(n, seat, item, false), ""));
        } else body.append(node("p", "Only the administrator who staged this registration can review it."));
      } else if (state === "reviewed") {
        body.append(node("p", "Reviewed " + date(item.reviewed_at) + ". Microsoft access remains off."));
      } else {
        body.append(node("p", "Withdraw this record before staging a new one.", "workload-warning"));
      }
      if (state === "staged" || state === "reviewed") {
        timer = setTimeout(() => {
          if (!active(n)) return;
          dialog?.close();
          show(n, seat, item);
        }, Math.max(1, until - Date.now()));
      }
    } else {
      body.append(facts([["Registration ID",item.id],["Seat ID",seat.id]]),
        details("Registration digest", node("code",item.digest)));
    }
    actions.append(button("Withdraw registration", () => confirm(n, seat, item, true), "secondary workload-withdraw"));
    body.append(actions);
  }

  function confirm(n, seat, item, remove) {
    if (!active(n) || submitting || dialog?.open) return;
    const box = dialog = node("dialog", "", "usage-dialog workload-dialog");
    const title = remove ? "Withdraw this registration?" : "Review registration";
    box.setAttribute("aria-label",title);
    const cancel = button(remove ? "Keep registration" : "Back", () => box.close());
    const accept = button(remove ? "Confirm withdrawal" : "Record my review", () => {
      if (!active(n) || submitting || !box.open) return;
      box.close();
      const data = { digest:item.digest };
      if (!remove) data.identity = item.registration.identity;
      submitChange(n, seat, "/" + item.id + (remove ? "/withdraw" : "/review"), data);
    }, remove ? "workload-stop" : "");
    const actions = node("div","","workload-actions");
    actions.append(cancel, accept);
    const content = node("div", "", "workload-scroll");
    content.tabIndex = 0;
    content.setAttribute("role", "region");
    content.setAttribute("aria-label","Registration details");
    box.append(node("h3",title), node("strong",seat.name), content);
    if (remove) {
      content.append(node("p","This stops local access. It cannot revoke access at Microsoft or restore lookups with stored credentials."),
        facts([["Registration ID",item.id],["Seat ID",seat.id]]));
    } else {
      content.append(node("p","Check the channel and application details. This records your review without activating access."),
        facts([["Teams channel",item.registration.authority.grant.resource],["Review ends",date(item.registration.expires_at)]]),
        identity(item.registration),
        node("p","The worker grant covers one channel. The Graph application role may cover more.", "workload-warning"));
    }
    box.append(actions);
    box.onclose = () => box.remove();
    group.append(box);
    box.showModal();
    cancel.focus({ preventScroll:true });
  }

  async function submitChange(n, seat, path, data) {
    if (!active(n) || submitting) return;
    busy(true);
    clearTimeout(timer);
    tell("Saving...");
    try {
      const saved = await request(base + path, { method:"POST", body:JSON.stringify(data) });
      if (!active(n)) return;
      const next = reset();
      if (!saved) {
        tell("Registration withdrawn. Existing tool grants are unchanged.");
        reload.focus();
      } else {
        show(next, seat, saved);
        body.querySelector("h3")?.focus();
      }
    } catch (error) {
      if (!active(n)) return;
      if (!path && error.status === 422) {
        busy(false);
        tell("Check the application and tenant IDs and the exact HTTPS issuer. Omit query strings and fragments.", true);
        body.querySelector("input")?.focus();
      } else fail(error, n, true);
    }
  }
}
