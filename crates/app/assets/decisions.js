// Only a colleague's request can be answered here. Approval still needs the task.
const kinds = {
  approve: ["Review action","approval"], reconcile: ["Check result","review"],
  computer: ["Review run","review"], verify: ["Verify outcome","checked"]
};
const date = new Intl.DateTimeFormat(undefined,{month:"short",day:"numeric",hour:"numeric",minute:"2-digit"});
const fullDate = new Intl.DateTimeFormat(undefined,{year:"numeric",month:"short",day:"numeric",hour:"numeric",minute:"2-digit"});
export function decisionDesk({byId,node,api,icon,button,empty,avatar,owner,inspect,showTasks,showHandoffs,showRound}) {
  const kind = byId("decision-kind"), seat = byId("decision-seat"), list = byId("decisions");
  const refresh = byId("refresh-decisions"), more = byId("more-decisions");
  const status = byId("decision-status"), heading = byId("decisions-heading");
  let ticket = 0, open = false, unfiltered = false, cursor, boundary, last;
  let deadlineTimer;
  const requests = node("section","","employee-requests"), reply = node("p","","notice");
  requests.setAttribute("aria-label","Requests for you");
  requests.hidden = true;
  reply.setAttribute("role","status");
  reply.tabIndex = -1;
  list.before(reply,requests);
  const pendingReplies = new Map();
  const draftSources = new WeakMap();
  let checkingDrafts;
  const first = button("First page",() => load(null,true),"secondary");
  more.before(first);
  first.hidden = true;
  function unsentReplies() {
    const drafts = new Map();
    for (const field of requests.querySelectorAll("textarea")) {
      const item = draftSources.get(field);
      if (!item || field.readOnly || !field.value || pendingReplies.has(item.id)) continue;
      drafts.set(item.id, {item, value:field.value, open:field.closest("details").open, scroll:field.scrollTop,
        focus:field === document.activeElement, selection:[field.selectionStart,field.selectionEnd,field.selectionDirection]});
    }
    return drafts;
  }
  function showRequests(items,hasMore,drafts) {
    const rows = node("ul"), seen = new Set();
    let after, resume;
    const next = button("Show more requests",async () => {
      if (next.getAttribute("aria-disabled") || !next.isConnected) return;
      next.setAttribute("aria-disabled","true");
      next.textContent = "Loading requests...";
      try {
        const page = await api("/employee-requests?after=" + encodeURIComponent(after));
        if (!next.isConnected) return;
        const focus = document.activeElement === next;
        const added = append(page.items,page.more);
        if (focus) (added || rows.lastElementChild).querySelector("summary").focus();
      } catch {
        if (!next.isConnected) return;
        const focus = requests.contains(document.activeElement);
        const retry = button("Refresh inbox",() => load(null,true),"secondary");
        const note = node("p","Requests may have changed. Refresh to see the latest list.","notice error");
        note.setAttribute("role","alert");
        requests.replaceChildren(note,retry);
        if (focus) retry.focus();
      }
    },"quiet");
    function append(batch,more) {
      if (batch.length > 5 || (!batch.length && more)) throw new Error("Invalid request page");
      let firstAdded;
      for (const item of batch) {
        if (seen.has(item.id)) throw new Error("Repeated request");
        seen.add(item.id);
        after = item.id;
        const entry = requestRow(item);
        const draft = drafts.get(item.id);
        // Never restore an answer that was sent, lost access, or changed audience or purpose.
        drafts.delete(item.id);
        if (draft && item.state === "accepted" && !pendingReplies.has(item.id)
            && item.requested_by === draft.item.requested_by && item.instruction === draft.item.instruction
            && item.expires_at === draft.item.expires_at && Date.parse(item.expires_at) > Date.now()) {
          const field = entry.querySelector("textarea");
          field.value = draft.value;
          field.oninput();
          field.setSelectionRange(...draft.selection);
          entry.querySelector("details").open = draft.open;
          if (draft.focus) resume = {field,scroll:draft.scroll};
        }
        rows.append(entry);
        firstAdded ||= entry;
      }
      next.hidden = !more;
      if (!more) drafts.clear();
      next.textContent = "Show more requests";
      next.removeAttribute("aria-disabled");
      return firstAdded;
    }
    append(items,hasMore);
    requests.replaceChildren(node("h2","Requests for you"),rows,next);
    requests.hidden = false;
    if (resume && document.activeElement === document.body) {
      resume.field.focus({preventScroll:true});
      resume.field.scrollTop = resume.scroll;
      resume.field.scrollIntoView({block:"center",inline:"nearest"});
    }
  }
  function requestRow(item) {
    const entry = node("li"), detail = node("details"), summary = node("summary");
    const accepted = item.state === "accepted";
    const sender = node("span","From ","request-sender");
    sender.append(node("bdi",item.requested_by));
    const state = node("span",accepted ? "Accepted" : "New request",accepted ? "decision-kind accepted" : "decision-kind");
    const preview = node("strong",item.instruction);
    preview.dir = "auto";
    const time = node("time","Expires " + date.format(new Date(item.expires_at)));
    time.dateTime = item.expires_at;
    time.title = new Date(item.expires_at).toLocaleString();
    summary.append(state,preview,sender,time,icon("next"));
    const panel = node("div","","request-reply");
    const full = node("p",item.instruction);
    full.dir = "auto";
    panel.append(full);
    const send = button(accepted ? "Send evidence" : "Accept request",respond);
    let evidence;
    if (accepted) {
      evidence = node("textarea");
      draftSources.set(evidence,item);
      evidence.rows = 3;
      evidence.dir = "auto";
      const label = node("label","Evidence");
      label.append(evidence);
      const limit = node("small","","request-limit");
      limit.setAttribute("role","status");
      evidence.oninput = () => {
        const bytes = new TextEncoder().encode(evidence.value).length;
        send.disabled = !evidence.value.trim() || bytes > 2000;
        limit.textContent = bytes > 2000 ? "Shorten your reply to 2,000 bytes or less." : "";
        evidence.setAttribute("aria-invalid",String(bytes > 2000));
      };
      evidence.oninput();
      panel.append(label,limit);
    }
    if (pendingReplies.has(item.id)) {
      send.disabled = true;
      send.textContent = "Sending...";
      if (evidence) evidence.readOnly = true;
    }
    panel.append(send);
    detail.append(summary,panel);
    detail.onkeydown = event => {
      if (event.key !== "Escape" || !detail.open || event.isComposing) return;
      event.preventDefault();
      detail.open = false;
      summary.focus();
    };
    entry.append(detail);
    return entry;

    async function respond() {
      if (!detail.isConnected || !detail.open || send.disabled || pendingReplies.has(item.id)) return;
      const key = crypto.randomUUID();
      pendingReplies.set(item.id,key);
      send.setAttribute("aria-disabled","true");
      send.textContent = "Sending...";
      if (evidence) evidence.readOnly = true;
      const body = accepted ? {action:"complete",evidence:evidence.value} : {action:"accept"};
      let failed = false;
      try {
        await api("/employee-requests/" + encodeURIComponent(item.id) + "/respond",{
          method:"POST",headers:{"Idempotency-Key":key},body:JSON.stringify(body)
        });
      } catch { failed = true; }
      if (pendingReplies.get(item.id) !== key) return;
      pendingReplies.delete(item.id);
      if (!detail.isConnected) {
        if (unfiltered) load();
        return;
      }
      const focus = document.activeElement === send;
      if (accepted || failed) {
        // A dropped reply can conceal a committed chat or desk response. Read, never resend.
        load(null,false,{failed,focus,message:failed
          ? "Could not confirm your reply. Check the inbox before trying again." : "Evidence sent."});
        return;
      }
      const replacement = requestRow({...item,state:"accepted"});
      const onSummary = document.activeElement === summary;
      replacement.querySelector("details").open = detail.open;
      entry.replaceWith(replacement);
      if (focus) replacement.querySelector("textarea").focus();
      else if (onSummary) replacement.querySelector("summary").focus();
    }
  }
  function roundCheck(item) {
    const entry = node("li");
    const action = button("",() => showRound(item.round_id),"decision-row");
    action.dataset.kind = "round";
    const badge = node("span","Check round","decision-kind");
    badge.prepend(icon("rounds"));
    const title = node("strong",item.outcome);
    title.dir = "auto";
    const count = node("span",item.attention === 1 ? "1 needs attention" : item.attention + " need attention","task-owner");
    title.title = item.outcome;
    action.append(title,count,badge,deadline(item.due_at),icon("next"));
    entry.append(action);
    return entry;
  }
  function deadline(stamp, due = true) {
    const time = node("time");
    time.dateTime = stamp;
    time.dataset.when = due ? "due" : "requested";
    time.title = new Date(stamp).toLocaleString();
    time.append(node("span"),node("span"));
    return time;
  }
  function showDeadlines() {
    const now = new Date();
    let next = Infinity;
    for (const time of list.querySelectorAll("time[data-when]")) {
      const stamp = new Date(time.dateTime), due = time.dataset.when === "due";
      const format = stamp.getFullYear() === now.getFullYear() ? date : fullDate;
      const late = due && stamp <= now;
      time.classList.toggle("late",late);
      const label = late ? "Overdue " : due ? "Due " : "Requested ";
      const value = format.format(stamp);
      if (time.firstElementChild.textContent !== label) time.firstElementChild.textContent = label;
      if (time.lastElementChild.textContent !== value) time.lastElementChild.textContent = value;
      if (due && !late) next = Math.min(next,stamp - now);
    }
    // Update the visible deadline without fetching the list or displacing focus.
    if (Number.isFinite(next)) deadlineTimer = setTimeout(showDeadlines,Math.min(next,86400000));
  }
  function columns(hasRounds) {
    const labels = node("li","","decision-columns");
    labels.setAttribute("aria-hidden","true");
    labels.append(node("span",hasRounds ? "Task or round" : "Task"),
      node("span",hasRounds ? "Employee or team" : "AI employee"),
      node("span","Next step"),node("span","Timing"));
    return labels;
  }
  function row(item,index) {
    const entry = node("li");
    const action = button("",() => {
      last = {id:item.task_id,index};
      inspect(item.task_id, item.kind === "computer" ? "computer" : "");
    },"decision-row");
    action.dataset.task = item.task_id;
    action.dataset.kind = item.kind;
    action.setAttribute("aria-haspopup","dialog");
    action.setAttribute("aria-controls","task-dialog");
    const [label,symbol] = kinds[item.kind];
    const badge = node("span",label,"decision-kind");
    badge.prepend(icon(symbol));
    const task = node("strong",item.title);
    task.dir = "auto";
    task.title = item.title;
    const worker = owner(item.seat_id);
    const who = node("span","","task-owner");
    if (worker) who.append(avatar(worker));
    who.append(node("span",worker?.label || worker?.name || "Assigned employee"));
    const time = deadline(item.due_at || item.requested_at, Boolean(item.due_at));
    action.append(task,who,badge,time,icon("next"));
    entry.append(action);
    return entry;
  }
  function reset() {
    ticket++;
    clearTimeout(deadlineTimer);
    checkingDrafts = undefined;
    unfiltered = false;
    cursor = undefined;
    requests.hidden = true;
    requests.replaceChildren();
    reply.textContent = "";
    list.removeAttribute("aria-busy");
    list.replaceChildren();
    more.hidden = first.hidden = true;
    status.textContent = "";
  }
  function offers(count) {
    const entry = node("li");
    const action = button("", showHandoffs, "decision-handoffs");
    action.append(icon("handoffs"),node("strong", count === 1
      ? "1 handoff awaiting review" : count.toLocaleString() + " handoffs awaiting review"),icon("next"));
    entry.append(action);
    return entry;
  }
  function restore() {
    if (!last || !open || byId("task-dialog").open) return;
    const from = last;
    if (list.hasAttribute("aria-busy")) { heading.focus(); return; }
    last = null;
    if (![document.body,heading].includes(document.activeElement)) return;
    const buttons = Array.from(list.querySelectorAll(".decision-row[data-task]"));
    const fallback = list.querySelector("button") || (!first.hidden ? first : heading);
    (buttons.find(b => b.dataset.task === from.id) || buttons[Math.min(from.index,buttons.length-1)] || fallback).focus();
  }
  async function load(after,focus = false,feedback) {
    // When a second read replaces one in flight the previous editors are already detached.
    const drafts = checkingDrafts || unsentReplies();
    reset();
    if (!open) return;
    // Remember only the boundary. Each refresh must re-read current decisions.
    boundary = after;
    const request = ticket, params = new URLSearchParams({limit:25});
    if (seat.value) params.set("seat",seat.value);
    if (kind.value) params.set("kind",kind.value);
    if (after) params.set("after",after);
    unfiltered = !after && !kind.value && !seat.value;
    if (unfiltered) checkingDrafts = drafts;
    if (focus) heading.focus();
    if (feedback) {
      reply.textContent = feedback.message;
      reply.classList.toggle("error",feedback.failed);
      if (feedback.focus) reply.focus();
    }
    list.setAttribute("aria-busy","true");
    list.append(node("li","Checking for decisions...","task-loading"));
    try {
      const page = await api("/decisions?" + params);
      if (request !== ticket) return;
      list.replaceChildren(...page.items.map(row));
      cursor = page.next_after;
      first.hidden = !after;
      more.hidden = !cursor;
      const filtered = kind.value || seat.value;
      const pending = unfiltered && page.incoming_handoffs > 0;
      const personal = unfiltered && page.employee_requests?.length;
      const checks = unfiltered ? page.round_checks || [] : [];
      if (personal) showRequests(page.employee_requests,page.more_employee_requests,drafts);
      list.prepend(...checks.map(roundCheck));
      if (checks.length || page.items.length) {
        list.prepend(columns(checks.length));
        showDeadlines();
      }
      if (pending) list.prepend(offers(page.incoming_handoffs));
      if (!page.items.length && !pending && !personal && !checks.length) {
        list.append(after ? empty("No more decisions","Return to the first page to check for changes.") :
          filtered ? empty("No matching decisions","Try another employee or type of review.",
            button("Clear filters",() => { kind.value = seat.value = ""; load(null,true); },"secondary")) :
            empty("Nothing needs your review","Actions, uncertain results and outcomes for you to check will appear here."));
      }
      status.textContent = (personal ? "Colleagues have requested your help. " : "") +
        page.items.length + (page.items.length === 1 ? " task decision" : " task decisions") +
        " on this page." + (pending ? " Incoming handoffs are waiting for review." : "") +
        (checks.length ? " Team rounds need attention." : "");
    } catch (error) {
      if (request !== ticket) return;
      const note = error.status === 409 ? "Choose a decision type or employee to narrow the list." :
        "Refresh to check current access and requests.";
      first.hidden = !after;
      list.replaceChildren(empty("Could not load your inbox",note,button("Try again",() => load(after,true),"secondary")));
      status.textContent = note;
    } finally {
      if (request === ticket) {
        checkingDrafts = undefined;
        list.removeAttribute("aria-busy");
        if (focus && document.activeElement === heading) {
          (requests.querySelector("summary") || list.querySelector("button") || (after ? first : refresh)).focus();
        }
        restore();
      }
    }
  }
  refresh.append(icon("rounds"));
  refresh.onclick = () => load(boundary);
  more.onclick = () => load(cursor,true);
  kind.onchange = seat.onchange = () => load();
  byId("team-review").onclick = showTasks;
  return {
    show(value) {
      open = value;
      last = null;
      if (!open) return reset();
      heading.focus({preventScroll:true});
      load();
    },
    update(people) {
      const selected = seat.value;
      seat.replaceChildren(new Option("All employees",""),...people.map(s => new Option(s.label || s.name,s.id)));
      if (people.some(person => person.id === selected)) seat.value = selected;
      if (open) load(selected === seat.value ? boundary : null);
    },
    closed:restore,
    clear() {
      open = false;
      boundary = null;
      last = null;
      pendingReplies.clear();
      reset();
      kind.value = "";
      seat.replaceChildren();
    }
  };
}
