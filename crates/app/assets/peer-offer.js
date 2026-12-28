import { icon } from "./workspace.js";

const minutes = 60000;
const bytes = text => new TextEncoder().encode(text).length;
const local = ms => {
  const time = new Date(ms);
  return new Date(ms - time.getTimezoneOffset() * minutes).toISOString().slice(0,16);
};

export function handoffComposer({api, byId, node, button, field, select, facts, person, route, actions,
    options, open, date, actionName, clean, refresh}) {
  const dialog = byId("handoff-compose"), editor = byId("handoff-editor");
  let generation = 0, timer, busy = false;
  function clear() {
    ++generation;
    clearTimeout(timer);
    busy = false;
    dialog.querySelector("[data-dismiss]").disabled = false;
    dialog.close();
    editor.replaceChildren();
  }
  dialog.oncancel = event => { if (busy) event.preventDefault(); };
  dialog.onclose = () => { if (!dialog.open) clear(); };

  function start(task, info, current) {
    const ticket = ++generation;
    let filter = 0;
    const active = () => ticket === generation && dialog.open && current();
    const alert = node("p", "", "peer-notice");
    alert.setAttribute("role", "status");
    function fail(message) {
      alert.textContent = message;
      alert.classList.add("error");
      alert.tabIndex = -1;
      alert.focus();
    }
    function saving(value) {
      busy = value;
      dialog.querySelector("[data-dismiss]").disabled = value;
      editor.querySelectorAll("button").forEach(b => { b.disabled = value; });
    }
    const top = node("div","","peer-origin");
    top.append(person(info.from),node("small","Keeps the commitment"));
    const original = node("p","","peer-original");
    original.append(node("b","Original task: "),task.title);
    const stage = node("div");
    editor.replaceChildren(top,original,stage,alert);
    dialog.showModal();
    dialog.scrollTop = 0;

    function addCommitment() {
      const body = node("form","","peer-form-fields");
      const description = Object.assign(node("input"),{required:true,maxLength:200,
        placeholder:"For example, confirm onboarding access"});
      const deadline = Object.assign(node("input"),{type:"datetime-local",required:true,
        min:local(Date.now()+minutes),value:local(Date.now()+120*minutes)});
      const save = node("button","Add commitment");
      body.append(node("h3","Start with a commitment"),
        node("p","This task needs an open commitment. It stays with the original AI employee, even if you cancel this request.","peer-guidance"),
        field("Promised outcome",description),field("Due by",deadline,"Uses your local time. The receiving team will not see the promise."),
        actions(button("Cancel",clear),save));
      stage.replaceChildren(body);
      description.focus();
      body.onsubmit = async event => {
        event.preventDefault();
        if (!active() || busy) return;
        const due = new Date(deadline.value);
        if (!description.value.trim() || !Number.isFinite(+due) || local(+due)!==deadline.value || +due<=Date.now()+minutes) {
          fail("Enter an outcome and choose a valid time at least a minute from now.");
          return;
        }
        saving(true);
        try {
          await api("/commitments",{method:"POST",body:JSON.stringify({task_id:task.id,
            outcome:description.value.trim(),due_at:due.toISOString()})});
          if (!active()) return;
          const latest = await options(task.id);
          if (!active()) return;
          saving(false);
          if (latest.kind !== "available" || !latest.commitments.length || latest.revision !== task.revision) {
            stage.replaceChildren();
            fail("The task changed. Close this window and reopen it to check the commitment.");
            return;
          }
          info = latest;
          alert.textContent = "";
          compose();
          refresh(true).catch(()=>{});
        } catch {
          if (!active()) return;
          saving(false);
          stage.replaceChildren();
          fail("Could not confirm the new commitment. Reopen the task and check for it before trying again.");
        }
      };
    }

    function compose() {
      const form = node("form","","peer-form-fields");
      const promise = select("Choose an open commitment",info.commitments.map(c=>c.outcome + " / " + date(c.due_at)));
      const source = select("Select a responsibility",info.duties.map(d=>d.description));
      const search = Object.assign(node("input"), {type:"search",maxLength:80,
        placeholder:"Search by employee, team or role",autocomplete:"off"});
      const find = field("Find an AI employee",search);
      const people = node("div","","peer-people"), picked = node("div","","peer-picked");
      const helper = node("small");
      helper.setAttribute("role","status");
      const heading = node("h3","Who should help?");
      heading.tabIndex = -1;
      const title = Object.assign(node("input"),{required:true,maxLength:160,placeholder:"For example, confirm the access ticket"});
      const instruction = Object.assign(node("textarea"),{required:true,maxLength:512,rows:3,
        placeholder:"What does the receiving team need to check?"});
      const until = node("select");
      until.required = true;
      function cutoff() {
        until.replaceChildren();
        const at = info.commitments[Number(promise.value)]?.due_at;
        if (promise.value === "" || !at) {
          until.add(new Option("Choose a commitment first",""));
          return;
        }
        const remaining = Math.min(1440,Math.floor((Date.parse(at)-Date.now())/minutes));
        for (const span of [15,30,60,120,240,480,720]) {
          if (span >= remaining) break;
          until.add(new Option(span < 60 ? span+" minutes" : (span / 60) + (span === 60 ? " hour" : " hours"), String(span)));
        }
        if (remaining >= 1) until.add(new Option("Until " + date(Math.min(Date.parse(at), Date.now()+1440*minutes)),"end"));
        if (!until.options.length) until.add(new Option("Choose a later deadline",""));
        until.value = Array.from(until.options).some(v=>v.value==="60")?"60":"end";
      }
      promise.onchange = cutoff;
      cutoff();
      let target, duty, operation, operations;
      const review = node("button","Review handoff");
      review.type = "submit";
      function choose(recipient) {
        ++filter;
        clearTimeout(timer);
        target = recipient;
        find.hidden = people.hidden = helper.hidden = true;
        const selected = node("div","","peer-selected-employee");
        selected.append(person(recipient),button("Change",()=>{
          target=null;
          picked.replaceChildren();
          find.hidden=people.hidden=helper.hidden=false;
          search.focus();
        },"quiet"));
        duty = select("Select a responsibility",recipient.duties.map(clean));
        operations = [recipient.can_read && "read",recipient.can_rename && "rename"].filter(Boolean);
        operation = select("Choose one action",operations.map(actionName));
        const pair = node("div","","peer-pair");
        pair.append(field("Their responsibility",duty),field("Requested action",operation));
        picked.replaceChildren(selected,pair);
        duty.focus();
      }
      function matches(result) {
        people.replaceChildren();
        if (result.kind !== "available" || result.revision !== task.revision) {
          if (result.kind === "error" && !result.unavailable) {
            helper.textContent = "Could not find employees. Try searching again.";
            return;
          }
          stage.replaceChildren();
          top.replaceChildren();
          original.replaceChildren();
          fail("Task access changed. Close and reopen the task.");
          return;
        }
        const entries = result.recipients.filter(r=>r.can_read || r.can_rename);
        helper.textContent = !entries.length ? "No matching employees can receive a handoff." :
          result.more ? "Showing the first 50. Refine your search to find more." : "";
        for (const recipient of entries) {
          const row = button("",()=>choose(recipient),"secondary peer-person-option");
          const text = node("span");
          text.append(person(recipient),node("small",recipient.role,"peer-role"));
          row.append(text);
          if (recipient.ambiguous) {
            row.disabled=true;
            row.append(node("small","Duplicate name. Ask the owner to rename this employee."));
          } else row.append(icon("next"));
          people.append(row);
        }
      }
      search.oninput = () => {
        const key = ++filter;
        clearTimeout(timer);
        people.replaceChildren();
        helper.textContent="Looking for employees...";
        timer = setTimeout(async()=>{
          const response = await options(task.id,search.value);
          if (key===filter && active()) matches(response);
        },180);
      };
      matches(info);
      const first = node("section","","peer-pick");
      first.append(heading,find,helper,people,picked);
      form.append(first,node("h3","What should they do?"),field("Request title",title),
        field("Instructions to share",instruction,"Only this request goes to the other team. Leave private notes and file contents out."),
        field("Original responsibility",source),field("Commitment",promise),field("Allow help for",until,
          "Up to 24 hours, ending no later than the commitment deadline."),
        actions(button("Cancel",clear),review));
      stage.replaceChildren(form);
      search.focus();
      form.onsubmit = event => {
        event.preventDefault();
        if (!active() || busy) return;
        if (!target) { fail("Choose an AI employee to help."); search.focus(); return; }
        const requestTitle=title.value.trim(), shared=instruction.value.trim().replace(/\s+/g," ");
        if (!requestTitle || !shared || bytes(requestTitle)>160 || bytes(shared)>512) {
          fail("Enter a short title and instruction. Shorten longer text before continuing.");
          return;
        }
        const commitment=info.commitments[Number(promise.value)], deadline=Date.parse(commitment.due_at);
        const expiry=Math.min(deadline,Date.now()+(until.value==="end"?1440:Number(until.value))*minutes);
        if (!Number.isFinite(expiry) || expiry <= Date.now()) {
          cutoff();
          fail("Choose an open commitment with a future deadline.");
          return;
        }
        const kind=operations[Number(operation.value)];
        const data={id:crypto.randomUUID(), revision:task.revision, commitment_id:commitment.id, destination:target.id,
          source_duty:info.duties[Number(source.value)].id, recipient_duty:target.duties[Number(duty.value)],
          title:requestTitle,instruction:shared,capability:"tracker.issue."+kind,expires_at:new Date(expiry).toISOString()};
        const head=node("h3","Review the handoff");
        head.tabIndex=-1;
        const send=button("Send request",async()=>{
          if (!active() || busy) return;
          saving(true);
          try {
            await api("/tasks/"+encodeURIComponent(task.id)+"/peer-delegations",{method:"POST",body:JSON.stringify(data)});
            if (!active()) return;
            clear();
            open(data.id);
          } catch(error) {
            if (!active()) return;
            saving(false);
            if ([401,403,404,409].includes(error.status)) {
              original.replaceChildren();
              stage.replaceChildren();
              fail("This request or your permissions changed. Reopen the task to review its current status.");
            } else fail("Could not confirm delivery. Try again with the same request or check Handoffs.");
          }
        },"");
        const preview=node("div","","peer-confirm");
        preview.append(head,route(info.from,target),node("h4",requestTitle),node("p",shared,"peer-instruction"),
          facts([["Action",actionName(kind)],["Their responsibility",clean(data.recipient_duty)],
            ["Original responsibility",info.duties[Number(source.value)].description],
            ["Commitment",commitment.outcome],["Expires",date(expiry)]]),
          node("p","The other team chooses the issue. " + (kind === "rename" ? "The rename needs separate approval. " : "") +
            "Your original task and commitment stay private.","peer-guidance"),
          actions(button("Back",()=>{
            top.hidden=false;
            stage.replaceChildren(form);
            alert.textContent="";
            review.focus();
          }),send));
        top.hidden=true;
        stage.replaceChildren(preview);
        alert.textContent="";
        head.focus({preventScroll:true});
        dialog.scrollTop=0;
      };
    }
    if (info.commitments.length) compose();
    else addCommitment();
  }
  return {start,clear};
}
