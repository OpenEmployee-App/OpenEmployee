const root = "/enterprise/quarantine";
const labels = {
  pending:"Needs review", offered:"Waiting for requester", released:"Replacement accepted",
  kept:"Kept blocked", withdrawn:"Offer withdrawn", expired:"Expired", stale:"Scope changed"
};
const clock = new Intl.DateTimeFormat(undefined, {
  dateStyle:"medium",timeStyle:"short"
});
const date = value => clock.format(new Date(value));

export function blockedRequests({ node, supervision, request, current, expired }) {
  const group = node("details"), body = node("div");
  group.append(node("summary","Blocked requests"),body);
  supervision.append(group);
  let clear;
  group.ontoggle = () => {
    clear?.();
    if (group.open) clear = render(body,node,request,() => current() && group.open,false,expired);
  };
}

export function maskedRequests({ panel, node, request, current }) {
  const body = node("div");
  panel.append(node("h3","Blocked content"),body);
  render(body,node,request,current,true);
}

function render(body,node,request,current,mine,expired) {
  body.className = "access-review quarantine";
  const bar = node("div","","actions"), results = node("div");
  const notice = node("p","","notice");
  notice.setAttribute("role","status");
  const refresh = action("Refresh requests",() => load());
  const history = action("Decision history",() => { past = !past; load(); });
  bar.append(refresh);
  if (!mine) bar.append(history);
  body.replaceChildren(bar,notice,results);
  let past = false, generation = 0, timer, deadline = Infinity;
  const visible = number => generation === number && current() && body.isConnected;
  function action(text, run, css = "secondary") {
    const button = node("button",text,css);
    button.type = "button";
    button.onclick = run;
    return button;
  }
  function reset() {
    generation++;
    clearTimeout(timer);
    deadline = Infinity;
    results.replaceChildren();
  }
  function clear() {
    reset();
    body.replaceChildren();
  }
  function expire(number) {
    if (!visible(number)) return;
    error({status:409});
    if (mine) refresh.focus();
  }
  // Rechecking one offer may shorten the window, but can never extend
  // another card's earlier deadline. Include the full request round trip.
  function bound(number, cutoff) {
    const end = Math.min(deadline,cutoff);
    const remaining = end-performance.now();
    if (!Number.isFinite(remaining) || remaining <= 0) {
      expire(number);
      return false;
    }
    if (end < deadline) {
      deadline = end;
      clearTimeout(timer);
      timer = setTimeout(() => expire(number),Math.min(remaining,2147483647));
    }
    return true;
  }
  function error(problem) {
    reset();
    if (problem.status === 402 && expired) return expired();
    notice.classList.add("error");
    notice.textContent = ({
      401:"Sign in again to review requests.", 402:"Enterprise is inactive. The request stays blocked.",
      403:"This account cannot review the request.", 404:"This request is no longer available.",
      409:mine ? "This review is no longer current. Refresh requests to see what's still open."
        : "The request or its permissions changed. Refresh to see the latest decision."
    })[problem.status] || "Could not confirm the result. Refresh before making another decision.";
  }
  async function load(before, message) {
    reset();
    const number = generation, started = performance.now();
    notice.classList.remove("error");
    notice.textContent = "Checking requests...";
    history.textContent = past ? "Needs review" : "Decision history";
    try {
      const query = new URLSearchParams();
      if (before) query.set("before",before);
      if (past) query.set("history","true");
      const data = await request(root + (mine ? "/mine" : "") + (query.size ? "?" + query : ""));
      if (!visible(number)) return;
      const cutoff = Math.min(Date.parse(data.access_until),
        ...data.items.filter(row => row.status === "offered").map(row => Date.parse(row.expires_at)));
      const offset = started-Date.parse(data.checked_at);
      if (!bound(number,offset+cutoff)) return;
      notice.textContent = message || (data.items.length ? "" :
        past ? "No past decisions." : mine ? "No reviews waiting." : "No blocked requests need review.");
      for (const row of data.items) results.append(card(row,number,offset));
      if (data.before) results.append(action("Older requests",() => load(data.before)));
      if (before) results.append(action("Newest requests",() => load()));
    } catch (problem) { if (visible(number)) error(problem); }
  }
  function card(row,number,offset) {
    const item = node("article"), heading = node("div"), buttons = node("div","","actions");
    const file = row.source === "file";
    const inspection = file || row.source === "mail";
    const status = inspection ? ({offered:mine ? "One read" : "Offered",released:"Opened once"})[row.status] : null;
    heading.append(node("strong",row.seat),node("span",status || (mine ? "Your decision" : labels[row.status]),"badge"));
    const source = ({mail:"Inbox message",file:"Document excerpt",slack:"Slack",teams:"Teams"})[row.source] || "Direct request";
    item.append(heading,node("small",source + " / Review " + row.id.slice(0,8) + " / " + date(row.opened_at)));
    if (!mine) {
      const info = node("details");
      info.append(node("summary","Policy details"),
        node("small",(row.company_revision ? "Company policy " + row.company_revision : "Company defaults") +
          " / Employee policy " + row.policy_revision + " / Source rules " + row.rules_revision));
      item.append(info);
    }
    const endLabel = inspection ? "Open by " : "Accept by ";
    const end = node("p");
    if (row.status === "offered") {
      end.textContent = endLabel + date(row.expires_at);
      item.append(end);
    }
    if (past) {
      const time = row.released_at || row.withdrawn_at || row.decided_at;
      if (time) item.append(node("p","Decision recorded " + date(time)));
      return item;
    }
    item.append(buttons);
    let busy = false;
    const endpoint = root + (inspection ? "/"+row.source+"/" : "/") + row.id;
    async function send(path,payload,message) {
      if (busy || !visible(number)) return;
      busy = true;
      buttons.replaceChildren();
      try {
        const started = performance.now();
        const reply = await request(endpoint + "/" + path,
          {method:"POST", body:JSON.stringify(payload)});
        if (!visible(number)) return;
        if (path === "preview" || path === "read") {
          // Older direct-preview responses have no clock sample. Use
          // the earlier inbox sample, never the workstation's wall clock.
          const origin = path === "preview" && reply.checked_at === undefined
            ? offset : started-Date.parse(reply.checked_at);
          const expires = Date.parse(reply.expires_at);
          if (!bound(number,origin+expires)) return;
          if (expires < Date.parse(row.expires_at)) end.textContent = endLabel + date(expires);
        }
        if (inspection && path === "read") {
          const copy = node("div","","masked-text");
          if (file) copy.append(node("p",reply.excerpt));
          else copy.append(node("strong",reply.message.subject || "No subject"),node("p",reply.message.excerpt));
          const close = action(file ? "Close excerpt" : "Close message",()=>load(null,
            (file ? "Excerpt" : "Message")+" closed. The task stays blocked."));
          buttons.replaceChildren(copy,close);
          close.focus();
          return;
        }
        if (path !== "preview") return load(null,message);
        busy = false;
        const preview = node("p",reply.request,"masked-text");
        const accept = action("Accept and retry",() => {
          preview.remove();
          send("accept",{digest:reply.digest,task_revision:reply.task_revision},"Replacement accepted. Task queued.");
        },"");
        buttons.replaceChildren(preview,accept,action("Cancel",() => load()));
        accept.focus();
      } catch (problem) {
        if (visible(number)) {
          error(problem);
          if (problem.status === 409 && mine) refresh.focus();
        }
      }
    }
    async function invite(choose,keep,limit,duration) {
      const label = node("label","Team reviewer","review-reader"), picker = node("select");
      limit.classList.add("review-reader");
      const more = action("More reviewers",()=>page());
      const offer = action("Offer one read",()=>send("decision",{
        action:"offer_read",reviewer_id:picker.value,minutes:Number(duration.value)
      },(file ? "Masked excerpt" : "Masked email")+" offered to the reviewer."),"");
      label.append(picker);
      picker.add(new Option("Select a reviewer",""));
      picker.onchange = () => { offer.disabled = !picker.value; };
      offer.disabled = true;
      let cursor;
      async function page(){
        choose.disabled = more.disabled = true;
        try {
          const data = await request(endpoint+"/reviewers"+(cursor ? "?after="+cursor : ""));
          if (!visible(number) || busy) return;
          for (const candidate of data.items) {
            picker.add(new Option(candidate.name+" / "+candidate.id.slice(0,8),candidate.id));
          }
          cursor = data.after;
          if (picker.options.length===1) {
            buttons.replaceChildren(node("p","No team reviewer has an active passkey."),keep);
          } else {
            buttons.replaceChildren(label,limit,offer,keep);
            if (cursor) buttons.append(more);
            picker.focus();
          }
        } catch (problem) { if (visible(number)) error(problem); }
        finally { more.disabled = false; }
      }
      await page();
    }
    if (mine && inspection) {
      buttons.before(node("p",file ? "Opens once. The file stays private and the task stays blocked."
        : "Opens once. The sender is unverified and the task stays blocked."));
      buttons.append(action(file ? "Open masked excerpt" : "Open masked email",()=>send("read",{}),""));
    } else if (mine) {
      buttons.append(action("Review masked request",() => send("preview",{})));
    } else if (row.status === "offered") {
      buttons.append(action("Withdraw offer",() => send("withdraw",{},"Offer withdrawn. The request stays blocked.")));
    } else {
      const label = node("label","Offer valid for"), picker = node("select");
      for (const minutes of [5,10,15,30]) picker.add(new Option(minutes+" minutes",minutes));
      picker.value = "10";
      label.append(picker);
      if (inspection) {
        const keep = action("Keep blocked",()=>send("decision",{action:"keep_blocked"},
          file ? "Document kept blocked." : "Message kept blocked."));
        buttons.before(node("p","Allow one masked read by a team reviewer. The task stays blocked."));
        const choose = action("Choose reviewer",()=>invite(choose,keep,label,picker));
        buttons.append(choose,keep);
        return item;
      }
      buttons.before(node("p","The requester can review a copy with blocked text removed. Only they can accept it."));
      buttons.append(label,action("Offer masked copy",() => send("decision",
        {action:"offer_mask",minutes:Number(picker.value)},"Sent for the requester's review."),""),
        action("Keep blocked",() => send("decision",{action:"keep_blocked"},"Request kept blocked.")));
    }
    return item;
  }
  const panel = body.closest("#administration");
  if (mine && panel) {
    const observer = new MutationObserver(() => {
      if (!current() || !panel.isConnected) { observer.disconnect(); clear(); }
      else if (panel.hidden) reset();
      else load();
    });
    observer.observe(panel,{attributes:true,attributeFilter:["hidden"]});
    if (!panel.hidden) load();
  } else load();
  return clear;
}
