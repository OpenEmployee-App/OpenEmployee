const filters = {open:"Open",late:"Overdue",ended:"Ended",all:"All commitments"};
const labels = {planned:"Planned",communicated:"Promised",fulfilled:"Fulfilled",withdrawn:"Withdrawn"};
const stamp = new Intl.DateTimeFormat(undefined,{year:"numeric",month:"short",day:"numeric",hour:"numeric",minute:"2-digit"});

export function linkedCommitments({api, node, task, current, owner, icon, openRound}) {
  const area = node("section", "", "linked-commitments");
  area.hidden = true;
  area.setAttribute("aria-label", "Open commitments");
  let version = 0;
  async function load(after, moveFocus = false) {
    const request = ++version;
    const active = () => current() && request === version && area.isConnected;
    const params = new URLSearchParams({task:task.id, filter:"open", limit:3});
    if (after) params.set("after", after);
    area.replaceChildren();
    area.setAttribute("aria-busy", "true");
    const heading = node("h4","Checking commitments...");
    heading.tabIndex = -1;
    if (moveFocus) {
      area.append(heading);
      heading.focus();
    }
    try {
      const page = await api("/commitment-board?" + params);
      if (!active()) return;
      if (after && !page.items.length) return load(null,true);
      if (!page.items.length) {
        if (area.contains(document.activeElement)) document.getElementById("refresh-detail").focus();
        area.hidden = true;
        return;
      }
      area.hidden = false;
      const count = page.counts.open;
      heading.textContent = count === 1 ? "Open commitment" : count.toLocaleString() + " open commitments";
      heading.prepend(icon("commitments"));
      const list = node("ul");
      const rounds = new Map((page.round_links || []).map(link => [link.commitment_id, link]));
      for (const item of page.items) {
        const row = node("li"), label = node("strong", item.outcome), seat = owner(item.seat_id);
        label.dir = "auto";
        const late = Date.parse(item.due_at) < Date.parse(page.as_of);
        const time = node("time", (late ? "Overdue" : "Due") + " " + stamp.format(new Date(item.due_at)));
        time.dateTime = item.due_at;
        if (late) time.className = "late";
        row.append(label, node("span", "Owner: " + (seat?.label || seat?.name || "Assigned employee")), time);
        const round = rounds.get(item.id);
        if (round) {
          const progress = node("div", "", "commitment-round");
          const count = round.verified + " of " + round.expected + " verified";
          const status = [round.assignment ? "Part of a team round" : "Team round", count];
          if (round.attention) status.push(round.attention + " need" + (round.attention === 1 ? "s" : "") + " attention");
          if (round.missed) status.push("Deadline missed");
          const view = node("button", "View round", "quiet");
          view.type = "button";
          view.setAttribute("aria-label", "View round for " + item.outcome);
          view.onclick = () => { if (active()) openRound(round.round_id); };
          progress.append(node("span", status.join(" · ")), view);
          row.append(progress);
        }
        list.append(row);
      }
      if (!heading.isConnected) area.append(heading);
      area.append(list);
      const pageButton = (text, cursor) => {
        const button = node("button", text, "quiet");
        button.type = "button";
        button.onclick = () => { if (active()) load(cursor,true); };
        area.append(button);
      };
      if (after) pageButton("First commitments",null);
      if (page.next_after) pageButton("Next commitments",page.next_after);
    } catch (error) {
      if (!active()) return;
      if ([401,403,404].includes(error.status)) {
        if (area.contains(document.activeElement)) document.getElementById("refresh-detail").focus();
        area.hidden = true;
        return;
      }
      area.hidden = false;
      const retry = node("button","Retry commitments","secondary");
      retry.type = "button";
      retry.onclick = () => { if (active()) load(null,true); };
      const message = node("p","Could not check open commitments.");
      message.setAttribute("role","status");
      const hadFocus = area.contains(document.activeElement);
      area.replaceChildren(message,retry);
      if (hadFocus) retry.focus();
    } finally {
      if (active()) area.removeAttribute("aria-busy");
    }
  }
  load(null);
  return area;
}

export function commitmentDesk({byId,node,api,icon,button,empty,avatar,owner,navigate,links,openTask,taskState}) {
  const query = byId("commitment-query"), picker = byId("commitment-owner"), filter = byId("commitment-filter");
  const list = byId("promises"), reminder = byId("view-commitments"), more = byId("more-commitments");
  const count = byId("commitment-count");
  let serial = 0, timer, rows = [], cursor, overdue = 0;

  function summary(page) {
    const item = page?.upcoming[0];
    overdue = page?.counts.late || 0;
    reminder.hidden = !item;
    reminder.replaceChildren();
    reminder.classList.toggle("overdue",overdue > 0);
    if (!item) return;
    const date = new Date(item.due_at);
    const time = node("time", date.toLocaleString(undefined,{month:"short", day:"numeric",hour:"numeric",minute:"2-digit"}));
    time.dateTime = item.due_at;
    time.title = stamp.format(date);
    const label = overdue > 1 ? overdue.toLocaleString() + " overdue" : overdue ? "Overdue" : "Next due";
    reminder.append(icon("commitments"),node("strong",label),node("span",item.outcome),time,icon("next"));
  }
  function linkedWork(item, title) {
    const panel = node("div", "", "promise-work");
    panel.hidden = true;
    panel.id = "promise-work-" + item.id;
    const toggle = button("", () => {
      request++;
      panel.hidden = !panel.hidden;
      toggle.setAttribute("aria-expanded", String(!panel.hidden));
      panel.replaceChildren();
      if (!panel.hidden) showTasks();
    }, "promise-toggle");
    toggle.setAttribute("aria-expanded", "false");
    toggle.setAttribute("aria-controls", panel.id);
    toggle.setAttribute("aria-label", "Linked tasks for " + item.outcome);
    toggle.append(icon("next"), title);
    let request = 0;
    async function showTasks(after, moveFocus = false) {
      const visit = ++request;
      const current = () => visit === request && panel.isConnected && !panel.hidden;
      const query = new URLSearchParams({revision:item.revision});
      if (after) query.set("after", after);
      const loading = node("p", "Checking linked tasks…");
      loading.setAttribute("role", "status");
      loading.tabIndex = -1;
      panel.replaceChildren(loading);
      if (moveFocus) loading.focus();
      try {
        const page = await api("/commitments/" + item.id + "/tasks?" + query);
        if (!current()) return;
        if (page.commitment_id !== item.id || page.revision !== item.revision) throw new Error();
        const tasks = page.items.map(task => {
          const view = button("", () => { if (current()) openTask(task.id); }, "promise-task");
          const seat = owner(task.seat_id);
          view.append(node("bdi",task.title), node("span",seat?.label || seat?.name || "Assigned employee"),
            taskState(task.state),icon("next"));
          return view;
        });
        const stillOpen = ["planned","communicated"].includes(item.state)
          && page.items.some(t => ["closed","done","canceled"].includes(t.state));
        loading.textContent = tasks.length
          ? (stillOpen ? "Linked tasks · Commitment still open" : "Linked tasks")
          : "No linked tasks available to you.";
        panel.append(...tasks);
        if (after) panel.append(button("First tasks", () => showTasks(null,true), "quiet"));
        if (page.next_after) panel.append(button("Next tasks", () => showTasks(page.next_after,true), "quiet"));
        if (moveFocus && loading === document.activeElement) tasks[0]?.focus();
      } catch (error) {
        if (!current()) return;
        if ([401,403,404,409].includes(error.status)) {
          byId("commitments-heading").focus();
          load();
          return;
        }
        loading.textContent = "Could not check linked tasks.";
        const retry = button("Try again", () => showTasks(after,true), "secondary");
        panel.append(retry);
        if (moveFocus && loading === document.activeElement) retry.focus();
      }
    }
    return {toggle, panel};
  }

  function row(item, now) {
    const el = node("li","","due-item"), title = node("strong",item.outcome);
    title.dir = "auto";
    el.tabIndex = -1;
    const seat = owner(item.seat_id), who = node("span","","task-owner");
    if (seat) who.append(avatar(seat));
    who.append(node("span",seat?.label || seat?.name || "Assigned employee"));
    const time = node("time",stamp.format(new Date(item.due_at)));
    time.dateTime = item.due_at;
    const late = ["planned","communicated"].includes(item.state) && Date.parse(item.due_at) < now;
    const badge = node("span",late ? "Overdue" : labels[item.state],"badge");
    badge.dataset.status = late ? "overdue" : item.state;
    if (late) badge.setAttribute("aria-description",labels[item.state]);
    const {toggle, panel} = linkedWork(item, title);
    el.append(toggle,who,time,badge,panel);
    return el;
  }
  function render(page, append) {
    const before = append ? rows.length : 0;
    if (append) {
      const seen = new Set(rows.map(r => r.id));
      if (page.items.some(item => seen.has(item.id)) || !page.items.length ||
          page.counts[filter.value] !== Number(count.dataset.total)) {
        byId("commitments-heading").focus();
        load();
        return;
      }
    }
    rows = append ? rows.concat(page.items) : page.items;
    cursor = page.next_after;
    more.hidden = !cursor;
    more.disabled = false;
    const total = page.counts[filter.value];
    count.dataset.total = String(total);
    count.textContent = total ? (cursor ? rows.length.toLocaleString() + " of " : "") +
      total.toLocaleString() + (total === 1 ? " commitment" : " commitments") + " · Earliest due first" : "";
    for (const opt of filter.options) opt.text = filters[opt.value] + " (" + page.counts[opt.value].toLocaleString() + ")";
    const now = Date.parse(page.as_of);
    list.replaceChildren(...rows.map(item => row(item,now)));
    if (!rows.length) {
      const scoped = query.value.trim() || picker.value;
      list.append(scoped ? empty("No matching commitments","Try another search or employee.",
        button("Clear filters",() => { query.value = picker.value = ""; load(); query.focus(); },"secondary"))
        : empty("No " + (filter.value === "all" ? "" : filters[filter.value].toLowerCase() + " ") + "commitments",
          filter.value === "late" ? "Nothing is past due." : "Promises and deadlines will appear here."));
    }
    list.removeAttribute("aria-busy");
    if (append && [more,document.body].includes(document.activeElement)) list.children[before]?.focus();
  }
  function invalidate() {
    serial++;
    clearTimeout(timer);
    cursor = undefined;
    rows = [];
    more.hidden = true;
    count.textContent = "";
    delete count.dataset.total;
    list.replaceChildren();
    list.removeAttribute("aria-busy");
    for (const opt of filter.options) opt.text = filters[opt.value];
  }
  function load(delay = 0, append = false) {
    if (!append) invalidate();
    const ticket = ++serial, q = query.value.trim(), seat = picker.value;
    const params = new URLSearchParams({filter:filter.value});
    if (q) params.set("q",q);
    if (seat) params.set("seat",seat);
    if (append) params.set("after",cursor);
    more.disabled = true;
    list.setAttribute("aria-busy","true");
    if (!append) count.textContent = "Loading commitments…";
    timer = setTimeout(async () => {
      try {
        const page = await api("/commitment-board?" + params);
        if (ticket !== serial) return;
        if (!seat && !q) { summary(page); links(); }
        render(page,append);
      } catch {
        if (ticket !== serial) return;
        invalidate();
        summary(null);
        links();
        const retry = button("Try again",() => load(),"secondary");
        list.append(empty("Could not load commitments","Refresh to check current access and due dates.",retry));
        if (append && document.activeElement === document.body) retry.focus();
      }
    },delay);
  }
  function update(people,page) {
    invalidate();
    const selected = picker.value;
    picker.replaceChildren(new Option("All employees",""),...people.map(s => new Option(s.label || s.name,s.id)));
    if (people.some(s => s.id === selected)) picker.value = selected;
    summary(page);
    if (!picker.value && !query.value.trim() && filter.value === "open") render(page,false);
    else load();
  }
  function clear() {
    invalidate();
    summary(null);
    picker.replaceChildren();
    filter.value = "open";
    query.value = "";
  }
  query.oninput = () => load(180);
  picker.onchange = filter.onchange = () => load();
  more.onclick = () => load(0,true);
  byId("refresh-commitments").onclick = () => load();
  reminder.onclick = () => {
    query.value = picker.value = "";
    filter.value = "open";
    navigate("commitments");
    load();
    byId("commitments-heading").focus();
  };
  function hideTasks() {
    // Expanded associations need a fresh access check on the next visit.
    for (const toggle of list.querySelectorAll(".promise-toggle[aria-expanded=true]")) toggle.click();
  }
  return {update,clear,hideTasks,late:() => overdue};
}
