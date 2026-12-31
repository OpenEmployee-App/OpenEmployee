import { taskLanes } from "./kanban.js";
import { commitmentDesk } from "./commitments.js";
import { decisionDesk } from "./decisions.js";
import { employeeTools, employeeMcp, revisitMcp } from "./employee-tools.js";
import { computerPanel } from "./computer.js";
import { previewPanel } from "./private-previews.js";
import { relationshipPanel } from "./queue-relationship.js";

const paths = {
  board:"M3 4h18v16H3zM9 4v16m6-16v16",
  collapse:"M3 4h18v16H3zM10 4v16m7-11-3 3 3 3",
  queued:"M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0Z",
  running:"M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM12 6v6h6",
  canceled:"M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM9 9l6 6m0-6-6 6",
  review:"M12 3 2 20h20L12 3ZM12 9v4m0 3v.4",
  approval:"M9 4H6a2 2 0 0 0-2 2v14h16V6a2 2 0 0 0-2-2h-3M9 3h6v4H9zM8 13l3 3 5-5",
  desk:"M9 5h11M9 12h11M9 19h11M3 5l1 1 2-2M3 12l1 1 2-2M3 19l1 1 2-2",
  people:"M15 20v-2a4 4 0 0 0-4-4H7a4 4 0 0 0-4 4v2M12.5 7.5a3.5 3.5 0 1 0-7 0 3.5 3.5 0 1 0 7 0ZM16 4a3.5 3.5 0 0 1 0 7M21 20v-2a4 4 0 0 0-3.5-4",
  knowledge:"M3 5q4-2 9 1 5-3 9-1v14q-4-2-9 1-5-3-9-1zM12 6v14",
  email:"M4 5h16q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V7q0-2 2-2ZM3 7l9 6 9-6",
  commitments:"M5 5h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V7q0-2 2-2ZM7 3v4M17 3v4M3 10h18M8 15l3 3 5-5",
  rounds:"M4 11a8 8 0 0 1 14-4l2 3m0-5v5h-5M20 13a8 8 0 0 1-14 4l-2-3m0 5v-5h5",
  handoffs:"M3 7h17m-4-4 4 4-4 4M21 17H4m4-4-4 4 4 4",
  pulls:"M6 8v8m0-8a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5ZM6 21a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5ZM18 21a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5Zm0-5v-6q0-4-4-4h-2m3-3-3 3 3 3",
  swarms:"M4 6h16M4 12h16M4 18h16M8 6v12m8-12v12",
  studio:"M12 2q0 9-9 10 9 0 9 10 0-10 9-10-9-1-9-10ZM19 2v5m-2.5-2.5h5",
  company:"M3 3v18h18M7 16v-4m5 4V6m5 10V9",
  workers:"M3 12h4l3-8 4 16 3-8h4",
  tools:"M4 6h7m4 0h5M4 12h2m4 0h10M4 18h10m4 0h2M15 6a2 2 0 1 1-4 0 2 2 0 0 1 4 0ZM10 12a2 2 0 1 1-4 0 2 2 0 0 1 4 0ZM18 18a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z",
  local:"M9.5 3h5l.7 2.6 2 .9 2.5-1.1L22 9l-2 2v2l2 2-2.3 3.6-2.5-1.1-2 .9-.7 2.6h-5l-.7-2.6-2-.9-2.5 1.1L2 15l2-2v-2L2 9l2.3-3.6 2.5 1.1 2-.9ZM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0Z",
  sessions:"M5 5l7-3 7 3v7q0 6-7 10-7-4-7-10zM9 12l2 2 4-4",
  enterprise:"M4 21V5l11-3v19m0-12h5v12M2 21h20M8 8h3m-3 4h3m-3 4h3",
  plus:"M5 12h14M12 5v14",close:"M6 6l12 12M18 6 6 18",menu:"M3 6h18M3 12h18M3 18h18",
  search:"M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0Zm-2 5 6 6",
  leave:"M10 4H5q-2 0-2 2v12q0 2 2 2h5M9 12h12m-5-5 5 5-5 5",
  arrow:"M4 12h16m-6-6 6 6-6 6",next:"M9 5l7 7-7 7",eye:"M2 12q10-16 20 0-10 16-20 0ZM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z",
  hide:"M3 3l18 18M9 5q7-2 13 7l-3 4M5 7l-3 5q6 9 14 7M9 10q-1 6 5 5",
  checked:"M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM8 12l3 3 5-6",
  closed:"M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM8 12h8",
  waiting:"M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM12 7v5l3 2",
  empty:"M4 4h16v16H4zM8 9h8m-8 5h4",
};
export function icon(key) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg"), line = document.createElementNS(ns, "path");
  for (const [name, value] of Object.entries({ viewBox:"0 0 24 24", fill:"none", stroke:"currentColor",
    "stroke-linecap":"round","stroke-linejoin":"round","stroke-width":"1.75","aria-hidden":"true",class:"ico" })) svg.setAttribute(name, value);
  line.setAttribute("d", paths[key]);
  svg.append(line);
  return svg;
}
const pages = [
  ["Work", [["desk","Tasks"],["review","Review inbox"],["commitments","Commitments"],["handoffs","Handoffs"],["pulls","Pull requests"],["swarms","Swarms"]]],
  ["Team", [["people","AI employees"],["rounds","Team rounds"],["studio","Role studio"],["knowledge","Knowledge"]]],
  ["Manage", [["company","Company usage"],["workers","Worker usage"],["tools","Tools & models"],["local","Administration"],["enterprise","Enterprise"]]]
];
const pageTitles = new Map([...pages.flatMap(([,items]) => items), ["sessions","My sign-ins"]]);
const states = { queued:"Queued",running:"In progress",waiting_approval:"Approval needed",waiting:"Waiting",
  needs_reconciliation:"Check result",done:"Done",closed:"Closed",canceled:"Canceled" };
const stateIcons = { queued:"queued",running:"running",waiting_approval:"approval",waiting:"waiting",
  needs_reconciliation:"review",done:"checked",closed:"closed",canceled:"canceled" };
const readable = value => value.replace(/[_-]+/g," ").replace(/^./, s => s.toUpperCase());
const initials = name => name.trim().split(/\s+/).slice(0,2).map(part => Array.from(part)[0]).join("").toUpperCase();
const stamp = new Intl.DateTimeFormat(undefined,{month:"short",day:"numeric"});
const clock = new Intl.DateTimeFormat(undefined,{hour:"numeric",minute:"2-digit"});
const helpClock = new Intl.DateTimeFormat(undefined, {hour:"numeric",minute:"2-digit",timeZoneName:"short"});
export function employeeHelp(node, help) {
  const note = node("span","","employee-help");
  const row = node("span","","help-status");
  const name = node("bdi",help.name);
  if (help.state === "completed") {
    if (help.replies > 1) row.append(help.replies + " replies to review");
    else row.append(name," replied");
  } else {
    if (help.state === "accepted") row.append(name," accepted");
    else row.append("Asked ",name);
    if (help.pending > 1) row.append(" · " + help.pending + " open");
    if (help.replies) row.append(" · " + help.replies + (help.replies === 1 ? " reply" : " replies"));
  }
  note.append(row);
  if (help.expires_at) {
    const cutoff = new Date(help.expires_at);
    const time = node("time", "Expires " + stamp.format(cutoff) + ", ");
    time.append(node("span",helpClock.format(cutoff)));
    time.dateTime = help.expires_at;
    note.append(" ",time);
  }
  return note;
}
function when(raw) {
  const date = new Date(raw);
  if (!Number.isFinite(+date)) return "";
  return date.toDateString() === new Date().toDateString() ? clock.format(date) : stamp.format(date);
}
export function workspace({ byId, node, api, inspect, report, message, refresh, setup, discovery, navigate, assign, disconnect, dismiss, onSpace, showHandoffs, showRound, loadAccess }) {
  const nav = byId("desk-views"), work = document.querySelector(".work-grid"), finder = byId("search-dialog");
  const rail = byId("rail"), menu = byId("menu"), shade = byId("rail-shade");
  const small = matchMedia("(max-width: 850px)");
  const isWork = key => ["desk","review","people","rounds","handoffs","commitments","studio","tools","enterprise","swarms"].includes(key);
  const button = (text, fn, cls = "") => {
    const b = node("button", text, cls);
    b.type = "button";
    b.onclick = fn;
    return b;
  };
  let tasks = [], seats = [], owners = new Map(), next, filter = "all", version = 0;
  const commitments = commitmentDesk({byId,node,api,icon,button,empty,avatar,owner:id => owners.get(id),navigate,links,openTask,taskState});
  const decisions = decisionDesk({byId,node,api,icon,button,empty,avatar,owner:id => owners.get(id),
    inspect:(id,panel) => inspect(id,panel).catch(report), showTasks:() => openFilter("review"), showHandoffs, showRound});
  let totals, counts, listSnapshot, searchTimer, quickTimer, quickVersion = 0;
  let view = "desk", name = "", access = {}, admin = false, active = false;
  let pendingBudget;
  let layout = "list";
  // Browser history gets an opaque handle only. Keep the mapping in this
  // signed-in page, never a task title, query, employee ID or credential.
  const visits = new Map();
  let restoring = false;
  function remember(key, task = null, replace = false) {
    if (!active || restoring) return;
    const current = visits.get(history.state?.desk);
    if (current?.key === key && current.task === task) return;
    const desk = crypto.getRandomValues(new Uint32Array(4)).join("-");
    const url = new URL(location.href);
    url.searchParams.delete("task");
    try {
      const method = replace || !current || current.task ? "replaceState" : "pushState";
      history[method]({desk},"",url);
      visits.set(desk,{key,task});
      if (visits.size > 150) visits.delete(visits.keys().next().value);
    } catch { /* Browsers can limit history updates. Keep the desk usable. */ }
  }
  window.addEventListener("popstate",event => {
    if (!active) return;
    const entry = visits.get(event.state?.desk);
    const key = entry && available(entry.key) ? entry.key : "desk";
    const task = byId("task-dialog");
    // Browser Back must not discard an unfinished setup or assignment.
    if (document.querySelector("dialog[open]:not(#task-dialog)")) {
      remember(view,null,true);
      return;
    }
    restoring = true;
    try {
      sidebar(false);
      if (task.open) task.close();
      if (view !== key) {
        navigate(key);
        if (key === "desk") search();
        const heading = document.querySelector('[data-space="' + key + '"] h1');
        if (heading) { heading.tabIndex = -1; heading.focus({preventScroll:true}); }
        else nav.querySelector("[aria-current]")?.focus({preventScroll:true});
      }
      if (entry?.task && key === entry.key) inspect(entry.task).catch(report);
    } finally { restoring = false; }
    if (!entry || entry.key !== key) remember(key,null,true);
  });
  const collapse = byId("collapse-rail");
  function compact(enable) {
    document.body.classList.toggle("compact",enable);
    collapse.setAttribute("aria-expanded",String(!enable));
    collapse.title = enable ? "Expand sidebar" : "Collapse sidebar";
    collapse.setAttribute("aria-label",collapse.title);
  }
  collapse.onclick = () => compact(!document.body.classList.contains("compact"));
  collapse.append(icon("collapse"));
  function sidebar(open) {
    shade.hidden = !open;
    rail.classList.toggle("is-open", open);
    rail.inert = active && small.matches && !open;
    byId("main").inert = open;
    menu.setAttribute("aria-expanded", String(open));
    if (open) nav.querySelector("[aria-current]")?.focus();
  }
  small.addEventListener("change", () => {
    // The menu can already have been opened after the narrow layout appeared.
    if (!small.matches || shade.hidden) sidebar(false);
  });
  menu.onclick = () => sidebar(true);
  shade.onclick = () => { sidebar(false); menu.focus(); };
  const toolPanels = ["models","mail","packages","mcp","web-search"];
  const hasTools = () => toolPanels.some(id => byId(id)?.hidden === false);
  const hasStudio = () => admin || access.local_tools || access.teams?.length ||
    !byId("qualification").hidden || !byId("onboarding").hidden;
  function available(key) {
    switch (key) {
      case "company": return access.company_usage;
      case "workers": return access.teams?.length;
      case "handoffs": return admin || access.teams?.length;
      case "local": return access.local_tools;
      case "pulls": return access.pull_reviews;
      case "swarms": return admin || access.teams?.length;
      case "tools": return hasTools();
      case "studio": return hasStudio() || byId("shared-interviews")?.dataset.available === "true";
      case "enterprise": return !!byId("administration");
      default: return true;
    }
  }
  function highlight() {
    const section = view;
    byId("account").toggleAttribute("data-current", view === "sessions");
    byId("section-name").textContent = name || "Workspace";
    // An access-ended page can outlast its navigation link.
    byId("page-name").textContent = (section === "enterprise" && byId("administration")?.dataset.pageTitle)
      || pageTitles.get(section) || "Workspace";
    for (const item of nav.querySelectorAll("button")) {
      const current = item.dataset.view === section;
      item.setAttribute("aria-pressed", String(current));
      if (current) {
        item.setAttribute("aria-current", "page");
      } else item.removeAttribute("aria-current");
    }
  }
  function go(key) {
    if (key !== "desk") return navigate(key);
    openFilter("all");
  }
  function openFilter(scope) {
    navigate("desk");
    filter = scope;
    byId("task-search").value = byId("filter-owner").value = "";
    search();
    currentFilter().focus({preventScroll:true});
  }
  function links() {
    if (!active) return;
    // An invitation opens the shared interview, not the ordinary role editor.
    document.querySelector(".studio-actions").hidden = !hasStudio();
    byId("role-browse").hidden = !hasStudio();
    // Permission and setup reads finish independently. Keep existing buttons
    // attached so the link under a keyboard or pointer action cannot vanish.
    const focused = nav.contains(document.activeElement) ? document.activeElement : null;
    const existing = new Map([...nav.children].map(n => [n.dataset.view || n.textContent, n]));
    const next = [];
    for (const [group, items] of pages) {
      const visible = items.filter(([key]) => available(key));
      if (!visible.length) continue;
      next.push(existing.get(group) || node("div", group, "rail-label"));
      for (const [key, defaultTitle] of visible) {
        const title = (key === "enterprise" && byId("administration")?.dataset.pageTitle) || defaultTitle;
        const link = existing.get(key) || button("", () => go(key));
        if (link.dataset.title !== title) {
          link.title = title;
          link.setAttribute("aria-label",title);
          Object.assign(link.dataset, {view:key,group,title});
          link.replaceChildren(icon(key),node("span", title));
        }
        if (key === "commitments") {
          link.querySelector(".nav-count")?.remove();
          link.removeAttribute("aria-description");
          const count = commitments.late();
          if (count) {
            const badge = node("span", String(count), "nav-count");
            badge.setAttribute("aria-hidden","true");
            link.setAttribute("aria-description",count + " overdue commitments");
            link.append(badge);
          }
        }
        next.push(link);
      }
    }
    // The page list has a fixed order. Remove revoked links before filling
    // the gaps, without detaching or reordering the surviving buttons.
    for (const el of existing.values()) if (!next.includes(el)) el.remove();
    next.forEach((el,i) => {
      if (el.parentNode !== nav) nav.insertBefore(el,nav.children[i] || null);
    });
    highlight();
    nav.hidden = false;
    if (focused) {
      if (focused.isConnected) focused.scrollIntoView({block:"nearest"});
      else (nav.querySelector("[aria-current]") || nav.querySelector("button"))?.focus();
    }
  }
  const observer = new MutationObserver(links);
  for (const id of [...toolPanels,"qualification","onboarding"]) {
    const panel = byId(id);
    if (panel) observer.observe(panel, {attributes:true,attributeFilter:["hidden"]});
  }
  function show(key) {
    pendingBudget = null;
    remember(key);
    if (view === "commitments" && key !== view) commitments.hideTasks();
    if (key !== "people") {
      for (const panel of byId("seats").querySelectorAll(".relationship-panel[open],.mcp-tools[open],.employee-tools[open],.private-previews[open]")) panel.open = false;
    }
    if (view !== key) byId("notice").replaceChildren();
    view = key;
    sidebar(false);
    for (const panel of document.querySelectorAll("[data-space]")) panel.hidden = panel.dataset.space !== key;
    work.hidden = !active || !isWork(key);
    decisions.show(key === "review");
    highlight();
    window.scrollTo({top:0});
    onSpace(key);
  }
  function identify(identity) {
    name = identity.company || "";
    admin = identity.admin;
    byId("retired-employees").hidden = !admin;
    const user = identity.name || (admin ? "Administrator" : "My account");
    byId("initials").textContent = initials(user);
    byId("account-name").textContent = user;
    byId("account").setAttribute("aria-label",user + ", My sign-ins");
    byId("account-kind").textContent = admin ? "Administrator" : "Employee";
    links();
  }
  function signedIn(value) {
    active = value;
    document.body.classList.toggle("signed-out", !value);
    document.querySelector(".topline").hidden = document.querySelector(".account-bar").hidden = !value;
    document.querySelector(".rail-tools").hidden = !value;
    document.querySelector(".signin-layout").hidden = value;
    sidebar(false);
    if (value) { links(); show("desk"); }
  }
  function avatar(seat) {
    const glyph = node("span", initials(seat.name), "avatar");
    glyph.setAttribute("aria-hidden","true");
    glyph.dataset.tone = String(Array.from(seat.id).reduce((n,c) => n + c.charCodeAt(0),0) % 6);
    return glyph;
  }
  function empty(title, note, action) {
    const box = node("li", "", "empty-state");
    box.append(icon("empty"),node("strong", title),node("span",note));
    if (action) box.append(action);
    return box;
  }
  function taskState(state) {
    const badge = node("span", states[state] || readable(state), "task-status");
    badge.dataset.status = state;
    if (stateIcons[state]) badge.prepend(icon(stateIcons[state]));
    return badge;
  }
  const taskFilters = { all:"All tasks", open:"Open", waiting:"Waiting", review:"Needs review", done:"Done or closed", canceled:"Canceled" };
  const shortFilters = { all:"All", review:"Review", done:"Done/closed" };
  const taskFeedback = node("p", "", "visually-hidden");
  taskFeedback.setAttribute("role", "status");
  taskFeedback.setAttribute("aria-atomic", "true");
  byId("list-view").before(taskFeedback);
  const columns = taskLanes({root:byId("board-view"), node, api, button, taskButton, feedback:taskFeedback,
    reload:focus => { search(); if (focus) currentFilter().focus(); }});
  let returnRow, pendingRow;
  function openTask(id, index, lane) {
    returnRow = index === undefined ? null : {id, index, lane};
    inspect(id).catch(report);
  }
  function currentFilter() {
    if (byId("task-layout").hidden) return byId("refresh");
    return byId("task-tabs").querySelector("[aria-pressed=true]") || byId("task-search");
  }
  function restoreRow(origin) {
    if (!origin || !active || view !== "desk" || document.querySelector("dialog[open]")) return;
    const list = byId(layout === "list" ? "tasks" : "board-view");
    if (list.hasAttribute("aria-busy")) {
      const anchor = currentFilter();
      anchor.focus();
      pendingRow = {...origin, anchor};
      return;
    }
    if (layout === "board") {
      (columns.restore(origin) || currentFilter()).focus();
      return;
    }
    const index = tasks.findIndex(task => task.id === origin.id);
    const replacement = list.children[index >= 0 ? index : Math.min(origin.index, tasks.length - 1)];
    (replacement?.querySelector(".task-row") || currentFilter()).focus();
  }
  function taskControls() {
    highlight();
    byId("list-view").hidden = layout !== "list";
    byId("board-view").hidden = layout !== "board";
    const toolbar = byId("task-tabs").parentElement, layouts = byId("task-layout");
    const firstVisit = layout === "list" && totals?.all === 0 && counts?.all === 0
      && filter === "all" && !byId("task-search").value && !byId("filter-owner").value;
    if (firstVisit && (toolbar.contains(document.activeElement) || layouts.contains(document.activeElement))) {
      byId("refresh").focus({preventScroll:true});
    }
    toolbar.hidden = layouts.hidden = firstVisit;
    for (const option of byId("task-layout").children) {
      option.setAttribute("aria-pressed",String(option.dataset.layout === layout));
    }
    for (const tab of byId("task-tabs").children) {
      const key = tab.dataset.filter;
      tab.setAttribute("aria-pressed", String(key === filter));
      const count = counts?.[key].toLocaleString();
      tab.lastChild.textContent = count || "";
      tab.toggleAttribute("data-pending", key === "review" && counts?.review > 0);
      tab.setAttribute("aria-label", count ? taskFilters[key] + ", " + count : taskFilters[key]);
    }
  }
  function showHelp(control, help) {
    const title = control.querySelector(".row-title");
    title.querySelector(".employee-help")?.remove();
    const note = help ? employeeHelp(node,help) : null;
    if (note) title.append(note);
    control.setAttribute("aria-description",control.dataset.description + (note ? " " + note.textContent + "." : ""));
  }
  function syncHelp(task) {
    const row = (layout === "board" ? columns.tasks() : tasks).find(item => item.id === task.id);
    if (row?.state !== "waiting") return;
    row.employee_help = row.revision === task.revision && row.seat_id === task.seat_id
      && task.state === "waiting" ? task.employee_help : undefined;
    const control = byId(layout === "board" ? "board-view" : "tasks").querySelector('[data-task="' + row.id + '"]');
    if (control) showHelp(control,row.employee_help);
  }
  function taskButton(task,index,lane) {
    const b = button("", () => openTask(task.id,index,lane), lane ? "task-card" : "task-row");
    b.setAttribute("aria-haspopup","dialog");
    b.setAttribute("aria-controls","task-dialog");
    const seat = owners.get(task.seat_id);
    const who = node("span","","task-owner");
    if (seat) who.append(avatar(seat));
    const owner = seat?.label || seat?.name || "Assigned employee";
    who.append(node("span",owner));
    who.title = owner;
    const title = node("span","","row-title");
    title.dataset.status = task.state;
    const label = node("span",task.title);
    label.dir = "auto";
    title.append(label);
    const time = node("time",when(task.updated_at));
    time.dateTime = task.updated_at;
    time.title = "Updated " + new Date(task.updated_at).toLocaleString();
    const badge = taskState(task.state);
    b.setAttribute("aria-label",task.title);
    b.dataset.task = task.id;
    b.dataset.description = badge.textContent + ". Assigned to " + owner + ". " + time.title + ".";
    if (lane) {
      b.append(title);
      if (lane === "review" || lane === "finished") b.append(badge);
      const meta = node("span","","card-meta");
      meta.append(who,time);
      b.append(meta);
    } else b.append(title,who,badge,time,icon("next"));
    showHelp(b,task.employee_help);
    return b;
  }
  function renderTasks() {
    taskControls();
    const list = byId("tasks");
    byId("more-tasks").hidden = !next;
    list.replaceChildren(...tasks.map((task,index) => {
      const row = node("li");
      row.append(taskButton(task,index));
      return row;
    }));
    if (!tasks.length) list.append(emptyTasks());
  }
  function emptyTasks() {
    const filtered = byId("task-search").value || byId("filter-owner").value;
    if (!filtered && !totals.all && filter === "all") return firstTask();
    if (filter === "review" && !filtered) {
      return empty("No tasks need review", "Approvals and unconfirmed results will appear here.");
    }
    return empty("No matching tasks", "Try another name or status.", button("Clear filters", () => {
      filter = "all"; byId("task-search").value = byId("filter-owner").value = ""; search();
      (byId("task-layout").hidden ? byId("refresh") : byId("task-search")).focus();
    }, "secondary"));
  }
  function firstTask() {
    const start = node("li", "", "first-task");
    const choices = seats.filter(seat => seat.can_assign && !changedEmployees.has(seat));
    const directory = button("View AI employees", () => navigate("people"), "secondary");
    start.append(icon("desk"), node("h2", "No tasks yet"));
    if (!choices.length) {
      const setup = button("Add an AI employee", () => byId("add-worker").click(), "offer-setup");
      setup.hidden = byId("add-worker").hidden;
      start.append(node("p", "New assignments will appear here."), setup, directory);
      return start;
    }
    start.append(node("p", "Choose an AI employee to assign your first task."));
    const list = node("div", "", "first-choices");
    for (const seat of choices.slice(0,3)) {
      const pick = button("", () => assign(seat.id), "secondary");
      const status = mode(seat);
      pick.append(avatar(seat), identity(seat), status, icon("next"));
      pick.setAttribute("aria-label", "Assign task to " + (seat.label || seat.name));
      pick.setAttribute("aria-description", readable(seat.role) + ". " + status.textContent + ".");
      pick.setAttribute("aria-haspopup", "dialog");
      list.append(pick);
    }
    start.append(list);
    if (choices.length > list.childElementCount) start.append(directory);
    return start;
  }
  function showOwner(id) {
    navigate("desk");
    byId("task-search").value = ""; byId("filter-owner").value = id; filter = "all";
    search();
    byId("filter-owner").focus();
  }
  function identity(seat, description) {
    const el = node("span","","person-name");
    const text = node("strong",seat.name);
    text.dir = "auto";
    if (seat.reference) text.append(node("span",seat.reference,"employee-ref"));
    el.append(text,node("small",description || readable(seat.role)));
    return el;
  }
  function mode(seat) {
    const labels = { shadow:"Shadow",replay:"Practice",supervised:"Supervised",autonomous:"Autonomous" };
    const tag = node("span", seat.retired_until ? "Retired" : seat.disabled ? "Disabled" : seat.release_pending ? "Awaiting approval" : seat.paused ? "Paused" : labels[seat.mode] || readable(seat.mode), "badge");
    if (seat.disabled || seat.paused || seat.release_pending) tag.classList.add("paused");
    return tag;
  }
  const control = byId("employee-control");
  async function checkHandoff(seat, revision, box, action, ready) {
    const current = () => active && control.open && box.isConnected;
    box.setAttribute("role", "status");
    box.textContent = "Checking open work…";
    try {
      const info = await api("/workspaces/" + encodeURIComponent(seat.id) + "/handoff");
      if (!current()) return;
      if (revision !== info.control_revision || changedEmployees.has(seat)) {
        box.textContent = "Employee settings changed. Refresh the directory and review again.";
        return;
      }
      box.replaceChildren();
      const quantity = (count, label) => count ? count + " " + label + (count === 1 ? "" : "s") : "";
      function line(label, items) {
        const value = items.filter(Boolean).join(" · ");
        if (!value) return;
        const row = node("div");
        row.append(node("span", label), node("strong", value));
        box.append(row);
      }
      line("Open work", [quantity(info.open_tasks, "task"), quantity(info.open_commitments, "commitment"),
        !info.open_tasks && !info.open_commitments && "None"]);
      line("Retained", [quantity(info.package_pins, "package"), quantity(info.shared_files, "shared file")]);
      line(action === "resume" ? "Access" : "Access ending", [
        quantity(info.preview_services, "preview"), quantity(info.host_grants, "host grant")]);
      if (info.pending_effects) {
        box.append(node("p", "Check pending results before continuing.", "notice error"));
        if (action === "retire") return;
      }
      ready();
    } catch {
      if (current()) box.textContent = "Could not verify open work. Refresh the directory and check your access.";
    }
  }
  function confirmPause(seat) {
    const verb = seat.paused ? "Resume" : "Pause";
    const heading = node("h2", verb + " " + (seat.label || seat.name) + "?");
    heading.id = "employee-action";
    const cancel = button("Cancel", () => control.close(), "secondary");
    const notice = node("p", "", "notice error");
    notice.setAttribute("role","alert");
    const actions = node("div", "", "person-actions");
    const confirm = button(verb + " work", async () => {
      confirm.disabled = cancel.disabled = true;
      const current = () => control.open && confirm.isConnected;
      let saved = false;
      try {
        await api("/seats/" + seat.id + "/pause", {method:"POST", body:JSON.stringify({
          paused:!seat.paused, expected_revision:seat.control_revision
        })});
        saved = true;
        if (current()) await refresh();
        if (!current()) return;
        control.close();
        message((seat.label || seat.name) + (seat.paused ? " resumed." : " paused."));
        const updated = byId("seats").querySelector('[data-worker="' + seat.id + '"] .employee-toggle');
        (updated || byId("employee-filter")).focus();
      } catch (error) {
        if (!current()) return;
        notice.textContent = saved ? "Change saved. Refresh the directory to see the new status."
          : error.status === 409 ? "This employee’s status or settings changed. Refresh the directory and review again."
          : error.status === 403 ? "You no longer have permission to make this change."
          : "Could not confirm the change. Refresh the directory before trying again.";
        cancel.textContent = "Close";
        cancel.disabled = false;
        cancel.focus();
      }
    });
    actions.append(cancel, confirm);
    const who = node("div","","person-actions");
    who.append(avatar(seat), identity(seat), mode(seat));
    control.replaceChildren(who, heading, node("p", seat.paused
      ? "Queued work can start again under current permissions. Paused notification connections need to be restarted separately."
      : "The employee will stop taking work from the queue. Tasks and commitments stay open. Actions already sent may still finish."),
      node("p", seat.paused ? "Check any uncertain results before resuming."
        : "Connected event notifications will pause and queued notifications will be canceled.", "control-hint"), notice, actions);
    control.showModal();
    if (seat.paused && seat.can_inspect_workspace) {
      const box = node("div", "", "handoff-summary");
      notice.before(box);
      confirm.disabled = true;
      checkHandoff(seat, seat.control_revision, box, "resume", () => { confirm.disabled = false; });
    }
    cancel.focus();
  }
  control.oncancel = event => { if (control.querySelector("button:disabled:first-child")) event.preventDefault(); };
  control.onclose = () => { if (!control.open) control.replaceChildren(); };
  byId("refresh-people").onclick = async event => {
    const trigger = event.currentTarget;
    trigger.disabled = true;
    try { await refresh(); } catch (error) { if (active) report(error); }
    finally { trigger.disabled = false; }
  };
  // Retire controls on this roster snapshot until the directory is reloaded.
  // A computer check can report a change, but cannot issue new permissions.
  const changedEmployees = new WeakMap();
  const toolWrites = new Map();
  function retirementRow(seat, invalidate) {
    const row = node("div", "", "employee-control-row employee-retirement");
    const restoring = !!seat.retired_until;
    if (!seat.retirement_revision) {
      row.append(node("span", "Restore unavailable. Check Computer status for details."));
      return row;
    }
    const who = seat.label || seat.name;
    const verb = restoring ? "Restore" : "Retire";
    const trigger = button(verb, review, restoring ? "secondary" : "secondary retire-trigger");
    trigger.setAttribute("aria-label", verb + " " + who);
    trigger.setAttribute("aria-haspopup", "dialog");
    const deadline = restoring && new Date(seat.retired_until).toLocaleString(undefined, {
      dateStyle:"medium", timeStyle:"short"
    });
    row.append(node("span", restoring ? "Restore before " + deadline + "." : "Stop work and disable access."), trigger);
    function review() {
      const current = () => active && view === "people" && row.isConnected && !changedEmployees.has(seat);
      if (!current() || control.open) return;
      const person = node("div", "", "person-actions");
      person.append(avatar(seat), identity(seat), mode(seat));
      const title = node("h2", restoring ? "Restore employee?" : "Retire employee?");
      title.id = "employee-action";
      const detail = node("p", restoring
        ? "The employee returns paused. Review open work and permissions before resuming. Previous computer grants and previews stay off."
        : "Work stops. Tasks and commitments stay open. Computer access and previews end. Shared files keep their own expiry dates.");
      const box = node("div", "", "handoff-summary");
      const alert = node("p", "", "notice error");
      alert.setAttribute("role","alert");
      const name = node("input");
      name.autocomplete = "off";
      name.spellcheck = false;
      const actions = node("div", "", "person-actions");
      const cancel = button("Cancel", () => control.close(), "secondary");
      const confirm = button(restoring ? "Restore paused" : "Retire employee", save, restoring ? "" : "retire-confirm");
      actions.append(cancel, confirm);
      control.replaceChildren(person, title, box, detail);
      const days = node("input");
      let checked = false;
      confirm.disabled = true;
      function validate() {
        confirm.disabled = !checked || (!restoring && (name.value !== seat.name || !days.validity.valid));
      }
      if (!restoring) {
        days.type = "number";
        days.inputMode = "numeric";
        days.min = "1";
        days.max = "730";
        days.required = true;
        days.value = "30";
        const duration = node("label", "", "retire-days");
        const caption = node("span", "Restore window (days)");
        const hint = node("small", "1–730 days. Default: 30 days.");
        duration.append(caption, days, hint);
        control.append(duration);
        days.oninput = () => {
          days.setAttribute("aria-invalid", String(!days.validity.valid));
          hint.textContent = days.validity.valid ? "1–730 days. Default: 30 days." : "Enter a whole number from 1 to 730.";
          validate();
        };
        const label = node("label", "Type " + seat.name + " to confirm", "retire-name");
        label.append(name);
        control.append(label);
        name.oninput = validate;
      }
      control.append(alert, actions);
      control.showModal();
      checkHandoff(seat, seat.retirement_revision, box, restoring ? "restore" : "retire", () => {
        checked = true;
        validate();
      });
      (restoring ? cancel : name).focus();
      async function save() {
        if (confirm.disabled || cancel.disabled || !control.open || !confirm.isConnected) return;
        if (!checked || (!restoring && (name.value !== seat.name || !days.validity.valid))) return;
        cancel.disabled = confirm.disabled = name.disabled = days.disabled = true;
        const visible = () => active && control.open && confirm.isConnected;
        let saved = false;
        try {
          if (!current()) throw {status:409};
          const review = {seat_id:seat.id,confirm_name:seat.name,expected_revision:seat.retirement_revision};
          await api("/workspaces/" + encodeURIComponent(seat.id) + (restoring ? "/restore" : "/archive"),
            {method:"POST",body:JSON.stringify(restoring ? {review} : {review,days:days.valueAsNumber})});
          saved = true;
          if (!visible()) return;
          await refresh();
          if (!visible()) return;
          control.close();
          message(who + (restoring ? " restored and paused." : " retired."));
          const target = byId("seats").querySelector('[data-worker="' + seat.id + '"] .employee-manage');
          (target || byId("employee-filter")).focus();
        } catch (error) {
          if (!visible()) return;
          if (row.isConnected) invalidate(null);
          alert.textContent = saved ? "Change saved. Refresh the directory to see the current status."
            : [401,403,404].includes(error.status) ? "Access changed. Refresh the directory to check your permissions."
            : error.status === 409 ? "Change blocked. Refresh the directory and check for pending results or a status change."
            : "The change could not be confirmed. Refresh the directory to check the current status.";
          confirm.remove();
          cancel.textContent = "Close";
          cancel.disabled = false;
          cancel.onclick = () => { control.close(); byId("refresh-people").focus(); };
          cancel.focus();
        }
      }
    }
    return row;
  }
  function visibilityPanel(seat) {
    const panel = node("details","","directory-access");
    const title = node("summary",seat.directory_visible ? "Directory · Company" : "Directory · Team only");
    const text = node("p",seat.directory_visible
      ? "Everyone in the company can find this employee. Hiding the profile keeps it visible to this team and administrators."
      : "Only this team and administrators can find this employee. Listing the profile makes it visible across the company.");
    const access = node("p",seat.company_requests
      ? "Any verified employee can still assign work. Hiding this profile does not revoke access."
      : "Assignment still requires permission. Changing visibility does not share tasks or files.");
    const notice = node("p","","notice error");
    notice.setAttribute("role","alert");
    const save = button(seat.directory_visible ? "Limit to this team" : "List for the company",async () => {
      if (save.disabled || changedEmployees.has(seat)) return;
      save.disabled = true;
      let saved = false;
      try {
        await api("/seats/" + seat.id + "/directory", {method:"POST",body:JSON.stringify({
          visible:!seat.directory_visible,expected_revision:seat.control_revision
        })});
        saved = true;
        if (!active || !panel.isConnected) return;
        await refresh();
        if (!active || view !== "people") return;
        const updated = byId("seats").querySelector('[data-worker="' + seat.id + '"] .directory-access summary');
        (updated || byId("employee-filter")).focus();
        message("Directory visibility updated. Assignment rights are unchanged.");
      } catch (error) {
        if (!active || !panel.isConnected) return;
        notice.textContent = saved ? "Visibility saved. Refresh the directory to see the change."
          : error.status === 409 ? "The employee's settings changed. Refresh the directory before deciding."
          : [401,403,404].includes(error.status) ? "Access changed. Refresh the directory."
          : "Could not confirm the change. Refresh the directory before trying again.";
        title.focus();
      }
    },"secondary");
    panel.append(title,text,access,save,notice);
    return panel;
  }
  function routingPanel(seat) {
    const panel = node("details", "", "queue-panel"), form = node("form");
    const title = node("summary", "Team queue · " + (seat.route_limit ? "Up to " + seat.route_limit + " open" : "Off"));
    const toggle = node("input"), label = node("label", "Accept team queue tasks");
    toggle.type = "checkbox";
    toggle.checked = Boolean(seat.route_limit);
    label.prepend(toggle);
    const limit = node("input"), settings = node("label", "Open task limit");
    limit.type = "number";
    limit.min = 1;
    limit.max = 100;
    limit.required = true;
    limit.value = seat.route_limit || 5;
    settings.append(limit);
    const explain = node("small", "Only teammates who can assign work to this employee can use the queue. All unfinished tasks count toward this limit. Direct assignments are still available.");
    const save = node("button","Save queue settings","secondary");
    const alert = node("p","","notice error");
    alert.setAttribute("role","alert");
    const sync = () => {
      settings.hidden = limit.disabled = !toggle.checked;
      save.disabled = (toggle.checked ? Number(limit.value) : 0) === seat.route_limit;
    };
    form.oninput = sync;
    sync();
    form.onsubmit = async event => {
      event.preventDefault();
      if (save.disabled || changedEmployees.has(seat)) return;
      alert.textContent = "";
      const max_open = toggle.checked ? Number(limit.value) : 0;
      save.disabled = toggle.disabled = limit.disabled = true;
      let saved = false;
      try {
        await api("/seats/" + seat.id + "/routing",{method:"PUT",body:JSON.stringify({
          expected_revision:seat.control_revision, max_open
        })});
        saved = true;
        if (!active || !panel.isConnected) return;
        await refresh();
        if (!active || view !== "people") return;
        message((seat.label || seat.name) + (max_open ? " can receive team queue tasks." : " left the team queue."));
        (byId("seats").querySelector('[data-worker="' + seat.id + '"] .queue-panel summary') || byId("employee-filter")).focus();
      } catch (error) {
        if (!active || !panel.isConnected) return;
        alert.textContent = saved ? "Settings saved. Refresh to see the new limit."
          : error.status === 409 ? "Settings changed. Refresh and review the current limit."
          : "Could not confirm the settings. Refresh the employee list before trying again.";
        title.focus();
      }
    };
    form.append(label,settings,explain,alert,save);
    panel.append(title,form);
    return panel;
  }
  function directoryState(seat) {
    const s = changedEmployees.has(seat) ? changedEmployees.get(seat) : seat;
    if (!s) return "unknown";
    return s.retired_until ? "retired" : s.disabled ? "disabled" : s.release_pending ? "pending" : s.paused ? "paused" : "active";
  }
  function employeeCount(visible, filtered) {
    const counts = {active:0,paused:0,pending:0,retired:0,disabled:0,unknown:0};
    for (const seat of seats) counts[directoryState(seat)]++;
    const summary = [counts.active + " active", counts.paused + " paused"];
    if (counts.pending) summary.push(counts.pending + " awaiting approval");
    if (counts.retired) summary.push(counts.retired + " retired");
    if (counts.disabled) summary.push(counts.disabled + " disabled");
    if (counts.unknown) summary.push(counts.unknown + " to refresh");
    byId("employee-count").textContent = filtered
      ? visible.length + " of " + seats.length + " shown" : summary.join(" · ");
  }
  const employeePageSize = 24;
  const expanded = new Set();
  let employeePage = 0;
  function changeDirectoryPage(change) {
    employeePage += change;
    employees();
    byId("directory-heading").focus({preventScroll:true});
    window.scrollTo({top:0});
  }
  byId("previous-employees").onclick = () => changeDirectoryPage(-1);
  byId("next-employees").onclick = () => changeDirectoryPage(1);
  function revealEmployee(id) {
    const search = byId("employee-search");
    const seat = owners.get(id);
    navigate("people");
    if (!seat) {
      message("This employee is no longer in your directory.", true);
      search.focus();
      return;
    }
    byId("employee-filter").value = "all";
    search.value = seat.name;
    employees(id);
    const row = byId("seats").querySelector('[data-worker="' + CSS.escape(id) + '"]');
    const target = row?.querySelector(".employee-manage") || row?.querySelector("button") || search;
    target.focus();
    target.scrollIntoView({block:"center"});
  }
  // Search only the public duties of the exact packaged role version.
  // A company can reuse a role ID for a different, private job.
  let duties, dutyRequest;
  async function searchDuties() {
    const search = byId("employee-search");
    if (duties || dutyRequest || !search.value.trim()) return;
    const pending = dutyRequest = api("/role-templates");
    try {
      const catalog = await pending;
      if (pending !== dutyRequest) return;
      duties = new Map(catalog.items.map(({digest, pack}) => [digest, {
        role:pack.role, descriptions:[pack.title, pack.mission, ...pack.duties.map(item => item.description)]
      }]));
      if (active && view === "people" && search.value.trim() && !byId("seats").contains(document.activeElement)) {
        employees();
      }
    } catch {
      if (pending === dutyRequest && active && view === "people" && search.value.trim()) {
        byId("employee-count").append(" · Duties unavailable. Search by name or role.");
      }
    } finally {
      if (pending === dutyRequest) dutyRequest = null;
    }
  }
  function employees(revealId) {
    const query = byId("employee-search").value.trim().toLowerCase();
    const category = byId("employee-filter").value;
    const matched = new Map();
    const visible = seats.filter(s => {
      if (category !== "all" && (category === "assignable"
        ? !s.can_assign || changedEmployees.has(s) : category !== directoryState(s))) return false;
      if ((s.name + " " + readable(s.role) + " " + (s.reference || "")).toLowerCase().includes(query)) return true;
      const job = duties?.get(s.role_digest);
      if (job?.role !== s.role) return false;
      const duty = job.descriptions.find(text => text.toLowerCase().includes(query));
      if (!duty) return false;
      matched.set(s, duty === job.descriptions[0] ? duty : job.descriptions[0] + " · " + duty);
      return true;
    });
    const filtered = query || category !== "all";
    employeeCount(visible, filtered);
    if (revealId) employeePage = Math.floor(visible.findIndex(s => s.id === revealId) / employeePageSize);
    employeePage = Math.max(0,Math.min(employeePage, Math.ceil(visible.length / employeePageSize) - 1));
    const start = employeePage * employeePageSize;
    const end = Math.min(visible.length, start + employeePageSize);
    byId("employee-pages").hidden = visible.length <= employeePageSize;
    byId("employee-page-range").textContent = visible.length ? (start + 1) + "–" + end + " of " + visible.length : "";
    byId("previous-employees").disabled = !start;
    byId("next-employees").disabled = end >= visible.length;
    const cards = visible.slice(start,end).map(seat => {
      const el = node("li","","person-card");
      el.dataset.worker = seat.id;
      const header = node("header"), actions = node("div","","person-actions");
      header.append(avatar(seat),identity(seat,matched.get(seat)));
      const who = seat.label || seat.name;
      const viewTasks = button("View tasks", () => showOwner(seat.id), "quiet");
      viewTasks.setAttribute("aria-label","View tasks for " + who);
      actions.append(viewTasks);
      if (seat.can_assign) {
        const assignTask = button("Assign task", () => assign(seat.id),"secondary");
        assignTask.setAttribute("aria-label","Assign task to " + who);
        actions.append(assignTask);
      }
      const state = node("div", "", "employee-state");
      const settings = node("div","","employee-settings");
      settings.id = "settings-" + seat.id;
      state.append(mode(seat));
      if (seat.budget_team && !changedEmployees.has(seat)) {
        const budget = node("div","","employee-control-row employee-budget");
        const hint = seat.daily_budget_set ? "Daily budget set" : "Set a daily budget before running model tasks.";
        const viewBudget = button("View budget", async () => {
          const current = () => active && view === "people" && budget.isConnected &&
            !settings.hidden && !changedEmployees.has(seat) && pendingBudget === viewBudget;
          pendingBudget = viewBudget;
          if (!current()) return;
          // The directory loads before the account's usage permissions.
          if (!access.teams) {
            viewBudget.disabled = true;
            viewBudget.textContent = "Checking access...";
            try { await loadAccess(); }
            catch {
              if (current()) message("Could not check budget access. Try again.",true);
              return;
            } finally {
              viewBudget.disabled = false;
              viewBudget.textContent = "View budget";
            }
          }
          if (!current()) return;
          if (!access.teams?.some(team => team.id === seat.budget_team)) {
            message("Budget access is unavailable. Refresh or ask an administrator.",true);
            return;
          }
          navigate("workers",{team:seat.budget_team,id:seat.id});
        },"secondary");
        viewBudget.setAttribute("aria-label","View budget for " + who);
        budget.append(node("span",hint),viewBudget);
        settings.append(budget);
        if (!seat.daily_budget_set) state.append(node("small","Budget needed","budget-missing"));
      }
      if (seat.control_revision && !seat.release_pending && !seat.disabled) {
        const label = seat.paused ? "Resume" : "Pause";
        const toggle = button(label, () => confirmPause(seat), "secondary employee-toggle");
        toggle.setAttribute("aria-label", label + " " + who);
        const control = node("div","","employee-control-row");
        control.append(node("span",seat.paused ? "New work is on hold." : "Stop taking new work from the queue."),toggle);
        settings.append(control);
      }
      el.append(header,state,actions);
      const manage = seat.can_configure_discovery && !changedEmployees.has(seat) && discovery(seat);
      const routing = seat.route_limit != null && !changedEmployees.has(seat) && routingPanel(seat);
      const relationship = routing && seat.assignment_queue && relationshipPanel({
        api, node, button, seat, current:() => active && view === "people" && !changedEmployees.has(seat)
      });
      const visibility = seat.directory_visible != null && seat.control_revision &&
        !changedEmployees.has(seat) && visibilityPanel(seat);
      if (seat.can_inspect_workspace) {
        const catalog = !seat.disabled && seat.mode !== "replay" && !changedEmployees.has(seat) && employeeTools({api,node,seat,button,icon});
        const onChange = (record, reopen = ".computer-panel") => {
          // A restore or access change can invalidate the directory controls
          // while the owner is inspecting the computer. Never reuse them.
          const eligible = record?.retired_until && (record.state == null || record.state === "off") &&
            Date.parse(record.retired_until) > Date.parse(record.observed_at);
          const sameArchive = !seat.retired_until || (seat.retired_until === record?.retired_until &&
            !!seat.retirement_revision === !!eligible);
          if (record && sameArchive && !changedEmployees.has(seat) &&
              ["disabled","paused","release_pending"].every(key => !!seat[key] === record[key])) return;
          changedEmployees.set(seat, record);
          employeeCount(visible, filtered);
          for (const control of settings.querySelectorAll(".employee-control-row")) control.remove();
          if (manage) manage.remove();
          if (routing) routing.remove();
          if (relationship) relationship.remove();
          if (visibility) visibility.remove();
          if (catalog) catalog.remove();
          if (mcp) mcp.remove();
          if (previews) previews.remove();
          for (const item of Array.from(byId("seat").options)) {
            if (item.value !== seat.id && item.value !== "queue:" + seat.assignment_queue) continue;
            const selected = item.selected;
            item.remove();
            if (selected) byId("seat").dispatchEvent(new Event("change"));
          }
          byId("new-task").hidden = byId("seat").options.length <= 1;
          const start = work.querySelector(".first-task");
          if (start) start.replaceWith(firstTask());
          state.replaceChildren(record ? mode({...seat,...record}) : node("small","Access changed"));
          const reload = button("Refresh employee list", async () => {
            reload.disabled = true;
            try {
              await refresh();
              if (active && view === "people") {
                const panel = byId("seats").querySelector('[data-worker="' + seat.id + '"] ' + reopen);
                if (panel) panel.open = true;
                (panel?.querySelector("summary") || byId("employee-filter")).focus();
              }
            } catch (error) { if (active) report(error); }
            finally { reload.disabled = false; }
          }, "secondary");
          actions.replaceChildren(reload);
        };
        const current = () => active && view === "people" && settings.isConnected &&
          !settings.hidden && !changedEmployees.has(seat);
        const unavailable = (text = "Tool access changed. Refresh the employee list.") => {
          if (!active || !settings.isConnected) return;
          const focus = current();
          settings.inert = false;
          onChange(null, ".mcp-tools");
          if (focus) { message(text, true); actions.querySelector("button")?.focus(); }
        };
        const mcp = catalog && employeeMcp({api, node, button, icon, seat, current,
          writes:toolWrites, unavailable:() => unavailable(),
          changed:async (result, open) => {
            const connected = catalog.open;
            settings.inert = true;
            try {
              await refresh(true);
              if (toolWrites.get(seat.id) !== result) return;
            } catch {
              unavailable(result.saved ? "Access saved. Refresh the employee list to see the change."
                : "Save not confirmed. Refresh the employee list to check access.");
              return;
            } finally {
              if (toolWrites.get(seat.id) === result) toolWrites.delete(seat.id);
            }
            if (!active || view !== "people" || !open || !expanded.has(seat.id)) return;
            const updated = byId("seats").querySelector('[data-worker="' + seat.id + '"]');
            const panel = updated?.querySelector(".mcp-tools");
            if (!panel) return;
            if (connected) updated.querySelector(".employee-tools").open = true;
            revisitMcp(panel, result);
          }
        });
        if (catalog) settings.append(catalog, mcp);
        settings.append(computerPanel({api, node, seat, onChange}));
        const previews = seat.can_manage_previews && !seat.disabled && !changedEmployees.has(seat) &&
          previewPanel({api,node,seat,button,current});
        if (previews) settings.append(previews);
        if (!changedEmployees.has(seat) && (seat.retirement_revision || seat.retired_until))
          settings.append(retirementRow(seat, onChange));
        if (changedEmployees.has(seat)) onChange(changedEmployees.get(seat));
      }
      if (manage && !changedEmployees.has(seat)) settings.append(manage);
      if (routing && !changedEmployees.has(seat)) settings.append(routing);
      if (relationship && !changedEmployees.has(seat)) settings.append(relationship);
      if (visibility && !changedEmployees.has(seat)) settings.append(visibility);
      if (settings.childElementCount) {
        const reveal = button("Manage", () => {
          if (settings.hidden) expanded.add(seat.id);
          else {
            expanded.delete(seat.id);
            if (pendingBudget && settings.contains(pendingBudget)) pendingBudget = null;
            for (const section of settings.querySelectorAll("details[open]")) section.open = false;
          }
          sync();
        },"quiet employee-manage");
        function sync() {
          settings.hidden = !expanded.has(seat.id);
          reveal.setAttribute("aria-expanded",String(!settings.hidden));
        }
        reveal.append(icon("next"));
        reveal.setAttribute("aria-controls",settings.id);
        reveal.setAttribute("aria-label","Manage " + who);
        sync();
        el.append(reveal,settings);
      }
      return el;
    });
    byId("seats").replaceChildren(...(cards.length ? cards : [empty(seats.length ? "No matching employees" : "No AI employees listed",
      seats.length ? "Try another name or role." : "Employees visible to you will appear here.")]));
  }
  function requireTaskSnapshot(page) {
    if (!page.snapshot || !Number.isInteger(page.counts?.waiting) || !Number.isInteger(page.counts?.canceled)) {
      throw new Error("Refresh the desk to load the current task list.");
    }
  }
  function update(people, page, promises) {
    requireTaskSnapshot(page);
    version++;
    clearTimeout(searchTimer);
    byId("tasks").removeAttribute("aria-busy");
    byId("more-tasks").disabled = false;
    seats = people;
    owners = new Map(seats.map(s => [s.id,s]));
    for (const id of expanded) if (!owners.has(id)) expanded.delete(id);
    tasks = page.items;
    totals = counts = page.counts;
    listSnapshot = page.snapshot;
    next = page.next_before;
    commitments.update(seats,promises);
    decisions.update(seats);
    const picker = byId("filter-owner"), value = picker.value;
    picker.replaceChildren(new Option("All employees",""),...seats.map(s => new Option(s.label || s.name,s.id)));
    if (owners.has(value)) picker.value = value;
    // A general refresh returns the first unfiltered page. Never offer those
    // rows for review while the employee's own filters are being reapplied.
    if (layout === "board" || value || filter !== "all" || byId("task-search").value) search();
    else renderTasks();
    employees(); links();
  }
  function taskFailure(error) {
    tasks = [];
    counts = next = listSnapshot = undefined;
    columns.clear();
    taskControls();
    const retry = button("Try again", () => {
      const anchor = currentFilter();
      anchor.focus();
      search(0, false, anchor);
    }, "secondary");
    const failure = empty("Could not load tasks", error.message, retry);
    const list = byId("tasks");
    if (layout === "board") {
      const group = node("ul","","task-list");
      group.append(failure);
      byId("board-view").append(group);
    } else list.replaceChildren(failure);
    taskFeedback.textContent = "Could not load tasks. " + error.message + " Try again.";
    byId("more-tasks").hidden = true;
  }
  async function refreshTasks() {
    const request = version;
    try {
      await refresh();
      return true;
    } catch (error) {
      if (request === version && active && view === "desk") {
        version++;
        pendingRow = null;
        clearTimeout(searchTimer);
        byId("tasks").removeAttribute("aria-busy");
        taskFailure(error);
      }
      return false;
    }
  }
  function search(delay = 0, more = false, retryAnchor = null) {
    clearTimeout(searchTimer);
    const board = layout === "board";
    const current = ++version, list = byId("tasks");
    const q = byId("task-search").value.trim(), seat = byId("filter-owner").value;
    const query = new URLSearchParams({filter,snapshot:"true"});
    if (q) query.set("q", q);
    if (seat) query.set("seat", seat);
    if (more) query.set("before", next);
    const paging = more && document.activeElement === byId("more-tasks");
    byId("more-tasks").disabled = true;
    taskFeedback.textContent = "";
    if (board) columns.loading();
    else {
      columns.clear();
      list.setAttribute("aria-busy","true");
    }
    if (!more) {
      taskControls();
      tasks = [];
      next = undefined;
      byId("more-tasks").hidden = true;
      list.replaceChildren();
      if (!board) list.append(node("li","Loading tasks…","task-loading"));
    }
    searchTimer = setTimeout(async () => {
      try {
        const page = await api((board ? "/task-board/lanes?" : "/task-board?") + query);
        if (version !== current) return;
        requireTaskSnapshot(page);
        const focusMore = paging && (document.activeElement === document.body || document.activeElement === byId("more-tasks"));
        // An equally large team can replace the one the reader just lost.
        // Do not retain old titles or help details when a page changes scope.
        if (more && (page.snapshot !== listSnapshot || Object.keys(counts).some(key => page.counts[key] !== counts[key]))) {
          const anchor = focusMore ? currentFilter() : null;
          anchor?.focus();
          search(0, false, anchor);
          taskFeedback.textContent = "Tasks changed. Refreshing the list.";
          return;
        }
        counts = page.counts;
        if (!q && !seat) totals = counts;
        const count = counts[filter];
        if (board) {
          taskControls();
          if (count) columns.render(page,query);
          else {
            columns.clear();
            const group = node("ul","","task-list");
            group.append(emptyTasks());
            byId("board-view").append(group);
          }
        } else {
          listSnapshot = page.snapshot;
          const ids = new Set(more ? tasks.map(t => t.id) : []);
          tasks = more ? tasks.concat(page.items.filter(t => !ids.has(t.id))) : page.items;
          next = page.next_before;
          renderTasks();
          if (focusMore) (list.children[ids.size]?.querySelector("button") || currentFilter()).focus();
        }
        links();
        const shown = board ? columns.tasks().length : tasks.length;
        taskFeedback.textContent = taskFilters[filter] + ": " + (!count ? "No matching tasks."
          : shown < count ? "Showing " + shown + " of " + count + " tasks."
          : count + (count === 1 ? " task." : " tasks."));
      } catch (error) {
        if (current !== version) return;
        taskFailure(error);
      } finally {
        if (current === version) {
          list.removeAttribute("aria-busy");
          byId("more-tasks").disabled = false;
          const origin = pendingRow;
          pendingRow = null;
          if (origin && document.activeElement === origin.anchor) restoreRow(origin);
          if (retryAnchor && view === "desk" && document.activeElement === retryAnchor) {
            const target = board ? byId("board-view") : list;
            const choices = target.querySelectorAll(".task-row,.task-card,.empty-state button,.first-task button");
            Array.from(choices).find(item => item.getClientRects().length)?.focus();
          }
        }
      }
    },delay);
  }
  byId("more-tasks").onclick = () => search(0,true);
  for (const option of byId("task-layout").children) {
    option.prepend(icon(option.dataset.layout === "list" ? "desk" : "board"));
    option.onclick = () => {
      if (option.dataset.layout === layout) return;
      layout = option.dataset.layout;
      search();
    };
  }
  function quickSearch(results) {
    const query = byId("query").value.trim().toLowerCase(), box = byId("quick-results");
    box.replaceChildren();
    const match = name => name.toLowerCase().includes(query);
    const group = (title, items) => {
      if (!items.length) return;
      box.append(node("small",title));
      for (const [name, symbol, action, hint] of items.slice(0,6)) {
        const b = button("", () => { finder.close(); action(); });
        b.append(icon(symbol),node("span",name));
        if (hint) b.append(node("small",hint));
        box.append(b);
      }
    };
    group("Tasks",(results || (layout === "board" ? columns.tasks() : tasks).filter(t => match(t.title))).map(t => [t.title,"desk",() => openTask(t.id),states[t.state]]));
    group("AI employees",seats.filter(s => match(s.label || s.name)).map(s => [s.name,"people",() => showOwner(s.id),
      [readable(s.role),s.reference].filter(Boolean).join(" · ")]));
    group("Pages", Array.from(pageTitles).filter(([k,t]) => available(k) && match(t))
      .map(([k,t]) => [t,k,() => go(k)]));
    if (!box.childElementCount) box.append(node("p","No matches. Try another task, employee or page.","empty-note"));
  }
  function find() {
    if (!active || document.querySelector("dialog[open]")) return;
    sidebar(false);
    byId("query").value = "";
    quickSearch();
    finder.showModal();
    byId("query").focus();
  }
  document.addEventListener("keydown", event => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k" && active) {
      event.preventDefault(); find();
    } else if (event.key === "Escape" && !shade.hidden) shade.click();
  });
  byId("query").oninput = () => {
    const input = byId("query"), value = input.value.trim(), current = ++quickVersion;
    clearTimeout(quickTimer);
    quickSearch();
    if (!value) return;
    quickTimer = setTimeout(async () => {
      try {
        const result = await api("/task-board?" + new URLSearchParams({filter:"all",q:value,limit:6}));
        if (current === quickVersion && finder.open && document.activeElement === input) quickSearch(result.items);
      } catch {
        if (current === quickVersion && finder.open) byId("quick-results").append(node("p","Task search is unavailable.","notice error"));
      }
    },180);
  };
  finder.onclose = () => { clearTimeout(quickTimer); quickVersion++; byId("quick-results").replaceChildren(); };
  finder.addEventListener("keydown", e => {
    const list = Array.from(byId("quick-results").querySelectorAll("button"));
    if (e.key === "Enter" && e.target === byId("query") && !e.isComposing) {
      // Opening a result moves focus. Do not activate its focused control
      // a second time with the search field's default Enter behavior.
      e.preventDefault();
      list[0]?.click();
      return;
    }
    if (!["ArrowDown","ArrowUp"].includes(e.key)) return;
    e.preventDefault();
    const index = list.indexOf(document.activeElement) + (e.key === "ArrowDown" ? 1 : -1);
    (list[index] || byId("query")).focus();
  });
  byId("finder").onclick = byId("mobile-search").onclick = find;
  byId("mobile-search").append(icon("search"));
  byId("add-worker").prepend(icon("plus"));
  if (/Mac/.test(navigator.platform)) byId("finder").querySelector("kbd").textContent = "⌘ K";
  byId("account").onclick = () => navigate("sessions");
  byId("leave").onclick = disconnect;
  byId("task-search").oninput = () => search(180);
  byId("filter-owner").onchange = () => search();
  byId("employee-search").oninput = byId("employee-filter").onchange = () => {
    employeePage = 0;
    employees();
    searchDuties();
  };
  byId("directory-heading").tabIndex = -1;
  byId("new-task").onclick = () => assign();
  byId("task-dialog").addEventListener("close", () => {
    if (byId("task-dialog").open) return;
    if (active && visits.get(history.state?.desk)?.task) remember(view,null,true);
    dismiss();
    if (view === "review") decisions.closed();
    const origin = returnRow;
    returnRow = null;
    // Native focus restoration works until an approval replaces the row.
    if (document.activeElement === document.body) restoreRow(origin);
  });
  for (const [key,title] of Object.entries(taskFilters)) {
    const tab = button("", () => { filter = key; search(); });
    tab.dataset.filter = key;
    tab.append(node("b", title, "full-label"), node("b", shortFilters[key] || title, "short-label"), node("span"));
    byId("task-tabs").append(tab);
  }
  for (const b of document.querySelectorAll("[data-dismiss]")) {
    b.append(icon("close"));
    b.onclick = () => byId(b.dataset.dismiss).close();
  }
  for (const [id, glyph] of [["new-task","plus"],["finder","search"],["refresh","rounds"],["refresh-people","rounds"],["refresh-commitments","rounds"],["refresh-detail","rounds"],["menu","menu"],["leave","leave"]]) {
    byId(id).prepend(icon(glyph));
  }
  for (const el of document.querySelectorAll(".filter-text")) el.prepend(icon("search"));
  byId("enter").append(icon("arrow"));
  byId("reveal").append(icon("eye"));
  byId("reveal").onclick = () => {
    const visible = byId("token").type === "password";
    byId("token").type = visible ? "text" : "password";
    byId("reveal").setAttribute("aria-label", visible ? "Hide token" : "Show token");
    byId("reveal").setAttribute("aria-pressed", String(visible));
    byId("reveal").replaceChildren(icon(visible ? "hide" : "eye"));
  };
  function clear() {
    version++;
    visits.clear();
    returnRow = pendingRow = null;
    taskFeedback.textContent = "";
    clearTimeout(searchTimer);
    clearTimeout(quickTimer);
    quickVersion++;
    totals = counts = listSnapshot = undefined;
    columns.clear();
    layout = "list";
    compact(false);
    commitments.clear();
    decisions.clear();
    byId("account").removeAttribute("aria-label");
    byId("tasks").removeAttribute("aria-busy");
    byId("more-tasks").disabled = false;
    byId("more-tasks").hidden = true;
    for (const tab of byId("task-tabs").children) {
      tab.removeAttribute("aria-label");
      tab.removeAttribute("data-pending");
      tab.setAttribute("aria-pressed",String(tab.dataset.filter === "all"));
      tab.lastChild.textContent = "";
    }
    for (const id of ["search-dialog","assignment-dialog","task-dialog","employee-control"]) byId(id).close();
    control.replaceChildren();
    byId("employee-count").textContent = "";
    duties = dutyRequest = null;
    employeePage = 0;
    byId("employee-pages").hidden = true;
    expanded.clear();
    toolWrites.clear();
    byId("employee-page-range").textContent = "";
    byId("employee-filter").value = "all";
    byId("retired-employees").hidden = true;
    if (byId("token").type === "text") byId("reveal").click();
    signedIn(false);
    name = ""; admin = false; access = {}; filter = "all"; view = "desk";
    seats = []; tasks = []; owners.clear(); next = undefined;
    work.hidden = nav.hidden = true;
    for (const id of ["desk-views","view-commitments","quick-results","filter-owner","initials","account-name","account-kind","section-name","page-name","notice","signin-error","assignment-error"]) byId(id).replaceChildren();
    for (const id of ["employee-search","task-search","query"]) byId(id).value = "";
  }
  return { clear, update, show, signedIn, isWork, identify, links, taskState, syncHelp, refreshTasks, revealEmployee,
    sharedInterviews(panel, availableNow) {
      if (!active || panel !== byId("shared-interviews")) return;
      panel.dataset.available = String(availableNow);
      links();
      if (view === "studio" && !available("studio")) {
        openFilter("all");
        message("You no longer have a shared interview to open.");
      }
    },
    inspecting: id => remember(view,id),
    budgetSaved(id) {
      const seat = owners.get(id);
      if (!seat?.budget_team || changedEmployees.has(seat)) return;
      seat.daily_budget_set = true;
      const row = byId("seats").querySelector('[data-worker="' + id + '"]');
      row?.querySelector(".budget-missing")?.remove();
      const note = row?.querySelector(".employee-budget span");
      if (note) note.textContent = "Daily budget set";
    },
    permissions(scopes) {
      access = scopes;
      setup.permissions(scopes);
      const offer = work.querySelector(".first-task .offer-setup");
      if (offer) offer.hidden = byId("add-worker").hidden;
      links();
    }, owner: id => owners.get(id) };
}
