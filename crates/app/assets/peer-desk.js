import { icon } from "./workspace.js";
import { handoffComposer } from "./peer-offer.js";

const tabs = { all: "All", review: "Needs review", incoming: "Received", outgoing: "Sent" };
const statuses = {
  offered: ["Awaiting review", "waiting_approval"], accepted: ["Accepted", "running"],
  assigned: ["In progress", "running"], reviewed: ["Verified", "done"],
  expired: ["Expired", "closed"], revoked: ["Withdrawn", "closed"]
};
const shortDate = new Intl.DateTimeFormat(undefined, {month:"short", day:"numeric"});
const fullDate = new Intl.DateTimeFormat(undefined, {month:"short",day:"numeric",hour:"numeric",minute:"2-digit",timeZoneName:"short"});
const date = value => fullDate.format(new Date(value));
const displayName = person => person?.name || "Private AI employee";
const actionName = action => action === "rename" ? "Rename an issue" : "Check an issue";
const clean = text => text.replace(/[_.-]+/g, " ").replace(/^./, c => c.toUpperCase());
const denied = error => [401,403,404].includes(error.status);

export function handoffDesk({api, byId, node, navigate, inspect, refresh}) {
  const page = byId("handoff-page"), heading = byId("handoff-heading"), reload = byId("refresh-handoffs");
  const compact = matchMedia("(max-width: 1060px)");
  let searchKey = 0, selectionKey = 0, timer, query, selected, openAfter, reviewOnly = false;
  let tab, items, next, sidebar, focus, list, filters, notice, layout;
  const button = (text, click, style = "secondary") => {
    const b = node("button", text, style);
    b.type = "button";
    b.onclick = click;
    return b;
  };
  const field = (label, input, hint) => {
    const box = node("label", "", "peer-field");
    box.append(node("span", label), input);
    if (hint) box.append(node("small", hint));
    return box;
  };
  function select(label, choices) {
    const el = node("select");
    el.required = true;
    el.add(new Option(label, ""));
    for (const [i, name] of choices.entries()) el.add(new Option(name, String(i)));
    if (choices.length === 1) el.value = "0";
    return el;
  }
  function facts(rows) {
    const box = node("dl", "", "peer-facts");
    for (const [title, value] of rows) {
      const item = node("div");
      const data = node("dd", String(value));
      data.dir = "auto";
      item.append(node("dt", title), data);
      box.append(item);
    }
    return box;
  }
  function person(who) {
    const box = node("span", "", "peer-person");
    const badge = node("span", "", "peer-avatar");
    const initials = displayName(who).trim().split(/\s+/).slice(0,2).map(s => Array.from(s)[0]).join("");
    if (who) badge.textContent = initials.toUpperCase();
    else badge.append(icon("people"));
    badge.setAttribute("aria-hidden", "true");
    const label = node("span");
    label.append(node("strong", displayName(who)));
    if (who) label.append(node("small", who.team));
    box.append(badge, label);
    return box;
  }
  function route(from, to) {
    const strip = node("div", "", "peer-route");
    const arrow = icon("arrow");
    const toLabel = node("span", "to", "visually-hidden");
    strip.append(person(from), arrow, toLabel, person(to));
    return strip;
  }
  function actions(...controls) {
    const bar = node("div", "", "peer-actions");
    bar.append(...controls);
    return bar;
  }
  function status(item) {
    const [label, color] = statuses[item.status] || ["Check status", "waiting"];
    const badge = node("span", item.incoming && item.status === "offered" ? "Needs review" : label, "task-status");
    badge.dataset.status = color;
    return badge;
  }
  function empty(glyph, title, text, action) {
    const box = node("div", "", "empty-state peer-empty");
    box.append(icon(glyph), node("strong", title), node("span", text));
    if (action) box.append(action);
    return box;
  }
  function open(id) {
    byId("task-dialog").close();
    openAfter = id;
    navigate("handoffs");
  }
  const options = async (id, q = "") => {
    try {
      return await api("/tasks/" + encodeURIComponent(id) + "/handoff-options?q=" + encodeURIComponent(q));
    } catch (error) {
      return {kind:"error", unavailable: denied(error)};
    }
  };
  const composer = handoffComposer({api, byId, node, button, field, select, facts, person, route,
    actions, options, open, date, actionName, clean, refresh});
  function action(task, info, current) {
    // The list and open request behind the drawer may still show a former
    // name, status or team permission. Discard both before refreshing them.
    if (selected && focus?.isConnected) load(selected,false,"",false);
    if (info?.revision && info.revision !== task.revision) {
      return node("p","This task changed. Refresh to check the handoff.","notice");
    }
    const item = info?.progress;
    let start;
    if (info?.kind === "available") {
      start = button("Request a handoff", () => composer.start(task, info, current), item ? "quiet" : "secondary peer-start");
      start.prepend(icon("handoffs"));
      if (!item) return start;
    }
    if (item) {
      const card = node("section","","peer-dependency");
      card.setAttribute("aria-label","Handoff progress");
      const heading = node("header");
      const label = node("h4","Handoff");
      label.prepend(icon("handoffs"));
      const blocked = !item.available && ["offered","accepted","assigned"].includes(item.status);
      heading.append(label,blocked ? node("span","On hold","task-status") : status(item));
      const title = node("strong",item.title);
      title.dir = "auto";
      const who = person(item.receiver);
      const message = {
        offered:"Waiting for the receiving team to accept.",
        accepted:item.can_resume ? "Open the handoff to resume the original task." :
          "The original employee can now assign this work.",
        assigned:"Waiting for the receiving team to verify its part.",
        reviewed:"The receiving team confirmed its part. The original outcome is separate.",
        revoked:"No more work can start under this request. Check any work already done.",
        expired:"Check with the receiving team before requesting this work again."
      }[item.status];
      const next = node("p",blocked ? "Check the task and permissions before continuing." : message);
      card.append(heading,title,who,next);
      if (item.status !== "revoked") {
        const when = item.verified_at || item.expires_at;
        const stamp = node("time",(item.verified_at ? "Verified " : item.status === "expired" ? "Expired " : "Expires ") + date(when));
        stamp.dateTime = when;
        card.append(stamp);
      }
      const go = button("View handoff",() => { if (current()) open(item.id); });
      card.append(start ? actions(go,start) : actions(go));
      return card;
    }
    if (info?.kind === "sent" || (info?.kind === "received" && info.can_review)) {
      const go = button("View handoff", () => { if (current()) open(info.id); }, "secondary peer-start");
      go.prepend(icon("handoffs"));
      return go;
    }
  }
  function clear() {
    ++searchKey;
    ++selectionKey;
    clearTimeout(timer);
    selected = openAfter = null;
    reviewOnly = false;
    items = [];
    page.replaceChildren();
    reload.disabled = false;
    composer.clear();
  }
  function show(space) {
    const initial = openAfter;
    const filter = reviewOnly ? "review" : "all";
    clear();
    if (space !== "handoffs") return;
    tab = filter;
    const bar = node("div", "", "peer-toolbar");
    filters = node("div", "", "peer-tabs");
    filters.setAttribute("role","group");
    filters.setAttribute("aria-label","Filter handoffs");
    const finder = node("div", "", "filter-text");
    query = node("input");
    Object.assign(query, {type:"search", maxLength:100, placeholder:"Search requests or employees"});
    query.setAttribute("aria-label",query.placeholder);
    finder.append(icon("search"),query);
    query.oninput = () => {
      ++searchKey;
      ++selectionKey;
      clearTimeout(timer);
      timer = setTimeout(() => load(), 180);
    };
    bar.append(filters, finder);
    layout = node("div", "", "peer-layout");
    sidebar = node("section", "", "panel peer-sidebar");
    sidebar.setAttribute("aria-label","Handoff requests");
    list = node("div", "", "peer-list");
    sidebar.append(list);
    focus = node("section", "", "panel peer-detail");
    focus.setAttribute("aria-label","Handoff details");
    notice = node("p", "", "notice");
    notice.setAttribute("role","status");
    layout.append(sidebar,focus);
    page.append(bar, notice, layout);
    reload.onclick = () => load(selected);
    heading.focus({preventScroll:true});
    load(initial);
  }

  function back() {
    selectionKey++;
    const previous = list.querySelector('.peer-row[aria-pressed=true]');
    previous?.setAttribute("aria-pressed","false");
    selected = null;
    layout.classList.remove("peer-selected");
    focus.replaceChildren();
    (previous || query).focus();
  }
  function forgetResults() {
    items = [];
    next = null;
    list.replaceChildren(empty("sessions", "Check your access",
      "Reload your requests to see what is still available.",button("Reload requests",()=>load())));
    filters.replaceChildren();
  }
  compact.addEventListener("change", () => {
    if (!compact.matches && list?.isConnected && items.length && !selected && !reload.disabled)
      selectItem(items[0].id, false);
  });

  async function load(preferred = null, append = false, message = "", moveFocus = true) {
    clearTimeout(timer);
    const key = ++searchKey;
    if (!append) {
      ++selectionKey;
      selected = null;
      items = [];
      focus.replaceChildren();
      layout.classList.remove("peer-selected");
      list.replaceChildren(node("p", "Loading handoffs...", "peer-placeholder"));
    }
    notice.textContent = "";
    reload.disabled = true;
    const params = new URLSearchParams({q:query.value.trim(), tab});
    if (append && next) params.set("before", next);
    try {
      const response = await api("/peer-delegations/inbox?" + params);
      if (key !== searchKey) return;
      const start = items.length;
      items.push(...response.items);
      next = response.next;
      const focused = filters.contains(document.activeElement);
      filters.replaceChildren();
      for (const [name,label] of Object.entries(tabs)) {
        const control = button(label, () => { tab = name; load(); }, "quiet");
        control.setAttribute("aria-pressed", String(tab === name));
        control.append(node("span", String(response.counts[name])));
        filters.append(control);
        if (focused && tab === name) control.focus();
      }
      notice.textContent = message;
      layout.classList.toggle("peer-blank", !preferred && !items.length);
      renderList();
      if (append) list.querySelectorAll(".peer-row")[start]?.focus();
      else if (preferred || (items.length && !compact.matches)) selectItem(preferred || items[0].id, Boolean(preferred) && moveFocus);
    } catch (error) {
      if (key !== searchKey) return;
      ++selectionKey;
      items = [];
      next = null;
      layout.classList.remove("peer-selected");
      layout.classList.add("peer-blank");
      focus.replaceChildren();
      filters.replaceChildren();
      list.replaceChildren(denied(error)
        ? empty("sessions","Team owner sign-in required","Sign in with your passkey or company account to manage handoffs.")
        : empty("rounds","Could not load handoffs","Please try again.",button("Try again",()=>load())));
    } finally { if (key === searchKey) reload.disabled = false; }
  }
  function renderList() {
    list.replaceChildren();
    if (!items.length) {
      const filtered = tab !== "all" || Boolean(query.value.trim());
      const reset = () => { query.value=""; tab="all"; load(); };
      list.append(filtered
        ? empty("search","No matching handoffs","Try a different name or view all requests.",button("Clear filters",reset))
        : empty("handoffs","No handoffs yet","Open an eligible task and choose Request a handoff to ask another team for help.",
            button("Find a task",()=>{ navigate("desk"); byId("task-search").focus(); },"")));
      return;
    }
    for (const row of items) {
      const entry = button("",()=>selectItem(row.id,true),"peer-row");
      const head = node("span", "", "peer-row-head");
      const when = node("time",shortDate.format(new Date(row.created_at)));
      when.dateTime = row.created_at;
      head.append(status(row),when);
      const title = node("strong",row.title);
      title.dir = "auto";
      entry.append(head,title,node("small",(row.incoming ? "From " : "To ") + displayName(row.incoming ? row.sender : row.receiver)));
      entry.setAttribute("aria-pressed", String(selected === row.id));
      list.append(entry);
    }
    if (next) list.append(button("Load more",event=>{event.currentTarget.disabled=true;load(null,true);},"quiet peer-more"));
  }

  async function selectItem(id, moveFocus) {
    const ticket = ++selectionKey;
    const current = () => ticket === selectionKey && focus.isConnected;
    selected = id;
    layout.classList.add("peer-selected");
    layout.classList.remove("peer-blank");
    list.querySelectorAll(".peer-row").forEach((el,i) => el.setAttribute("aria-pressed",String(items[i]?.id === id)));
    const backLink = button("Back to requests",back,"quiet peer-back");
    focus.replaceChildren(backLink,node("p","Checking access...","peer-placeholder"));
    const path = "/peer-delegations/" + encodeURIComponent(id);
    try {
      const item = await api(path + "/review");
      if (!current()) return;
      const header = node("header","","peer-head");
      const title = node("h2",item.title);
      title.dir = "auto";
      title.tabIndex = -1;
      const instruction = node("p",item.instruction,"peer-instruction");
      instruction.dir = "auto";
      header.append(status(item), title, route(item.sender,item.receiver));
      const shared = node("section","","peer-shared");
      shared.append(node("h3","Shared request"),instruction,
        facts([["Requested action",actionName(item.action)],["Responsibility",clean(item.recipient_duty)],
          [item.status === "reviewed" ? "Verified" : "Expires",date(item.verified_at || item.expires_at)]]));
      const controls = node("div","","peer-controls");
      const result = node("p","","peer-notice");
      result.setAttribute("role","status");
      focus.replaceChildren(backLink,header,shared,controls,result);
      if (moveFocus) title.focus();
      let busy = false;
      async function apply(method, suffix, body, success) {
        if (!current() || busy) return;
        busy = true;
        controls.querySelectorAll("button,select,input").forEach(el => { el.disabled = true; });
        result.textContent = "Saving...";
        try {
          await api(path + suffix,{method,body:body && JSON.stringify(body)});
          if (!current()) return;
          if (tab === "review") tab = "all";
          await load(id,false,success);
        } catch (error) {
          if (!current()) return;
          const refresh = button("Check current status",()=>selectItem(id,true));
          if (denied(error)) {
            forgetResults();
            focus.replaceChildren(backLink,result);
          }
          else controls.replaceChildren();
          result.classList.add("error");
          result.textContent = denied(error) || error.status === 409
            ? "The request or your access changed. Review it again before continuing."
            : "Could not confirm the change. Check the current status before trying again.";
          result.append(refresh);
          refresh.focus();
        }
      }
      function confirm(kind, text, commit) {
        const head = node("h3",kind);
        head.tabIndex = -1;
        controls.replaceChildren(head,node("p",text),actions(
          button("Cancel",()=>{ render(); title.focus(); }),commit));
        head.focus({preventScroll:true});
        controls.scrollIntoView({block:"nearest"});
      }
      function render() {
        controls.replaceChildren();
        const links = actions();
        if (item.task) links.append(button("Open original task",()=>inspect(item.task),"quiet"));
        if (item.child) links.append(button("Open assigned task",()=>inspect(item.child),"quiet"));
        if (item.can_accept) {
          if (item.trackers?.length) controls.append(acceptance(item,apply));
          else controls.append(node("p","This employee has no eligible issues for the requested action. Check their tracker permissions before accepting.","peer-guidance"));
        } else {
          const note = {
            offered:item.incoming ? "This request is no longer available to accept." : "Waiting for a different owner on the receiving team to review this request.",
            accepted:"The sending AI employee can now ask for this help. No work has been assigned yet.",
            assigned:"The receiving team will check the result. The original commitment stays with the sending employee.",
            reviewed:"The receiving team verified the result. The original task can continue.",
            revoked:"No further action can start under this request. Earlier changes stay in place.",
            expired:"This handoff has ended. Check with the other team before requesting help again."
          }[item.status];
          controls.append(node("p", !item.available && ["accepted","assigned"].includes(item.status)
            ? "The task or permissions have changed. Check the current work before continuing." : note,"peer-guidance"));
          if (item.approved) {
            const a = item.approved;
            controls.append(facts([["Tracker",a.tracker + " / " + a.provider],["Issue",a.issue],
              ...(a.new_title ? [["New title",a.new_title]] : []),["Open task limit",a.max_open_tasks]]));
          }
          if (item.can_resume) controls.append(button("Resume original task",()=>confirm("Return this task to the queue?",
            "The original employee can choose whether to use the accepted handoff. This does not approve an issue change.",
            button("Resume task",()=>apply("POST","/resume",null,"Task returned to the queue."),"")),""));
        }
        if (item.can_withdraw) links.append(button("Withdraw request",()=>confirm("Withdraw this handoff?",
          "This stops new work under the request. It does not undo earlier changes or close the original commitment.",
          button("Confirm withdrawal",()=>apply("DELETE","",null,"Handoff withdrawn."),"peer-danger")),"quiet peer-withdraw"));
        if (links.childElementCount) controls.append(links);
      }
      render();
    } catch (error) {
      if (!current()) return;
      if (denied(error)) forgetResults();
      focus.replaceChildren(backLink,empty("sessions","Request unavailable",denied(error)
        ? "Your access to this handoff may have changed." : "Refresh the request to try again.",
        button("Refresh request",()=>selectItem(id,true))));
    }
  }

  function acceptance(item, apply) {
    const form = node("form","","peer-form"), choices = item.trackers;
    const labels = choices.map(t=> t.label + " / " + t.provider + " / " + t.issue);
    const pick = select("Choose an issue",labels);
    const titleBox = node("div");
    const limit = node("input");
    Object.assign(limit,{type:"number",min:"1",max:"16",step:"1",required:true,value:"1"});
    const note = node("small");
    const accept = node("button","Review acceptance");
    accept.type = "submit";
    const tracker = () => pick.value === "" ? null : choices[Number(pick.value)];
    let newTitle;
    function changed() {
      const active = tracker();
      titleBox.replaceChildren();
      const ambiguous = active && choices.some(other => other.connection !== active.connection &&
        other.label === active.label && other.provider === active.provider && other.issue === active.issue);
      accept.disabled = Boolean(ambiguous);
      if (ambiguous) {
        titleBox.append(node("p","These trackers have identical labels. Ask an administrator to give them distinct names.","error"));
        return;
      }
      if (!active || item.action !== "rename") return;
      const titles = active.titles;
      newTitle = titles ? select("Choose an approved title",titles) :
        Object.assign(node("input"),{type:"text",required:true,maxLength:220,placeholder:"Enter the exact new title"});
      titleBox.append(field("New issue title",newTitle));
    }
    function capacity() {
      const n = item.open_tasks;
      note.textContent = n + (n === 1 ? " task is" : " tasks are") + " open now. " +
        (n >= Number(limit.value) ? "The handoff must wait for space." : "Capacity is checked again when work starts.");
    }
    pick.onchange = changed;
    limit.oninput = capacity;
    changed();
    capacity();
    const first = node("div","","peer-form-fields");
    const info = node("p",item.action === "rename"
      ? "A reviewer must approve the exact change before the issue is renamed."
      : "This request can read one issue. The sending team will only receive a confirmation.","peer-guidance");
    first.append(node("h3","Choose the work to allow"),field("Tracker and issue",pick),titleBox,
      field("Maximum open tasks",limit,"Choose 1 to wait until this employee is free."),note,info,accept);
    const confirmation = node("section","","peer-confirm");
    confirmation.hidden = true;
    form.append(first,confirmation);
    form.onsubmit = event => {
      event.preventDefault();
      const target = tracker();
      if (!target || first.hidden || accept.disabled) return;
      const rename = item.action === "rename";
      const title = rename ? (target.titles ? target.titles[Number(newTitle.value)] : newTitle.value.trim()) : "";
      if (rename && !title) {
        newTitle.setCustomValidity("Enter a new title.");
        newTitle.oninput=()=>newTitle.setCustomValidity("");
        newTitle.reportValidity();
        return;
      }
      const body = {digest:item.digest,max_open_tasks:Number(limit.value),effect:{
        capability:rename ? "tracker.issue.rename" : "tracker.issue.read",
        target:{connection:target.connection,resource:target.issue},arguments:rename ? {title} : {}
      }};
      const heading = node("h3","Review before accepting");
      heading.tabIndex = -1;
      first.hidden = true;
      confirmation.hidden = false;
      confirmation.replaceChildren(heading,facts([["Receiving employee",displayName(item.receiver)],
        ["Tracker",target.label + " / " + target.provider],["Issue",target.issue],
        ["Action",actionName(item.action)],...(rename ? [["New title",title]] : []),["Open task limit",limit.value]]),
        info.cloneNode(true),actions(button("Back",()=>{confirmation.hidden=true;first.hidden=false;pick.focus();}),
          button("Accept handoff",()=>apply("POST","/accept",body,"Handoff accepted. The sending team can now use it."),"")));
      heading.focus();
    };
    return form;
  }
  reload.prepend(icon("rounds"));
  return {show,clear,options,action,review() {
    reviewOnly = true;
    navigate("handoffs");
  }};
}
