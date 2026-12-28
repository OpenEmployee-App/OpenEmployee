const verdicts = {
  untested:"Not tested", running:"Test in progress", passed:"Passed",
  failed:"Test failed", stale:"Test again", unavailable:"Test unavailable"
};
const dateLabel = stamp => new Date(stamp).toLocaleString(undefined, {dateStyle:"medium",timeStyle:"short"});

export function learningHistory({api, node, current, task, pending, icon}) {
  const root = node("details", "", "learning-history");
  const heading = node("summary", "Learning history");
  const body = node("div","","method-desk");
  const endpoint = "/tasks/" + encodeURIComponent(task.id) + "/learning";
  const status = node("p","","notice");
  status.tabIndex = -1;
  status.setAttribute("role","status");
  root.append(heading,body);
  let turn = 0;
  const live = n => n === turn && root.isConnected && root.open && current();
  function button(label,handler,style="secondary") {
    const el = node("button",label,style);
    el.type = "button";
    el.onclick = handler;
    return el;
  }
  function message(text, error = false, summary = false) {
    status.textContent = text;
    status.classList.toggle("error",error);
    status.classList.toggle("method-summary",summary);
  }
  function sections(active) {
    const group = node("div","","method-sections");
    group.setAttribute("role","group");
    group.setAttribute("aria-label","Learning history views");
    const views = [
      ["Recent","Recent versions",() => reload()],
      ["On this task","On this task",taskRecord],
      ["Find","Find a method",lookup]
    ];
    for (const [text,label,show] of views) {
      const selected = text === active;
      const tab = button(text,() => { if (!selected && group.isConnected) show(); },"quiet");
      tab.setAttribute("aria-label",label);
      tab.setAttribute("aria-pressed",String(selected));
      group.append(tab);
    }
    return group;
  }
  function reload(messageText = "") {
    return read(messageText,true);
  }
  function showMethod(results,m,index) {
    const item = node("details","","method-version");
    item.open = index === 0;
    const summary = node("summary"), meta = node("span","","method-title");
    const duty = m.responsibility || m.duty.replace(/[_-]/g," ");
    const title = node("strong",m.generated ? duty : m.name);
    title.dir = "auto";
    meta.append(title,node("small",dateLabel(m.created_at)));
    const state = node("span",m.eligible_for_primary ? "Pinned and ready" :
      m.pinned ? "Pinned, unavailable" : "Not pinned","method-state");
    if (m.eligible_for_primary) state.dataset.result = "passed";
    summary.append(meta,state);
    item.append(summary);
    if (!m.generated) item.append(node("small",duty));
    const text = node("p",m.method,"method-text");
    text.dir = "auto";
    const basis = m.basis === "receipt" ? "Verified result" : "Task correction";
    const origin = node("small",basis + " on " + dateLabel(m.source_at) + ". ");
    if (m.source_task === task.id) origin.append("From this task.");
    else {
      const source = node("a","Open source task");
      source.href = "/?task=" + encodeURIComponent(m.source_task);
      source.target = "_blank";
      source.rel = "noopener noreferrer";
      origin.append(source);
    }
    item.append(text,origin);
    if (m.attempts) {
      const activity = node("ul","","method-attempts");
      const labels = {recorded:"Attempt recorded",rejected:"Action not completed",
        uncertain:"Result uncertain",verified:"Action verified"};
      if (m.planned) activity.append(node("li","Listed in the latest planning inputs."));
      for (const entry of m.attempts) {
        const row = node("li");
        row.append(node("strong",labels[entry.status] || "Check action"),
          node("time",dateLabel(entry.started_at)));
        row.querySelector("time").dateTime = entry.started_at;
        if (entry.reviewed_evidence) row.append(node("small","Cited in the reviewed outcome."));
        activity.append(row);
      }
      item.append(activity);
    }
    results.append(item);
  }
  async function taskRecord() {
    const n = ++turn, path = endpoint + "/record";
    const nav = sections("On this task");
    const results = node("div","","method-results");
    body.replaceChildren(nav,status,results);
    message("Checking recorded methods...");
    try {
      let tag;
      const data = await api(path,{},headers => { tag = headers.get("ETag"); });
      if (!live(n)) return;
      if (!tag || data.task_id !== task.id || data.seat_id !== task.seat_id ||
          data.revision !== task.revision || !Array.isArray(data.methods)) {
        message("The task changed. Refresh it to see recorded methods.",true);
      } else {
        await api(path,{method:"HEAD",headers:{"If-Match":tag}});
        if (!live(n)) return;
        const count = data.methods.length;
        message(count ? count + (count === 1 ? " version supplied" : " versions supplied")
          : "No recorded methods are available for this task.",false,true);
        data.methods.forEach((m,index) => showMethod(results,m,index));
      }
      status.focus();
    } catch (error) {
      if (!live(n)) return;
      if ([401,403,404].includes(error.status)) return problem(error,false);
      message("The method record could not be confirmed. Refresh to check again.",true);
      body.replaceChildren(nav,status,button("Refresh record",taskRecord));
      status.focus();
    }
  }
  function lookup() {
    const n = ++turn;
    const form = node("form","","method-search");
    const label = node("label","Find a method");
    const subject = node("input");
    Object.assign(subject,{type:"search",required:true,maxLength:120,autocomplete:"off",
      placeholder:"Method or responsibility"});
    label.append(subject);
    const submit = node("button","Find");
    const results = node("div","","method-results");
    form.append(label,submit);
    message("");
    body.replaceChildren(sections("Find"),form,status,results);
    subject.focus();
    let request = 0;
    subject.oninput = () => {
      request++;
      submit.disabled = false;
      results.replaceChildren();
      message("");
    };
    form.onsubmit = async event => {
      event.preventDefault();
      if (!live(n) || submit.disabled || !subject.value.trim()) return;
      const job = ++request, active = () => live(n) && job === request;
      const query = JSON.stringify({seat_id:task.seat_id,revision:task.revision,subject:subject.value.trim()});
      results.replaceChildren();
      message("Checking methods...");
      submit.disabled = true;
      try {
        let tag;
        const search = endpoint + "/find";
        const data = await api(search,{method:"POST",body:query},headers => {tag=headers.get("ETag");});
        if (!active()) return;
        if (!tag || data.task_id !== task.id || data.seat_id !== task.seat_id ||
            data.revision !== task.revision || !Array.isArray(data.matches)) throw new Error();
        // A correction can be withdrawn after the server sent the result.
        await api(search,{method:"POST",body:query,headers:{"If-Match":tag}});
        if (!active()) return;
        const count = data.matches.length;
        message(count === 12 ? "Showing the first 12 matches. Narrow the subject to see more."
          : count ? count + (count === 1 ? " matching version" : " matching versions")
          : "No matching methods available. Try another subject.",false,true);
        data.matches.forEach((m,index) => showMethod(results,m,index));
        status.focus();
      } catch (error) {
        if (!active()) return;
        if ([401,403,404,409].includes(error.status)) return problem(error,false);
        message(error.status === 412 ? "The methods changed. Search again to see current results."
          : "Could not check methods. Try the search again.",true);
        status.focus();
      } finally {
        if (active()) submit.disabled = false;
      }
    };
  }
  function problem(error, saving) {
    const denied = [401,403,404].includes(error.status);
    message(denied ? "Learning history is no longer available to you."
      : error.status === 409 ? "The task, method or settings changed. Check the latest information."
      : saving ? "The change could not be confirmed. Check the latest methods before continuing."
      : "Learning history could not load.",true);
    body.replaceChildren(status,button("Check history", () => reload()));
    status.focus();
  }
  async function read(note = "", focus = false, selected = null) {
    if (!root.open || !current()) return;
    body.removeAttribute("data-editing");
    const n = ++turn, waiting = pending.get(task.id);
    message(waiting ? "Waiting for the current change..." : "Loading methods...");
    body.replaceChildren(status);
    if (waiting) await waiting.catch(() => {});
    if (!live(n)) return;
    try {
      const view = await api(endpoint);
      if (!live(n)) return;
      if (view.task_id !== task.id || view.seat_id !== task.seat_id || view.revision !== task.revision) {
        message("This task changed. Refresh the task to see its learning history.",true);
        body.replaceChildren(status);
        status.focus();
        return;
      }
      message(note);
      render(view,n,selected);
      if (focus) (note ? status : heading).focus();
    } catch (error) { if (live(n)) problem(error,false); }
  }
  function render(view,n,selected) {
    const {methods,duties,evidence,primary} = view;
    const controls = node("div","","method-bar");
    const editor = node("div","","method-editor");
    const list = node("div","","method-list");
    const titleFor = duty => duties.find(item => item.id === duty)?.description || duty.replace(/[_-]/g," ");
    const label = m => m.generated ? titleFor(m.duty) : m.name;
    const model = primary?.label || "Current model";
    const auto = view.replay_may_activate === true;
    const reloadButton = button("Refresh history",() => reload(),"quiet");
    reloadButton.prepend(icon("rounds"));
    controls.append(node("strong",methods.length === 1 ? "1 version" : methods.length + " versions"), reloadButton);
    const policy = node("div","","method-policy");
    policy.append(icon(auto ? "checked" : "approval"),node("span",auto ? "Automatic after a passing test" : "Owner approval required"));
    if (view.owner && typeof view.auto_promote === "boolean") {
      const change = button("Change",() => {
        if (!live(n)) return;
        confirm(change,view.auto_promote ? "Require owner approval?" : "Use passing methods automatically?",
          view.auto_promote ? "Future tests will wait for an owner to activate a method. Current methods stay in place."
          : "This employee can start using new versions after a successful test, once current work allows it.",
          {action:"review",auto_promote:!view.auto_promote}, "Save setting");
      },"quiet");
      change.setAttribute("aria-label","Change method approval");
      policy.append(change);
    }
    if (evidence.length && duties.length) {
      const draft = button("Draft method",() => choose(draft),"secondary");
      draft.prepend(icon("plus"));
      controls.append(draft);
    }
    body.replaceChildren(sections("Recent"),status,controls,policy,editor,list);
    const currentView = () => live(n) && editor.isConnected;
    function reset(trigger) {
      editor.replaceChildren();
      body.removeAttribute("data-editing");
      trigger.focus();
    }
    async function submit(action) {
      if (!currentView() || pending.has(task.id)) return;
      message(action.action === "replay" ? "Testing against the saved examples..." : "Saving...");
      body.replaceChildren(status);
      status.focus();
      const write = api(endpoint, {method:"POST",body:JSON.stringify({...action, review_token:view.review_token})});
      pending.set(task.id,write);
      let response;
      try { response = await write; }
      catch (error) { if (live(n)) problem(error,true); return; }
      finally { if (pending.get(task.id) === write) pending.delete(task.id); }
      if (!live(n)) return;
      const note = {draft:"Draft ready for testing.",review:"Approval setting saved.",
        pin:action.version ? "Method activated." : "Method deactivated.",
        replay:response?.passed ? (response.activated ? "Test passed. Method activated." : "Test passed.") : "Test failed. Review the method."};
      await read(note[action.action],true,response?.id || action.version);
    }
    function confirm(trigger,question,note,action,proceed,method,previous) {
      if (!currentView()) return;
      body.dataset.editing = "true";
      const back = button("Back",() => reset(trigger));
      const next = button(proceed,() => submit(action),"");
      const row = node("div","","method-buttons");
      row.append(back,next);
      const title = node("h4",question);
      title.tabIndex = -1;
      editor.replaceChildren(title);
      if (previous) editor.append(node("strong","Currently pinned"),node("p",previous,"method-text"),node("strong","Selected version"));
      if (method) editor.append(node("p",method,"method-text"));
      editor.append(node("p",note),row);
      title.focus();
    }
    function choose(trigger) {
      if (!currentView()) return;
      body.dataset.editing = "true";
      const field = (title,items,describe) => {
        const group = node("fieldset","","method-choices");
        const list = node("div");
        group.append(node("legend",title),list);
        for (const [i,item] of items.entries()) {
          const option = node("label"), radio = node("input");
          Object.assign(radio,{type:"radio",name:title,value:String(i),checked:items.length === 1});
          option.append(radio,node("span",describe(item,i)));
          list.append(option);
        }
        return group;
      };
      const duty = field("Responsibility",duties,d => d.description);
      const proof = field("Evidence from this task",evidence,(e,i) => {
        const source = e.basis.kind === "feedback" ? "Reviewer correction" : "Verified result";
        const recorded = evidence.length > 1 ? source + " " + (i + 1) : source;
        const capability = e.capability ? e.capability.replace(/[._-]/g," ") + " / " : "";
        return recorded + ": " + capability + dateLabel(e.created_at);
      });
      const selected = (group,items) => items[group.querySelector(":checked")?.value];
      const draft = button("Create draft", () => {
        const choice = selected(duty,duties), source = selected(proof,evidence);
        if (choice && source) submit({action:"draft",duty:choice.id,basis:source.basis});
      },"");
      const show = () => {
        draft.disabled = !selected(duty,duties) || !selected(proof,evidence);
      };
      duty.onchange = proof.onchange = show;
      const row = node("div","","method-buttons");
      row.append(button("Back",() => reset(trigger)),draft);
      editor.replaceChildren(node("h4","Draft a method"),node("p","Choose a responsibility and the evidence to learn from. A draft still needs testing."),duty,proof,row);
      show();
      duty.querySelector("input").focus();
    }
    if (!methods.length) {
      list.append(node("p",evidence.length ? "No methods yet." : "No methods to show. A reviewed correction or verified outcome can support a new method.","muted"));
    }
    if (methods.length && !primary?.can_replay) {
      list.append(node("p",primary ? "Check the saved role tests and replay settings for " + model + "." : "A primary model is needed to run tests.", "method-callout"));
    }
    for (const [index,m] of methods.entries()) {
      const item = node("details","","method-version");
      item.open = m.id === selected;
      const summary = node("summary");
      const meta = node("span","","method-title");
      const title = node("strong",label(m));
      title.dir = "auto";
      meta.append(title,node("small",dateLabel(m.created_at)));
      const state = node("span",verdicts[m.replay] || "Check status","method-state");
      state.dataset.result = m.replay;
      summary.append(meta,state);
      if (m.active) meta.prepend(node("b","Pinned","method-pinned"));
      const text = node("p",m.method,"method-text");
      text.dir = "auto";
      const buttons = node("div","","method-buttons");
      if (m.can_replay && primary?.can_replay) {
        const running = m.replay === "running";
        const test = button(running ? "Restart test" : m.replay === "untested" ? "Test method" : "Test again", () => {
          const consequence = auto ? "A pass may activate this method automatically." : "A pass still needs owner approval.";
          const warning = running ? "This replaces the unfinished test. Its result will be ignored. " : "";
          confirm(test,running ? "Replace the unfinished test?" : "Run saved examples?",
            warning + model + " will use the role's test cases. No tools will run. " + consequence,
            {action:"replay",version:m.id},"Run test",m.method);
        });
        buttons.append(test);
      }
      if (view.owner && m.can_pin) {
        const active = methods.find(p => p.id === m.expected && p.active && p.name === m.name);
        const revert = active && methods.indexOf(active) < index;
        const label = revert ? "Restore this version" : "Activate method";
        const pin = button(label,() => confirm(pin,label + "?",
          "Only this employee will use the selected version. No work will be repeated.",
          {action:"pin",name:m.name,expected:m.expected,version:m.id},revert ? "Restore version" : "Activate",m.method,active?.method),"");
        buttons.append(pin);
      }
      if (view.owner && m.can_unpin) {
        const stop = button("Deactivate",() => confirm(stop,"Deactivate this method?",
          "The method stays in history. No earlier version will take its place.",
          {action:"pin",name:m.name,expected:m.expected,version:null},"Deactivate method",m.method));
        buttons.append(stop);
      }
      item.append(summary,text);
      if (m.active && m.replay !== "passed") item.append(node("small","Pinned, but not cleared for the current model."));
      if (!view.checkpoint && view.owner) item.append(node("small","Finish the current work or approval before changing the pinned version."));
      if (buttons.childElementCount) item.append(buttons);
      list.append(item);
    }
  }
  root.ontoggle = () => {
    if (root.open) read();
    else { turn++; body.replaceChildren(); }
  };
  return root;
}
