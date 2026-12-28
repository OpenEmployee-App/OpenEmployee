// Keep the assignee ID in request bodies. Only a separate, explicit PUT
// can create a mapping; every recovery reads the authoritative owner.
export function linearAssignees({
  api, page, node, button, input, field, run, current, action, display, distinguish,
  icon, back, refresh, same, uuid, unavailable, row, scope, actor
}) {
  const path = "/connections/" + row.id + "/linear-assignees";
  const context = () => node("p", row.label + " / " + scope.team_key + " / " + row.team);
  const controls = (...actions) => {
    const bar = node("div", "", "local-buttons");
    bar.append(...actions);
    return bar;
  };
  const send = (method, data, reassign = false) =>
    api(path + (reassign ? "/reassignment" : ""), {method, body:JSON.stringify(data)});
  const identical = (a, b) => a.seat_id === b.seat_id && a.name === b.name;
  const seat = value => uuid(value?.seat_id) && typeof value.name === "string" && value.name.trim();
  const issue = new RegExp("^" + scope.team_key + "-[1-9][0-9]{0,19}$");

  function find(value = "") {
    const form = node("form", "", "local-form");
    const id = input("text", {required:true, autocomplete:"off", spellcheck:false, placeholder:"Paste user ID", value});
    const alert = node("small");
    alert.setAttribute("role", "alert");
    form.append(field("Linear assignee ID", id), alert, controls(back(), button("Check mapping")));
    form.onsubmit = event => {
      event.preventDefault();
      if (!current() || page.inert || !form.isConnected) return;
      const user = id.value.trim().toLowerCase();
      if (!uuid(user) || user === scope.workspace_id || user === scope.team_id) {
        alert.textContent = "Enter a Linear user ID, such as the one on the assigned issue.";
        id.focus();
        return;
      }
      run(() => check({actor_id:actor, connection:row.id, scope, external_actor:user}));
    };
    display(node("h3", "Find assignee"), context(),
      node("p", "Use the assigned person's Linear user ID. It can differ from the reader ID."), form);
  }

  function summary(ref, employee, number, label = employee.name, previous) {
    const dl = node("dl");
    const add = (label, value) => dl.append(node("dt", label), node("dd", value));
    if (previous) {
      const short = previous.seat_id.slice(-8) !== employee.seat_id.slice(-8);
      const describe = who => who.name + " (" + (short ? who.seat_id.slice(-8) : who.seat_id) + ")";
      add("Current owner", describe(previous));
      add("New owner", describe(employee));
    } else add("AI employee", label);
    add("Team", row.team);
    add("Linear connection", row.label + " / " + scope.team_key);
    add("Linear assignee ID", ref.external_actor);
    if (number) add("Local permission", number);
    const more = node("details");
    more.append(node("summary", "Check IDs"));
    if (previous) more.append(node("p", "Current owner: " + previous.seat_id));
    for (const [label, value] of [["Employee", employee.seat_id], ["OpenEmployee team", row.local_team],
      ["Connection", row.id], ["Workspace", scope.workspace_id], ["Linear team", scope.team_id],
      ["Reader", scope.reader_id]]) more.append(node("p", label + ": " + value));
    return [dl, more];
  }

  function saved(ref, owner, expected) {
    const matches = !expected || identical(owner, expected);
    display(node("h3", matches ? "Saved mapping" : "A different mapping is on file"),
      ...summary(ref, owner),
      node("p", "Each issue still needs its own access."),
      controls(back(), action("Find another assignee", () => find()),
        action("Reassign", () => startTransfer(ref, owner))));
  }

  async function lookup(ref, reassign = false) {
    const items = new Map();
    let after, previous;
    do {
      const result = await send("POST", {reference:ref, after}, reassign);
      const who = result?.reference;
      const owner = result?.owner;
      if (!current() || who?.actor_id !== actor || who.connection !== row.id || !who.scope ||
          !same(scope, who.scope) || who.external_actor !== ref.external_actor ||
          !Array.isArray(result.items) || result.items.length > 100 ||
          (!reassign && owner !== null && (!seat(owner) || result.items.length || result.next_after !== null))) {
        throw new Error();
      }
      if (reassign) {
        const {generation, review_context} = result;
        if (!seat(owner) || !Number.isSafeInteger(generation) || generation < 1 ||
            typeof review_context !== "string" || !/^[a-f0-9]{64}$/.test(review_context) ||
            (previous && (previous.review_context !== review_context ||
              previous.generation !== generation || !identical(owner, previous.owner)))) throw new Error();
        previous = {generation, review_context, owner:{seat_id:owner.seat_id, name:owner.name}};
      } else if (owner) return {owner};
      for (const item of result.items) {
        if (!seat(item) || item.seat_id === owner?.seat_id || items.has(item.seat_id) || item.seat_id <= after ||
            typeof item.number !== "string" || !issue.test(item.number)) throw new Error();
        items.set(item.seat_id, {seat_id:item.seat_id, name:item.name, number:item.number});
      }
      const next = result.next_after;
      if (next !== null && (!uuid(next) || next !== result.items.at(-1)?.seat_id)) throw new Error();
      after = next;
    } while (after);
    return {items, previous};
  }

  function choose(ref, items, previous) {
    const edit = previous ? action("Cancel", () => check(ref))
      : action("Change assignee", () => find(ref.external_actor));
    if (!items.size) return display(node("h3", "No eligible AI employees"), context(),
      node("p", "Check that an active employee on this team can read a specific " + scope.team_key +
        " issue without approval."), controls(back(), edit));

    const people = [...items.values()];
    if (previous) people.push(previous.owner);
    const names = distinguish(people.map(item => [item.seat_id, item.name]));
    const currentName = previous && names.pop()[1];
    const records = node("ul", "", "local-records");
    const search = input("search", {placeholder:"Find an AI employee"});
    search.setAttribute("aria-label", search.placeholder);
    const empty = node("p", "No matching AI employees.");
    empty.hidden = true;
    for (const [id, name] of names.sort((a, b) => a[1].localeCompare(b[1]))) {
      const choice = items.get(id);
      const item = node("li");
      const open = action("", () => previous ? reviewTransfer(ref, previous, choice)
        : review(ref, choice, name), "local-record");
      const info = node("span", "", "local-info");
      info.append(node("strong", name), node("small", row.team));
      open.append(info, node("small", choice.number), icon("right"));
      item.append(open);
      records.append(item);
    }
    search.oninput = () => {
      for (const item of records.children) {
        item.hidden = !item.textContent.toLowerCase().includes(search.value.trim().toLowerCase());
      }
      empty.hidden = !!records.querySelector("li:not([hidden])");
    };
    display(node("h3", previous ? "Choose a replacement" : "Choose an AI employee"),
      node("p", previous ? "Current owner: " + currentName + " on " + row.label + "."
        : "Assignee " + ref.external_actor + " has no mapping on " + row.label + "."),
      node("p", "The example issue shows existing OpenEmployee permission. Linear checks access when the issue is opened."),
      ...(items.size > 6 ? [search] : []), records, empty, controls(back(), edit));
  }

  function review(ref, choice, name) {
    display(node("h3", "Review mapping"), ...summary(ref, choice, choice.number, name),
      node("p", "This applies to all issues assigned to this user on this connection. " +
        "Ownership can change at the next sync. Issue access stays the same."),
      controls(action("Back", () => check(ref)), action("Save mapping", () => save(ref, choice), "")));
  }

  function changed(ref, title = "Mapping changed") {
    display(node("h3", title),
      node("p", "Check the latest owner before reviewing a new assignment."),
      controls(back(), action("Check saved mapping", () => check(ref))));
  }

  async function startTransfer(ref, known) {
    try {
      const {items, previous} = await lookup(ref, true);
      if (!current()) return;
      if (!identical(previous.owner, known)) return changed(ref);
      choose(ref, items, previous);
    } catch (error) {
      if ([401,403,404].includes(error.status)) return unavailable();
      display(node("h3", "Could not load replacements"),
        controls(back(), action("Check saved mapping", () => check(ref))));
    }
  }

  function reviewTransfer(ref, previous, choice) {
    display(node("h3", "Review reassignment"), ...summary(ref, choice, choice.number, choice.name, previous.owner),
      node("p", "This changes who receives this user's issues on this connection. " +
        "Open tasks need a fresh Linear check. Commitments and issue access stay with their current owners."),
      controls(action("Cancel", () => check(ref)),
        action("Confirm reassignment", () => transfer(ref, previous, choice), "")));
  }

  async function transfer(ref, previous, choice) {
    try {
      const fresh = await refresh(row);
      if (!current() || !fresh.bound) return unavailable();
      const {items, previous:now} = await lookup(ref, true);
      if (!current()) return;
      if (now.review_context !== previous.review_context) return changed(ref, "Review expired");
      if (now.generation !== previous.generation || !identical(now.owner, previous.owner)) return changed(ref);
      const target = items.get(choice.seat_id);
      if (!target || !identical(target, choice) || target.number !== choice.number) {
        return display(node("h3", "Employee access changed"),
          controls(back(), action("Check saved mapping", () => check(ref))));
      }
    } catch { return unavailable(); }
    try {
      await send("PUT", {reference:ref, ...previous, choice}, true);
    } catch (error) {
      if (!current()) return;
      if ([401,403,404].includes(error.status)) return unavailable();
      if (error.status === 409) return changed(ref);
    }
    if (current()) return confirmTransfer(ref, previous, choice);
  }

  async function confirmTransfer(ref, previous, choice) {
    try {
      const {previous:now} = await lookup(ref, true);
      if (!current()) return;
      if (now.review_context !== previous.review_context) return changed(ref, "Review expired");
      if (now.generation === previous.generation && identical(now.owner, previous.owner)) {
        return display(node("h3", "Previous owner still assigned"),
          node("p", "Check the current mapping before starting another review."),
          controls(back(), action("Check saved mapping", () => check(ref))));
      }
      if (now.generation !== previous.generation + 1 || !identical(now.owner, choice)) return changed(ref);
      saved(ref, now.owner, choice);
    } catch (error) {
      if ([401,403,404].includes(error.status)) return unavailable();
      display(node("h3", "Reassignment not confirmed"),
        controls(back(), action("Check saved mapping", () => confirmTransfer(ref, previous, choice))));
    }
  }

  async function check(ref, expected) {
    try {
      const {owner, items} = await lookup(ref);
      if (!current()) return;
      if (owner) return saved(ref, owner, expected);
      if (expected) return display(node("h3", "No mapping saved"),
        node("p", "Check the current employee list before trying again."),
        controls(back(), action("Check employees", () => check(ref))));
      choose(ref, items);
    } catch (error) {
      if (!current()) return;
      if ([401,403,404].includes(error.status)) return unavailable();
      display(node("h3", "Mapping not confirmed"),
        controls(back(), action("Check saved mapping", () => check(ref, expected))));
    }
  }

  async function save(ref, choice) {
    try {
      const fresh = await refresh(row);
      if (!current() || !fresh.bound) return unavailable();
      const {owner, items} = await lookup(ref);
      if (!current()) return;
      if (owner) return saved(ref, owner, choice);
      const now = items.get(choice.seat_id);
      if (now?.number !== choice.number || now.name !== choice.name) {
        return display(node("h3", "Employee access changed"),
          controls(back(), action("Check employees", () => check(ref))));
      }
    } catch { return unavailable(); }
    try {
      await send("PUT", {reference:ref, choice});
    } catch (error) {
      if (!current()) return;
      if ([401,403,404].includes(error.status)) return unavailable();
    }
    if (current()) return check(ref, choice);
  }

  find();
}
