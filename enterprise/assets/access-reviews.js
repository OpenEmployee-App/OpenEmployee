import { maskedRequests } from "./quarantine.js";

const api = "/enterprise/access-reviews";
const names = { pending:"Awaiting review", scheduled:"Scheduled", kept:"Kept", limited:"Time limited", suspended:"Suspended",
  stale:"Review outdated", expired:"Review expired", withdrawn:"Withdrawn", removed:"Removed" };
const clock = new Intl.DateTimeFormat(undefined, {
  month:"short", day:"numeric", year:"numeric", hour:"numeric", minute:"2-digit", timeZoneName:"short"
});
const until = raw => raw ? clock.format(new Date(raw)) : "No scheduled end";
const permissions = row => row.permissions.map(value => value.replaceAll("_"," ")).join(", ");
const scope = row => ({ role_id:row.id, revision:row.revision, subject_id:row.subject_id });
const groupRoute = item => item.group_label + " / " + item.seat_label;
const roleRoute = item => item.group_label + " / " + item.role_label;
const roleImpact = item => item.member_count + (item.member_count === 1 ? " member" : " members") +
  " in this group. " + item.retained_count + " would keep this role through another assignment.";
const roleBoundary = "Other roles, group membership and task requests stay unchanged.";
const groupEffect = item => item.member_count + (item.member_count === 1 ? " member can" : " members can") +
  " send new tasks to " + item.seat_label + " through this group.";
const groupKey = item => "Group " + item.group_id + " (revision " + item.group_revision +
  (item.route_revision ? ", now " + item.route_revision + " after another campaign decision" : "") +
  (item.role_id ? ") / Role " + item.role_id + " (revision " + item.role_revision + ")"
    : ") / AI employee " + item.seat_id + " (revision " + item.seat_revision + ")");
const otherAccess = "Separate grants still apply. Existing tasks and group membership stay unchanged.";

export function mount({ panel, node, request, current, assigned, requested }) {
  if (!document.getElementById("enterprise-style")) {
    const sheet = node("link");
    Object.assign(sheet, { id:"enterprise-style", rel:"stylesheet", href:"/assets/enterprise.css" });
    document.head.append(sheet);
  }
  const title = node("h2", assigned.has_other_reviews ? "Reviews" : "Access reviews");
  title.id = "reviews-heading";
  panel.setAttribute("aria-labelledby", title.id);
  panel.append(title);
  if (assigned.has_other_reviews) {
    maskedRequests({ panel, node, request, current });
    if (!assigned.items.length) return;
    panel.append(node("h3","Access reviews"));
  }
  render({ panel, node, request, current, assigned, requested });
}

export function accessReviews({ node, request, supervision, current, expired }) {
  const group = node("details");
  const body = node("div");
  group.append(node("summary","Access reviews"),body);
  supervision.append(group);
  let view;
  group.ontoggle = () => {
    view?.dispose();
    body.replaceChildren();
    if (group.open) view = render({ panel:body, node, request,
      current:() => current() && group.open, expired });
  };
}

function render({ panel, node, request, current, assigned, requested, expired }) {
  const reviewing = !!assigned;
  const wrap = node("div","","access-review");
  const notice = node("p","","notice"), list = node("div","","access-list"), actions = node("div","","actions");
  const refresh = button("Refresh reviews",()=>load());
  notice.setAttribute("role","status");
  actions.append(refresh);
  let dueOnly = false, reminderTimer, showStops = false;
  if (reviewing) {
    const due = button("Due soon",()=>{
      dueOnly = !dueOnly;
      due.setAttribute("aria-pressed",String(dueOnly));
      load();
    });
    due.setAttribute("aria-pressed","false");
    actions.append(due);
  } else {
    const history = button("Emergency suspensions",()=>{
      showStops = !showStops;
      campaign = null;
      history.textContent = showStops ? "Back to reviews" : "Emergency suspensions";
      refresh.textContent = showStops ? "Refresh suspensions" : "Refresh reviews";
      load();
    });
    actions.append(history);
  }
  wrap.append(actions,notice,list);
  panel.append(wrap);
  let version = 0, timer, modal;
  const active = n => n === version && current() && panel.isConnected;
  function button(text, run, css = "secondary") {
    const control = node("button",text,css);
    control.type = "button";
    control.onclick = run;
    return control;
  }
  function field(title, control) {
    const label = node("label",title);
    label.append(control);
    return label;
  }
  function repeats() {
    const frequency = node("select"), count = node("input");
    for (const [label,days] of [["Once",0],["Daily",1],["Weekly",7],["Every 30 days",30],["Every 90 days",90]]) {
      frequency.add(new Option(label,String(days)));
    }
    Object.assign(count,{type:"number",min:2,max:12,value:3,required:true});
    return {frequency,count,runCount:field("Total cycles",count)};
  }
  function ref() {
    const input = node("input");
    Object.assign(input,{ required:true, maxLength:64, pattern:"[a-zA-Z0-9_.\\/\\-]+",
      title:"Use a case number, without spaces or sensitive information.",placeholder:"e.g. CASE-314" });
    return input;
  }
  function tell(message, error = false) {
    notice.classList.toggle("error",error);
    notice.textContent = message;
  }
  function dispose() {
    ++version;
    clearTimeout(timer);
    clearTimeout(reminderTimer);
    modal?.close();
  }
  function failure(error, n, stopping = false) {
    if (!active(n)) return;
    modal?.close();
    list.replaceChildren();
    if ([401,402,403,404].includes(error.status)) {
      tell("This review is no longer available.",true);
      if (error.status === 402) expired?.();
    } else if (error.status === 409) {
      tell("The review or access changed. Refresh before deciding.",true);
    } else if (error.status === 422) {
      tell("Check the reviewer, references and time limits, then refresh.",true);
    } else if (stopping) {
      tell("Could not confirm the suspension. Check Emergency suspensions for your case reference before trying again.",true);
    } else {
      tell("Could not confirm the change. Refresh to check the latest record.",true);
    }
    refresh.focus();
  }
  function groupDetails(item) {
    const identity = node("details");
    identity.append(node("summary","Grant details"));
    const grants = Array.isArray(item) ? item : [item];
    for (const grant of grants) {
      const detail = node("p");
      if (grants.length > 1) detail.append(node("strong",groupRoute(grant)),node("br"));
      detail.append(node("small",groupKey(grant)+(grant.reviewer_id ? " / Reviewer "+grant.reviewer_id : "")));
      identity.append(detail);
    }
    return identity;
  }
  function confirm(title, lines, path, data, accept, success, evidence = true, grant) {
    const n = version;
    if (!active(n)) return;
    const box = modal = node("dialog","","usage-dialog access-dialog");
    box.setAttribute("aria-label",title);
    const form = node("form"), controls = node("div","","actions"), reference = ref();
    const back = button("Back",()=>box.close());
    const save = button(accept,null,["Suspend access","Remove request access","Remove group role"].includes(accept) ? "stop-access" : "");
    save.type = "submit";
    controls.append(back,save);
    if (evidence) form.append(field("Decision reference",reference));
    form.append(controls);
    box.append(node("h3",title),...lines.map(text=>node("p",text)));
    if (grant && (Array.isArray(grant) || grant.group_id)) box.append(groupDetails(grant));
    box.append(form);
    box.onclose = () => box.remove();
    form.onsubmit = async event => {
      event.preventDefault();
      if (!active(n) || save.disabled) return;
      back.disabled = save.disabled = true;
      box.oncancel = e => e.preventDefault();
      const body = evidence ? {...data,reference:reference.value.trim()} : data;
      try {
        await request(api+path,{method:"POST",body:JSON.stringify(body)});
      } catch (err) {
        if (!active(n)) return;
        if (!reviewing || !grant || !body.decision || (err.status && err.status < 500)) {
          failure(err,n,path === "/suspend");
          return;
        }
        // A completed decision disappears from the inbox. Check this vote
        // once without sending another decision or loading admin history.
        try {
          const check = await request(api+"/mine/receipt",{method:"POST",body:JSON.stringify({
            id:grant.id,kind:grant.kind || "direct",decision:body.decision,reference:body.reference
          })});
          if (check?.confirmed !== true) throw new Error();
          success = "Confirmed your saved decision.";
        } catch (checkError) {
          if (!active(n)) return;
          failure(checkError,n);
          if (![401,402,403].includes(checkError.status)) {
            tell("Could not confirm your decision. Ask the review owner to check your reference before trying again.",true);
          }
          return;
        }
      }
      box.close();
      if (active(n)) await load(success);
    };
    wrap.append(box);
    box.showModal();
    (evidence ? reference : back).focus();
  }
  function row(item) {
    const card = node("article"), heading = node("div");
    const group = item.kind === "group_request";
    const inherited = item.kind === "group_role";
    const person = inherited ? roleRoute(item) : group ? groupRoute(item) : item.subject + " / " + item.label;
    heading.append(node("strong",person),node("span",item.reminder_due ? "Due soon" : names[item.status],
      item.reminder_due ? "badge review-due" : "badge"));
    card.append(heading,node("p",item.purpose),node("small",group
      ? "Group request access at review: " + item.member_count + (item.member_count === 1 ? " member" : " members")
      : "Permissions: " + permissions(item)));
    const details = node("dl");
    function fact(title, value) {
      const entry = node("div");
      entry.append(node("dt",title),node("dd",value));
      details.append(entry);
    }
    fact("Owner",item.owner);
    fact("Reviewer",item.reviewer);
    fact(item.campaign_id ? "Campaign" : "Request",item.reference);
    if (item.campaign_id && !group) fact("Role",item.role_id.slice(0,8)+" / revision "+item.revision);
    fact(item.decided_at ? "Decided" : "Due",until(item.decided_at || item.deadline));
    if (item.evidence) fact("Decision",item.evidence);
    if (item.status === "limited") fact("Scheduled end at review",until(item.limit_until));
    if (item.status === "scheduled") fact("Starts",until(item.starts_at));
    if (inherited) {
      fact("Group size",item.member_count + (item.member_count === 1 ? " member" : " members"));
      fact("Also assigned",String(item.retained_count));
      fact("Role end",until(item.prior_expiry));
    } else if (!group && (item.status === "pending" || item.status === "scheduled")) {
      fact("Current end",until(item.prior_expiry));
      fact("Proposed end",until(item.limit_until));
    }
    card.append(details);
    if (group || inherited) card.append(groupDetails(item));
    const decisions = node("div","","actions");
    if (item.campaign_id && !reviewing && !campaign) {
      decisions.append(button("View campaign",()=>{ campaign = item.campaign_id; load(); }));
    }
    if (inherited && reviewing && item.status === "pending") {
      const path = "/group-roles/" + item.id + "/decision";
      decisions.append(
        button("Keep group role",()=>confirm("Keep this group role?",
          [person,permissions(item),"Current role end: "+until(item.prior_expiry)],path,
          {decision:"keep"},"Keep group role","Decision saved.",true,item)),
        button("Remove group role",()=>confirm("Remove this group role?",
          [person,permissions(item),roleImpact(item),roleBoundary],path,
          {decision:"remove"},"Remove group role","Decision saved.",true,item),"secondary danger"));
    } else if (group && reviewing && item.status === "pending") {
      const path = "/group-requests/" + item.id + "/decision";
      decisions.append(
        button("Keep request access",()=>confirm("Keep request access?",
          [person,groupEffect(item)],path,{decision:"keep"},"Keep request access","Decision saved.",true,item)),
        button("Remove request access",()=>confirm("Remove request access?",
          [person,item.member_count + (item.member_count === 1 ? " member" : " members") +
            " will lose this route for new tasks.",otherAccess,
            ...(item.campaign_id ? ["This also stops any future cycles of this campaign."] : [])],
          path,{decision:"remove"},"Remove request access","Decision saved.",true,item),"secondary danger"));
    } else if (reviewing && item.status === "pending") {
      for (const [action,caption,description] of [
        ["keep","Keep access","This keeps the current permissions and end date."],
        ["limit","Set time limit","Access will end on " + until(item.limit_until) + "."],
        ["suspend","Suspend access","This stops the permissions provided by this role immediately."]
      ]) decisions.append(button(caption,()=>confirm(caption + "?",[person,permissions(item),description],
        "/" + item.id + "/decision",{decision:action},caption,"Decision saved.",true,item), action === "suspend" ? "secondary danger" : "secondary"));
    } else if (!reviewing && item.owner_id === owner && ["pending","scheduled"].includes(item.status)) {
      decisions.append(button("Withdraw request",()=>confirm("Withdraw this review?",
        [person,group ? "The group keeps its current request access." : "The grant stays as it is.",
          ...(item.campaign_id ? ["This also stops any future cycles of this campaign."] : [])],
        (inherited ? "/group-roles/" : group ? "/group-requests/" : "/")+item.id+"/withdraw",{},"Withdraw request","Review withdrawn.")));
    }
    if (decisions.childElementCount) card.append(decisions);
    return card;
  }
  function suspension(item) {
    const entry = node("article"), heading = node("div"), details = node("details");
    heading.append(node("strong",item.subject + " / " + (item.label || "Role " + item.role_id.slice(0,8))),
      node("span","Suspended","badge"));
    entry.append(heading, node("p",item.reference + " · " + until(item.at) + " · " + item.actor));
    if (item.prior_limit) entry.append(node("small","Earlier review " + item.review_reference +
      ": access was due to end " + until(item.prior_limit) + "."));
    details.append(node("summary","Grant details"),node("p","Role " + item.role_id + " / revision " + item.revision),
      node("p","Employee " + item.subject_id),node("p","Administrator " + item.actor_id));
    entry.append(details);
    return entry;
  }
  let owner, campaign, groupMode;
  function summary(items, schedule = []) {
    const section = node("section","","access-campaign");
    section.append(button("All reviews",()=>{ campaign = null; load(); }));
    if (!items.length) return section;
    const first = items[0];
    const open = items.filter(item=>["pending","scheduled"].includes(item.status));
    const group = first.kind === "group_request";
    const decided = items.filter(item=>["kept","limited","suspended","removed"].includes(item.status));
    const closed = items.length - open.length - decided.length;
    section.append(node("h3","Campaign / " + first.reference),
      node("p",decided.length + " decided, " + open.length + " outstanding, " + closed + " closed without a decision."));
    const future = schedule.filter(window=>window.state === "scheduled");
    if (schedule.length > 1) {
      const reasons = { recovery_changed:"Recovery state changed", review_conflict:"Another active review overlaps",
        term_changed:"Enterprise term changed", owner_changed:"Owner changed",
        reviewer_changed:"Reviewer or passkey changed", appointment_changed:"Appointment changed",
        policy_changed:"Worker or company policy changed", route_changed:"Group or route changed",
        route_removed:"A reviewer removed a route" };
      const timeline = node("ol","","review-schedule");
      for (const cycle of schedule) {
        const line = node("li");
        const states = {scheduled:"Scheduled", missed:"Window missed", blocked:"Stopped", stopped:"Stopped by owner",
          opened:cycle.id === campaign ? "Viewing" : "Opened"};
        const status = states[cycle.state];
        const detail = cycle.reason ? reasons[cycle.reason] || "Needs a new review" : cycle.evidence;
        const label = node("div");
        label.append(node("strong","Cycle " + cycle.cycle + " / " + status),node("small",until(cycle.scheduled_for)));
        if (detail) label.append(node("small",detail));
        line.append(label);
        if (cycle.state === "opened" && cycle.id !== campaign) {
          line.append(button("View cycle "+cycle.cycle,()=>{ campaign = cycle.id; load(); }));
        }
        timeline.append(line);
      }
      section.append(timeline);
      if (future.length && first.owner_id === owner) {
        section.append(button("Stop repeats",()=>confirm("Stop future reviews?",[
          group ? first.reference : first.reference + " / " + first.reviewer,
          future.length + " future windows will be canceled. Open reviews and permissions stay in place."
        ],(group ? "/group-requests" : "")+"/campaigns/"+campaign+"/stop-repeats",{},"Stop repeats","Future reviews stopped.")));
      }
    }
    if (open.length && first.owner_id === owner) {
      section.append(button("Withdraw remaining",()=>confirm("Withdraw remaining reviews?",
        [group ? first.reference : first.reference + " / " + first.reviewer,
         ...open.map(item=>group ? groupRoute(item)+" / "+item.reviewer
           : item.subject + " / " + item.label + " / " + item.role_id.slice(0,8)),
         ...(future.length ? ["This also stops all future cycles."] : []),
         "Completed decisions and existing permissions stay in place."],
        (group ? "/group-requests" : "")+"/campaigns/"+campaign+"/withdraw",{},"Withdraw remaining","Outstanding reviews withdrawn.",true,group ? open : null)));
    }
    return section;
  }
  function setup(view) {
    if (!view.group_grants?.length && !view.group_roles?.length) return roleSetup(view);
    const box = node("div"), modes = node("div","","actions"), body = node("div");
    const options = new Map([["Direct roles",roleSetup]]);
    if (view.group_roles?.length) options.set("Group roles",inheritedSetup);
    if (view.group_grants?.length) options.set("Group requests",groupSetup);
    const pick = name => {
      groupMode = name;
      for (const choice of modes.children) choice.setAttribute("aria-pressed",String(choice.textContent === name));
      body.replaceChildren(options.get(name)(view));
    };
    for (const name of options.keys()) modes.append(button(name,()=>pick(name)));
    box.append(modes,body);
    pick(options.has(groupMode) ? groupMode : view.grants.length ? "Direct roles" :
      view.group_roles?.length ? "Group roles" : "Group requests");
    return box;
  }
  function inheritedSetup(view) {
    const form = node("form"), choices = node("select"), reviewer = node("select");
    const purpose = node("input"), reference = ref(), due = node("input");
    const preview = node("div","","access-permissions"), fields = node("div","","access-fields");
    const tools = node("div","","actions"), submit = button("Check request",null,"");
    const roles = new Map(), people = new Map();
    choices.required = reviewer.required = true;
    Object.assign(purpose,{required:true,maxLength:240,placeholder:"e.g. Seasonal help desk access"});
    Object.assign(due,{required:true,type:"number",min:1,max:168,value:24});
    submit.type = "submit";
    function options(control,rows,caption,label,excluded = []) {
      const prior = control.value;
      control.replaceChildren(new Option(caption,""));
      const seen = new Set(), duplicates = new Set();
      for (const value of rows.values()) {
        const name = label(value);
        if (seen.has(name)) duplicates.add(name);
        seen.add(name);
      }
      for (const [id,item] of rows) if (!excluded.includes(id)) {
        const name = label(item);
        control.add(new Option(name + (duplicates.has(name) ? " / " + id : ""),id));
      }
      if (rows.has(prior) && !excluded.includes(prior)) control.value = prior;
    }
    function choose() {
      const item = roles.get(choices.value);
      options(reviewer,people,"Choose an independent reviewer",row=>row.name,item?.excluded_reviewers);
      reviewer.disabled = !item || reviewer.options.length === 1;
      submit.disabled = !item || !reviewer.value;
      preview.replaceChildren();
      if (!item) {
        preview.textContent = "Review an administrative role assigned to a local group.";
        return;
      }
      preview.append(node("strong",permissions(item)),node("p",roleImpact(item)),
        node("small","Role end: " + until(item.prior_expiry)),groupDetails(item));
      if (reviewer.disabled) preview.append(node("p","Choose a reviewer with a personal passkey who does not hold this role."));
    }
    function add(page) {
      for (const row of page.group_roles) roles.set(row.group_id+"/"+row.role_id,row);
      for (const person of page.reviewers) people.set(person.id,person);
      options(choices,roles,"Choose a group and role",roleRoute);
      choose();
    }
    for (const [kind,caption] of [["next_group_role","More group roles"],["next_reviewer","More reviewers"]]) {
      let cursor = view[kind];
      if (!cursor) continue;
      const more = button(caption,async()=>{
        const n = version;
        more.disabled = true;
        try {
          const query = kind === "next_reviewer" ? {after_reviewer:cursor} :
            {after_group_role:cursor.role_id,after_role_group:cursor.group_id};
          const page = await request(api + "?" + new URLSearchParams(query));
          if (!active(n) || !form.isConnected) return;
          add(page);
          cursor = page[kind];
          if (!cursor) more.remove();
        } catch (error) { if (form.isConnected) failure(error,n); }
        finally { more.disabled = false; }
      });
      tools.append(more);
    }
    add(view);
    choices.onchange = () => { reviewer.value = ""; choose(); };
    reviewer.onchange = () => { submit.disabled = !choices.value || !reviewer.value; };
    fields.append(field("Group and role",choices),field("Reviewer",reviewer));
    form.append(fields,preview);
    if (tools.childElementCount) form.append(tools);
    const context = node("div","","access-fields");
    context.append(field("Why review this access?",purpose),field("Request reference",reference),field("Review within (hours)",due));
    form.append(context,submit);
    form.onsubmit = event=>{
      event.preventDefault();
      const item = roles.get(choices.value), person = people.get(reviewer.value);
      if (!item || !person || submit.disabled || !form.isConnected || !purpose.value.trim()) return;
      const {role_id,role_revision,group_id,group_revision,audience} = item;
      const end = Math.min(Date.parse(view.access_until),item.prior_expiry ? Date.parse(item.prior_expiry) : Infinity);
      confirm("Request a group role review?",[roleRoute(item),permissions(item),roleImpact(item),
        purpose.value.trim()+" / "+reference.value.trim(),
        reviewer.selectedOptions[0].text+" has up to "+due.value+(+due.value===1 ? " hour" : " hours")+
          " to keep or remove this role, no later than "+until(end)+".",roleBoundary],
        "/group-roles",{role_id,role_revision,group_id,group_revision,audience,reviewer_id:person.id,
          purpose:purpose.value.trim(),reference:reference.value.trim(),review_minutes:+due.value*60},
        "Request review","Review requested.",false,{...item,reviewer_id:person.id});
    };
    return form;
  }
  function groupSetup(view) {
    const form = node("form"), route = node("select"), person = node("select");
    const purpose = node("input"), reference = ref(), due = node("input");
    const summary = node("p","","access-permissions"), fields = node("div","","access-fields");
    const actions = node("div","","actions"), submit = button("Check request",null,"");
    submit.type = "submit";
    Object.assign(purpose,{required:true,maxLength:240,placeholder:"e.g. Seasonal support coverage"});
    Object.assign(due,{type:"number",min:1,max:168,value:24,required:true});
    const grants = new Map(), reviewers = new Map();
    const picked = new Map(), picks = node("div","","access-picks");
    const start = node("select"), reminder = node("select"), tools = node("div","","actions");
    for (const [minutes,label] of [[0,"Now"],[1,"In 1 minute"],[60,"In 1 hour"],[240,"In 4 hours"],
      [1440,"In 24 hours"],[4320,"In 3 days"],[10080,"In 7 days"]]) {
      const choice = new Option(label,minutes);
      choice.disabled = Date.parse(view.checked_at)+minutes*60000 >= Date.parse(view.access_until);
      start.add(choice);
    }
    for (const [minutes,label] of [[0,"No reminder"],[-1,"When review opens"],[60,"1 hour before"],
      [240,"4 hours before"],[1440,"24 hours before"]]) reminder.add(new Option(label,minutes));
    const startField = field("Start campaign",start), reminderField = field("In-app reminder",reminder);
    const {frequency,count,runCount} = repeats();
    const repeatField = field("Repeat campaign",frequency);
    function periods() {
      repeatField.hidden = frequency.disabled = !multiple;
      runCount.hidden = count.disabled = !multiple || !+frequency.value;
    }
    frequency.onchange = periods;
    let multiple = false;
    const toggle = button("Review multiple routes",()=>{
      multiple = !multiple;
      showPicked();
      choose();
      route.focus();
    });
    const include = button("Add route",()=>{
      const grant = grants.get(route.value);
      if (!grant || !person.value || picked.has(route.value) || picked.size >= 25 || !due.reportValidity()) return;
      const {group_id,group_revision,seat_id,seat_revision,roster} = grant;
      const review_minutes = +due.value*60;
      const data = {group_id,group_revision,seat_id,seat_revision,roster,reviewer_id:person.value,review_minutes};
      if (+reminder.value) data.remind_minutes = +reminder.value < 0 ? review_minutes : +reminder.value;
      picked.set(route.value,{grant:{...grant,reviewer_id:person.value},data,reminder:reminder.selectedOptions[0].text});
      route.value = "";
      person.value = "";
      showPicked();
      choose();
      route.focus();
    });
    function describe(entry) {
      const hours = entry.data.review_minutes/60;
      const reviewer = reviewers.get(entry.data.reviewer_id);
      const label = reviewer.name + (duplicateNames.has(reviewer.name) ? " ("+reviewer.id.slice(0,8)+")" : "");
      return label+" / "+hours+(hours === 1 ? " hour" : " hours")+" / "+entry.reminder;
    }
    function showPicked() {
      picks.replaceChildren();
      if (!multiple) return;
      const count = node("strong",picked.size ? picked.size+" of 25 routes selected" : "Add at least two routes");
      count.setAttribute("role","status");
      picks.append(count);
      for (const [key,entry] of picked) {
        const line = node("div"), info = node("div"), label = groupRoute(entry.grant);
        info.append(node("strong",label),node("small",describe(entry)),groupDetails(entry.grant));
        const remove = button("Remove",()=>{
          picked.delete(key);
          showPicked();
          choose();
          route.focus();
        });
        remove.setAttribute("aria-label","Remove "+label);
        line.append(info,remove);
        picks.append(line);
      }
    }
    route.required = person.required = true;
    route.add(new Option("Choose a group and AI employee",""));
    function repeated(labels) {
      const seen = new Set(), duplicates = new Set();
      for (const label of labels) {
        if (seen.has(label)) duplicates.add(label);
        seen.add(label);
      }
      return duplicates;
    }
    let duplicateNames = new Set();
    function choose() {
      const selected = grants.get(route.value), prior = person.value;
      const excluded = new Set(selected?.excluded_reviewers || []);
      person.replaceChildren(new Option("Choose an independent reviewer",""));
      for (const reviewer of reviewers.values()) if (!excluded.has(reviewer.id)) {
        person.add(new Option(reviewer.name+(duplicateNames.has(reviewer.name) ? " / "+reviewer.id : ""),reviewer.id));
      }
      if (reviewers.has(prior) && !excluded.has(prior)) person.value = prior;
      for (const option of route.options) option.disabled = multiple && picked.has(option.value);
      for (const option of reminder.options) option.disabled = +option.value > +due.value*60;
      if (reminder.selectedOptions[0]?.disabled) reminder.value = "0";
      toggle.setAttribute("aria-pressed",String(multiple));
      route.required = !multiple;
      person.required = !multiple || !!selected;
      due.disabled = multiple && !selected;
      startField.hidden = reminderField.hidden = tools.hidden = !multiple;
      periods();
      start.disabled = !multiple;
      reminder.disabled = !multiple || !selected;
      include.disabled = !selected || !person.value || picked.size>=25;
      submit.textContent = multiple ? "Check campaign" : "Check request";
      submit.disabled = multiple ? picked.size<2 || !!selected : !selected || !person.value;
      summary.hidden = multiple && !selected;
      summary.textContent = !selected ? "Review who can send new tasks through a local group."
        : groupEffect(selected) + (person.options.length > 1 ? "" :
          " Choose a reviewer outside the group with a personal passkey.");
    }
    function add(page) {
      for (const grant of page.group_grants) {
        const id = grant.group_id + "/" + grant.seat_id;
        if (grants.has(id)) continue;
        grants.set(id,grant);
        route.add(new Option(groupRoute(grant),id));
      }
      const duplicates = repeated(Array.from(grants.values(),groupRoute));
      for (const option of route.options) if (option.value) {
        const label = groupRoute(grants.get(option.value));
        option.text = label + (duplicates.has(label) ? " / " + option.value : "");
      }
      for (const reviewer of page.reviewers) reviewers.set(reviewer.id,reviewer);
      duplicateNames = repeated(Array.from(reviewers.values(),x=>x.name));
      showPicked();
      choose();
    }
    for (const [key,caption] of [["next_group_grant","More group grants"],["next_reviewer","More reviewers"]]) {
      let cursor = view[key];
      if (!cursor) continue;
      const more = button(caption,async()=>{
        const n = version;
        more.disabled = true;
        try {
          const query = key === "next_reviewer" ? {after_reviewer:cursor} :
            {after_group:cursor.group_id,after_seat:cursor.seat_id};
          const page = await request(api + "?" + new URLSearchParams(query));
          if (!active(n) || !form.isConnected) return;
          add(page);
          cursor = page[key];
          if (!cursor) more.remove();
        } catch (e) { if (form.isConnected) failure(e,n); }
        finally { more.disabled = false; }
      });
      actions.append(more);
    }
    add(view);
    route.onchange = person.onchange = choose;
    due.oninput = choose;
    fields.append(field("Group and AI employee",route),field("Reviewer",person),
      field("Review within (hours)",due),reminderField);
    const shared = node("div","","access-fields");
    shared.append(field("Why review this access?",purpose),field("Request reference",reference),startField,repeatField,runCount);
    tools.append(include);
    actions.append(submit);
    const mode = node("div");
    mode.append(toggle);
    form.append(mode,fields,summary,tools,picks,shared,actions);
    form.oninput = () => {
      if (notice.classList.contains("error")) tell("");
    };
    form.onsubmit = e => {
      e.preventDefault();
      if (multiple) {
        if (submit.disabled || !form.isConnected || picked.size < 2 || route.value) return;
        const entries = [...picked.values()];
        const days = +frequency.value, last = +start.value + (days ? days * 1440 * (+count.value-1) : 0);
        if (days && entries.some(entry=>entry.data.review_minutes > days*1440)) {
          tell("Choose a repeat interval at least as long as each review window.",true);
          frequency.focus();
          return;
        }
        const finalStart = Date.now()+last*60000;
        if (last > 365*1440 || finalStart >= Date.parse(view.access_until)) {
          tell("Every cycle must start within one year and before the current Enterprise term ends.",true);
          (days ? count : start).focus();
          return;
        }
        const details = {purpose:purpose.value.trim(),reference:reference.value.trim(),
          start_minutes:+start.value,grants:entries.map(entry=>entry.data)};
        if (days) details.repeat = {every_days:days,cycles:+count.value};
        confirm("Start a group review campaign?",[
          reference.value.trim()+" / "+purpose.value.trim(),
          start.selectedOptions[0].text+". Each review ends no later than "+until(view.access_until)+".",
          ...(days ? [frequency.selectedOptions[0].text+" / "+count.value+" cycles. Last start: "+until(finalStart)+".",
            "Removing or withdrawing a route stops future cycles."] : []),
          ...entries.map(entry=>groupRoute(entry.grant)+" / "+describe(entry)),
          "Each person decides separately. No permissions change when the campaign starts."
        ],"/group-requests/campaigns",details,
          "Request campaign","Campaign requested.",false,entries.map(entry=>entry.grant));
        return;
      }
      const grant = grants.get(route.value), reviewer = reviewers.get(person.value);
      if (!grant || !reviewer || submit.disabled || !form.isConnected) return;
      const {group_id,group_revision,seat_id,seat_revision,roster} = grant;
      confirm("Request a group access review?",[
        groupRoute(grant),groupEffect(grant),purpose.value.trim()+" / "+reference.value.trim(),
        person.selectedOptions[0].text+" has up to "+due.value+(+due.value === 1 ? " hour" : " hours")+
          " to keep or remove this route, no later than "+until(view.access_until)+".",
        otherAccess
      ],"/group-requests",{group_id,group_revision,seat_id,seat_revision,roster,reviewer_id:reviewer.id,
        purpose:purpose.value.trim(),reference:reference.value.trim(),review_minutes:+due.value*60},
      "Request review","Review requested.",false,grant);
    };
    return form;
  }
  function roleSetup(view) {
    const form = node("form"), grant = node("select"), person = node("select");
    const purpose = node("input"), reference = ref(), due = node("input"), limit = node("input");
    Object.assign(purpose,{placeholder:"e.g. Quarter-end reconciliation",required:true,maxLength:240});
    for (const [input,max,value] of [[due,168,24],[limit,720,168]]) {
      Object.assign(input,{type:"number",min:1,max,value,required:true});
    }
    const preview = node("p","","access-permissions"), tools = node("div","","actions");
    const submit = button("Check request",null,""), emergency = button("Suspend now",stop,"secondary danger");
    submit.type = "submit";
    const roles = new Map(), people = new Map();
    const selected = new Map(), picks = node("div","","access-picks");
    const delay = node("input");
    Object.assign(delay,{ type:"number", min:0, max:168, value:0, required:true });
    const start = field("Start in (hours)",delay);
    const {frequency,count,runCount} = repeats(), reminder = node("select");
    for (const [label,hours] of [["No reminder",0],["1 hour before",1],["4 hours before",4],["1 day before",24]]) {
      reminder.add(new Option(label,String(hours)));
    }
    const schedule = node("div","","access-fields");
    schedule.append(field("Repeat campaign",frequency),runCount,field("In-app reminder",reminder));
    function periods() {
      schedule.hidden = !multiple;
      runCount.hidden = count.disabled = !multiple || !+frequency.value;
    }
    frequency.onchange = periods;
    const add = button("Add role",addRole);
    let multiple = false;
    const toggle = button("Review multiple roles",()=>{
      multiple = !multiple;
      if (multiple && grant.value) addRole();
      else {
        selected.clear();
        choose();
      }
    });
    function addRole() {
      const item = roles.get(grant.value);
      if (!item || selected.has(item.id) || selected.size >= 25) return;
      selected.set(item.id,item);
      grant.value = "";
      choose();
      grant.focus();
    }
    function showPicked() {
      picks.replaceChildren();
      if (!multiple) return;
      const count = node("strong",selected.size+" of 25 roles selected");
      count.setAttribute("role","status");
      picks.append(count);
      for (const item of selected.values()) {
        const line = node("div"), title = item.subject+" / "+item.label;
        const remove = button("Remove",()=>{
          selected.delete(item.id);
          choose();
          grant.focus();
        });
        remove.setAttribute("aria-label","Remove "+title);
        const description = node("div");
        description.append(node("strong",title),node("small",item.id.slice(0,8)+" / "+permissions(item)+". Current end: "+until(item.expires_at)));
        line.append(description,remove);
        picks.append(line);
      }
      if (selected.size < 2) picks.append(node("small","Add at least two roles. Each gets a separate decision."));
    }
    grant.required = person.required = true;
    grant.add(new Option("Choose a grant",""));
    function options(page) {
      for (const role of page.grants) if (!roles.has(role.id)) {
        roles.set(role.id,role);
        grant.add(new Option(role.subject + " / " + role.label + " / " + role.id.slice(0,8),role.id));
      }
      for (const item of page.reviewers) people.set(item.id,item);
      choose();
    }
    function choose() {
      const role = roles.get(grant.value), previous = person.value;
      const choices = multiple ? [...selected.values()] : role ? [role] : [];
      const subjects = new Set(choices.flatMap(r=>[r.subject_id, ...(r.excluded_reviewers || [])]));
      person.replaceChildren(new Option("Choose another employee",""));
      for (const item of people.values()) if (!subjects.has(item.id)) {
        person.add(new Option(item.name + " / " + item.id.slice(0,8),item.id));
      }
      if (people.has(previous) && !subjects.has(previous)) person.value = previous;
      grant.required = !multiple;
      for (const option of grant.options) option.disabled = selected.has(option.value);
      toggle.textContent = multiple ? "Review one role" : "Review multiple roles";
      start.hidden = add.hidden = delay.disabled = !multiple;
      periods();
      add.disabled = !role || selected.size >= 25;
      emergency.hidden = multiple;
      submit.textContent = multiple ? "Check campaign" : "Check request";
      showPicked();
      preview.textContent = role ? "Permissions: " + permissions(role) + ". Current end: " + until(role.expires_at)
        : multiple ? "" : "Only active roles assigned directly to one employee are eligible.";
      emergency.disabled = multiple || !role;
      submit.disabled = !person.value || (multiple ? selected.size < 2 || !!role : !role);
    }
    function stop() {
      const role = roles.get(grant.value);
      if (!role) return;
      confirm("Suspend this role now?",[role.subject + " / " + role.label,permissions(role),
        "Other roles and source permissions are unchanged."],"/suspend",{grant:scope(role)},"Suspend access","Role suspended.");
    }
    grant.onchange = person.onchange = choose;
    for (const [key,caption] of [["role","More grants"],["reviewer","More reviewers"]]) {
      let after = view["next_" + key];
      if (!after) continue;
      const more = button(caption,async()=>{
        const n = version;
        more.disabled = true;
        try {
          const page = await request(api + "?after_" + key + "=" + after);
          if (!active(n)) return;
          options(page);
          after = page["next_" + key];
          if (!after) more.remove();
        } catch (e) { failure(e,n); }
        finally { more.disabled = false; }
      });
      tools.append(more);
    }
    options(view);
    if (!roles.size) return preview;
    const fields = node("div","","access-fields");
    fields.append(field("Employee and role",grant),field("Reviewer",person));
    form.append(fields,preview);
    if (view.reviewers.length) {
      const actions = node("div","","actions");
      actions.append(toggle,add);
      form.append(actions,picks);
    }
    if (tools.childElementCount) form.append(tools);
    if (view.reviewers.length) {
      const details = node("div","","access-fields");
      details.append(field("Why review this access?",purpose),field("Request reference",reference),start,
        field("Review within (hours)",due),field("Proposed end (hours from now)",limit));
      form.append(details,schedule);
    } else {
      form.append(node("small","A reviewer needs a personal passkey. Enroll a different employee before requesting a review."));
    }
    const controls = node("div","","actions");
    controls.append(submit,emergency);
    form.append(controls);
    form.oninput = () => {
      if (notice.classList.contains("error")) tell("");
    };
    form.onsubmit = event => {
      event.preventDefault();
      const role = roles.get(grant.value), reviewer = people.get(person.value);
      if ((!multiple && !role) || !reviewer || submit.disabled) return;
      const selection = multiple ? [...selected.values()] : [role];
      const after = multiple ? +delay.value : 0;
      const days = multiple ? +frequency.value : 0;
      const repeats = days ? +count.value-1 : 0;
      const last = days*24*repeats;
      const lead = multiple ? +reminder.value : 0;
      if (days && +due.value > days*24) {
        tell("End each review window before the next cycle begins.",true);
        due.focus();
        return;
      }
      if (lead > +due.value) {
        tell("Choose a reminder within the review window.",true);
        reminder.focus();
        return;
      }
      if (multiple && Date.now()+after*3600000 >= Date.parse(view.access_until)) {
        tell("The campaign must start before the current Enterprise term ends.",true);
        delay.focus();
        return;
      }
      if (days && (last+after > 365*24 || Date.now()+(last+after)*3600000 >= Date.parse(view.access_until))) {
        tell("Every cycle must start within one year and before the current Enterprise term ends.",true);
        count.focus();
        return;
      }
      if (+limit.value <= after + +due.value || selection.some(row=>row.expires_at && Date.now()+(last + +limit.value)*3600000 >= Date.parse(row.expires_at))) {
        tell("Choose an end after the review deadline but before the current grant ends.",true);
        limit.focus();
        return;
      }
      const details = { reviewer_id:reviewer.id,purpose:purpose.value.trim(),reference:reference.value.trim(),
        review_minutes:+due.value*60,limit_minutes:+limit.value*60 };
      if (multiple) {
        if (days) details.repeat = { every_days:days, cycles:repeats+1 };
        if (lead) details.remind_minutes = lead*60;
        confirm("Start a review campaign?",[
          details.reference + " / " + details.purpose,
          ...(days ? [frequency.selectedOptions[0].text+" / "+(repeats+1)+" cycles. Last start: "+until(Date.now()+(after+last)*3600000)+"."] : []),
          ...(lead ? ["In-app reminder: "+reminder.selectedOptions[0].text+" or when the review opens, whichever is later."] : []),
          reviewer.name + " will review " + selection.length + " roles, starting " +
          (after ? "in " + after + " hours" : "now") + ". Up to " + due.value + " hours to decide, no later than " + until(view.access_until) + ".",
          "If limited, access ends " + limit.value + " hours from now"+(days ? " for this cycle. Later cycles shift that date by the repeat interval" : "")+". Each decision is separate.",
          ...selection.map(row=>row.subject+" / "+row.label+" / "+row.id.slice(0,8)+" (revision "+row.revision+"): "+permissions(row))
        ],"/campaigns",{...details, grants:selection.map(scope),start_minutes:after*60},
        "Request campaign","Campaign requested.",false);
        return;
      }
      confirm("Request an access review?",[role.subject + " / " + role.label,permissions(role),
        reviewer.name + " has up to " + due.value + " hours to decide. The proposed limit is " + limit.value + " hours from the request.",
        "Current access stays in place until a decision or the original end date."],"",
        {...details,grant:scope(role)},
        "Request review","Review requested.",false);
    };
    return form;
  }
  async function load(message = "", before, initial, started = performance.now()) {
    const n = ++version;
    clearTimeout(timer);
    clearTimeout(reminderTimer);
    modal?.close();
    refresh.disabled = true;
    list.replaceChildren();
    tell(showStops ? "Loading suspensions..." : "Loading access reviews...");
    try {
      const query = new URLSearchParams();
      if (before) query.set("before",before);
      if (dueOnly) query.set("due_only","true");
      if (campaign) query.set("campaign_id",campaign);
      const page = initial || await request(api + (reviewing ? "/mine" : showStops ? "/suspensions" : "") + (query.size ? "?" + query : ""));
      if (!active(n)) return;
      const duration = Math.min(Date.parse(page.access_until),
        ...page.items.filter(x=>x.status === "pending").map(x=>Date.parse(x.deadline)),
        ...page.items.filter(x=>x.status === "scheduled").map(x=>Date.parse(x.starts_at)))
        - Date.parse(page.checked_at) - (performance.now()-started);
      if (duration <= 0) {
        tell("The review period changed. Refresh to check your access.",true);
        return;
      }
      owner = page.owner_id;
      if (showStops) list.append(node("h3","Emergency suspensions"),
        node("p",page.items.length ? "For current access, check the employee’s roles in Administration." : "No recorded emergency suspensions."));
      else if (campaign) list.append(summary(page.items,page.schedule));
      else if (!reviewing) list.append(setup(page),node("h3","Review history"));
      if (!showStops && !page.items.length) list.append(node("p",dueOnly ? "No reviews due soon." : reviewing ? "No decisions waiting." : "No reviews yet."));
      if (reviewing) {
        const count = page.items.filter(item=>item.reminder_due).length;
        if (count) {
          const note = node("p",count === 1 ? "One review is due soon." : count+" reviews are due soon.","review-reminder");
          note.setAttribute("role","status");
          list.append(note);
        }
        const upcoming = page.items.filter(item=>item.remind_at && !item.reminder_due);
        if (upcoming.length) {
          const wait = Math.min(...upcoming.map(item=>Date.parse(item.remind_at))) - Date.parse(page.checked_at);
          const remind = () => {
            if (!active(n)) return;
            if (modal?.open) modal.addEventListener("close",remind,{once:true});
            else load("",before);
          };
          reminderTimer = setTimeout(remind,Math.max(1000,wait));
        }
      }
      for (const item of page.items) list.append(showStops ? suspension(item) : row(item));
      if (page.before) list.append(button(showStops ? "Older suspensions" : "Older reviews",()=>load("",page.before)));
      tell(message);
      timer = setTimeout(()=>{
        if (!active(n)) return;
        dispose();
        list.replaceChildren();
        tell("A review or access period changed. Refresh to see current reviews.");
      },Math.min(2147483647,duration));
    } catch (e) {
      failure(e,n);
      // A failed inbox refresh cannot undo an already confirmed vote.
      if (reviewing && message && active(n) && (!e.status || e.status >= 500)) {
        tell(message+" Refresh to see the remaining reviews.");
      }
    }
    finally { if (active(n)) refresh.disabled = false; }
  }
  if (reviewing) load("",null,assigned,requested);
  else load();
  return {dispose};
}
