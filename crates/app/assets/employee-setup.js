// One review, one creation key. Recover a lost response with the original request.
export function employeeSetup({ api, byId, node, refresh, refreshAccess, employee, revealEmployee, navigate }) {
  const dialog = byId("worker-setup"), content = byId("setup-content");
  const add = byId("add-worker"), published = byId("published-role");
  let visit = 0, receipt = null, submitting = false, admin = false;
  const button = (label, action, style = "secondary") => {
    const el = node("button", label, style);
    el.type = "button";
    el.onclick = action;
    return el;
  };
  function field(title, control, hint) {
    const box = node("label", "", "setup-field");
    box.append(node("span", title), control);
    if (hint) box.append(node("small", hint));
    return box;
  }
  function selector(options, chosen, placeholder) {
    const el = node("select");
    if (placeholder) el.add(new Option(placeholder, ""));
    for (const [value, label] of options) el.add(new Option(label, value));
    el.value = chosen || "";
    return el;
  }
  function named(items, name = "label") {
    const seen = new Set(), repeated = new Set();
    for (const item of items) {
      if (seen.has(item[name])) repeated.add(item[name]);
      seen.add(item[name]);
    }
    return items.map(item => [item.id, item[name] + (repeated.has(item[name]) ? " (" + item.id.slice(0,8) + ")" : "")]);
  }
  function page(title, step = 0) {
    const heading = node("h3", title);
    heading.tabIndex = -1;
    content.replaceChildren();
    if (step) {
      const progress = node("ol", "", "setup-progress");
      progress.setAttribute("aria-label", "Setup progress");
      for (const [i, label] of ["Job", "Access", "Review"].entries()) {
        const item = node("li", label);
        if (i + 1 === step) item.setAttribute("aria-current", "step");
        if (i < step) item.classList.add("finished");
        progress.append(item);
      }
      content.append(progress);
    }
    content.append(heading);
    dialog.scrollTop = 0;
    heading.focus({preventScroll:true});
    return content;
  }
  function footer(...actions) {
    const el = node("footer");
    el.append(...actions);
    return el;
  }
  function go(key) {
    dialog.close();
    navigate(key);
  }
  function dismiss() {
    dialog.close();
  }
  function restoreFocus(control) {
    if (document.activeElement === document.body || document.activeElement === dialog) control.focus();
  }
  function opener(title, text, label, action) {
    page(title).append(node("p",text),footer(button("Close",dismiss),button(label,action,"")));
  }
  function displayError(error) {
    const message = error.status === 403 ? "Ask a company administrator or the team owner to set up this employee."
      : !navigator.onLine ? "You are offline. Reconnect to load the setup choices."
      : "The setup choices could not be loaded. Try again or check your access with an administrator.";
    opener("Setup unavailable", message, "Try again", () => open());
  }
  function toolLabel(binding) {
    return binding.label + " / " + binding.capability.replace(/[._-]/g, " ");
  }
  function describeBinding(item, option) {
    const text = node("span", "", "binding-copy");
    const scope = item.resource + (item.include_children ? " and its contents" : " only");
    const limits = [item.require_review ? "Requires review" : "", item.expires_at
      ? "Expires " + new Date(item.expires_at).toLocaleString() : "",
      item.restricted_arguments.length ? "Limited fields: " + item.restricted_arguments.join(", ") : ""];
    text.append(node("strong",toolLabel(item)), node("small",item.provider + " / " + scope));
    if (limits.some(Boolean)) text.append(node("small",limits.filter(Boolean).join(" · ")));
    const line = node(option ? "label" : "div", "", "setup-binding");
    if (option) line.append(option);
    line.append(text);
    return line;
  }
  async function open(preferred = "") {
    if (add.hidden) return;
    const serial = ++visit;
    const current = () => serial === visit && dialog.open;
    if (!dialog.open) dialog.showModal();
    if (receipt) { recovery(); return; }
    page("Loading setup choices...");
    let teams, options;
    const draft = {name:"", team:"", digest:preferred, primary:"", fallback:"",
      mode:"shadow", selected:new Set(), everyone:false, paused:true};
    try {
      const catalog = await api("/seat-setup/options");
      if (!current()) return;
      teams = catalog.teams;
      if (!teams.length) {
        opener("Create a team first", "Open Operator tools in Administration. Create a team, then return here to add an AI employee.", "Administration", () => go("local"));
        return;
      }
      draft.team = teams.length === 1 ? teams[0].id : "";
      job();
    } catch (error) { if (current()) displayError(error); }

    function job() {
      page("Who will do the work?",1);
      const form = node("form"), name = node("input");
      name.placeholder = "For example, Avery Chen";
      name.autocomplete = "off";
      name.required = true;
      name.maxLength = 160;
      name.value = draft.name;
      const team = selector(named(teams),draft.team,"Choose a team");
      team.required = true;
      const roles = node("div","","setup-roles");
      const next = node("button", "Continue");
      const update = () => {
        next.disabled = !draft.name.trim() || !draft.team || !draft.digest || options?.team_id !== draft.team
          || !options.roles.some(r => r.digest === draft.digest);
      };
      name.oninput = () => { name.setCustomValidity(""); draft.name = name.value; draft.paused = true; update(); };
      team.onchange = () => {
        draft.team = team.value;
        draft.digest = preferred;
        draft.primary = draft.fallback = "";
        draft.mode = "shadow";
        draft.selected.clear();
        draft.everyone = false;
        draft.paused = true;
        options = null;
        loadTeam();
      };
      form.append(field("Employee name",name), field("Team",team), roles, footer(button("Cancel",dismiss),next));
      form.onsubmit = event => {
        event.preventDefault();
        if (next.disabled) return;
        if (new TextEncoder().encode(draft.name.trim()).length > 160 || /[\u0000-\u001f\u007f]/.test(draft.name)) {
          name.setCustomValidity("Use a shorter name without control characters.");
          name.reportValidity();
          return;
        }
        draft.name = draft.name.trim();
        access();
      };
      let revision = 0;
      async function loadTeam() {
        const ticket = ++revision;
        const valid = () => current() && form.isConnected && ticket === revision;
        const retry = roles.contains(document.activeElement);
        roles.replaceChildren();
        next.disabled = true;
        if (!draft.team) return;
        if (!options) {
          roles.append(node("small","Checking available roles..."));
          try {
            const result = await api("/seat-setup/options?team_id=" + encodeURIComponent(draft.team));
            if (!valid()) return;
            if (result.team_id !== draft.team) throw new Error("Team changed");
            options = result;
          } catch (error) {
            if (!valid()) return;
            const issue = node("p",error.status === 403 ? "You no longer manage this team." : "Could not check this team.");
            issue.setAttribute("role","alert");
            const check = button("Check again",loadTeam);
            roles.replaceChildren(issue,check);
            if (retry) restoreFocus(check);
            return;
          }
        }
        roles.replaceChildren();
        if (!options.roles.length) {
          roles.append(node("p","There are no published roles available for this team. Review a role in Role studio or ask an administrator to make one available."),
            button("Open Role studio", () => go("studio")));
          return;
        }
        const counts = new Map();
        for (const r of options.roles) counts.set(r.title, (counts.get(r.title) || 0) + 1);
        const versions = options.roles.map(r => [r.digest, counts.get(r.title) === 1 ? r.title
          : r.title + " · " + new Date(r.created_at).toLocaleDateString() + " · " + r.digest.slice(0,8)]);
        const role = selector(versions,draft.digest,"Choose a published role");
        role.required = true;
        if (!role.value) role.value = draft.digest = "";
        const mission = node("p", "", "setup-mission");
        const describe = () => {
          mission.textContent = options.roles.find(r => r.digest === draft.digest)?.mission || "";
          update();
        };
        role.onchange = () => {
          draft.digest = role.value;
          draft.selected.clear();
          draft.primary = draft.fallback = "";
          draft.everyone = false;
          draft.paused = true;
          draft.mode = "shadow";
          describe();
        };
        roles.append(field("Role",role),mission);
        describe();
        if (retry) restoreFocus(role);
      }
      content.append(form);
      loadTeam();
      name.focus();
      name.scrollIntoView({block:"nearest"});
    }
    const role = () => options.roles.find(r => r.digest === draft.digest);
    const eligible = () => options.bindings.filter(b => role().capabilities.includes(b.capability));
    const modelOptions = () => named(options.models);
    const profile = id => options.models.find(m => m.id === id);
    const companySearch = model => model.knowledge_search ? "Needs separate source access" : "Blocked for this model";
    function access(fromPractice = false) {
      page("How should they work?",2);
      if (!options.models.length) {
        content.append(node("p", admin
          ? "Register a model profile in Tools & models and allow this team to use it."
          : "Ask a company administrator to make a model available to this team."),
          footer(button("Back",job),admin ? button("Open Tools & models", () => go("tools"),"") : button("Close",dismiss)));
        return;
      }
      const form = node("form");
      const primary = selector(modelOptions(),draft.primary,"Choose a model");
      primary.required = true;
      const fallback = node("select");
      const mode = selector([["shadow","Shadow"],["supervised","Supervised"],["autonomous","Autonomous"]],draft.mode);
      const hint = node("small"), fallbackBox = field("Backup model (optional)",fallback,
        "Only tested models can take new tasks if the primary is unavailable.");
      const modeHint = node("p","","setup-mission");
      const limits = node("section","","setup-limits");
      const practice = button("View practice", () => checkPractice());
      const result = node("strong"), sources = node("small");
      const toolRows = [];
      limits.append(result,sources,practice);
      limits.setAttribute("aria-label","Model access and practice");
      sources.setAttribute("role","status");
      const next = node("button","Review setup");
      const verified = role().verified_models;
      function changeMode() {
        draft.mode = mode.value;
        const copy = {
          shadow:"Reads permitted information and proposes actions without making changes.",
          supervised:"External changes need approval of the exact action.",
          autonomous:"Works within approved limits. Required business approvals still apply."
        };
        modeHint.textContent = copy[mode.value];
      }
      function changeModel() {
        draft.primary = primary.value;
        const current = profile(draft.primary);
        hint.textContent = current ? current.model + " / " + (current.max_call_micros == null
          ? "No call limit set. Check the profile before starting work."
          : "Up to $" + (current.max_call_micros / 1e6).toLocaleString("en-US",{maximumFractionDigits:6}) + " per call") : "";
        limits.hidden = !current;
        if (current) {
          result.textContent = verified.includes(draft.primary) ? "Practice passed" : "Practice required for autonomous work";
          sources.textContent = current.task_instructions
            ? "Task instructions allowed. Company search: " + companySearch(current).toLowerCase() + "."
            : "Task instructions blocked. Choose another model or save this employee paused.";
          sources.classList.toggle("setup-blocked",!current.task_instructions);
        }
        const backups = modelOptions().filter(([id]) => id !== draft.primary && verified.includes(id) && profile(id).task_instructions);
        if (!backups.some(([id]) => id === draft.fallback)) draft.fallback = "";
        for (const {item,check,reason} of toolRows) {
          const restricted = current && !item.result_models?.includes(draft.primary);
          const backupBlocked = draft.fallback && !item.result_models?.includes(draft.fallback);
          check.disabled = !current || restricted;
          reason.hidden = !restricted && !backupBlocked;
          reason.textContent = restricted ? "This model cannot receive results from this app."
            : "The backup model cannot receive results from this app.";
          if (check.disabled) {
            check.checked = false;
            draft.selected.delete(item.id);
          }
        }
        fallback.replaceChildren(new Option("No backup",""),...backups.map(([id,label]) => new Option(label,id)));
        fallback.value = draft.fallback;
        fallbackBox.hidden = !backups.length;
        mode.options[2].disabled = !verified.includes(draft.primary) || !current?.task_instructions;
        if (draft.mode === "autonomous" && mode.options[2].disabled) mode.value = "shadow";
        next.disabled = !draft.primary;
        changeMode();
      }
      // Starting work immediately applies only to the configuration just reviewed.
      form.onchange = () => { draft.paused = true; };
      primary.onchange = changeModel;
      mode.onchange = changeMode;
      fallback.onchange = () => { draft.fallback = fallback.value; changeModel(); };
      const model = field("Primary model",primary);
      model.append(hint);
      const tools = node("fieldset","","setup-tools");
      const choices = eligible();
      tools.append(node("legend","Approved tools"), node("small",choices.length
        ? "Only the tools you select will be connected. Check the destination and scope."
        : "No approved app connections match this role and team. You can continue without app access."));
      for (const item of choices) {
        const check = node("input");
        check.type = "checkbox";
        check.checked = draft.selected.has(item.id);
        check.onchange = () => check.checked ? draft.selected.add(item.id) : draft.selected.delete(item.id);
        const line = describeBinding(item,check);
        const reason = node("small","","setup-blocked");
        line.querySelector(".binding-copy").append(reason);
        toolRows.push({item,check,reason});
        tools.append(line);
      }
      const requests = selector([["selected","Approved requesters only"], ["company","Any verified employee"]],draft.everyone ? "company" : "selected");
      requests.onchange = () => { draft.everyone = requests.value === "company"; };
      form.append(model,limits,fallbackBox,field("Work mode",mode),modeHint,tools,
        field("Who can assign tasks?",requests,"Directory visibility alone does not give anyone access."),
        footer(button("Back",job),next));
      changeModel();
      form.onsubmit = event => { event.preventDefault(); if (!next.disabled) review(); };
      content.append(form);
      if (fromPractice === true) practice.focus();
    }

    // Practice never submits the employee draft. Read the current team's
    // evidence after any interrupted run rather than repeating the request.
    async function checkPractice(uncertain = false, report = null) {
      const waiting = node("p","Checking your access and the latest result...");
      page("Practice",2).append(waiting);
      const active = () => current() && waiting.isConnected;
      let fresh;
      try {
        fresh = await api("/seat-setup/options?" + new URLSearchParams({team_id:draft.team,practice:draft.digest}));
      } catch (error) {
        if (!active()) return;
        if ([401,403,404].includes(error.status)) return displayError(error);
        opener("Practice unavailable", "Reconnect to check the saved result. Nothing will run again.",
          "Check again", () => checkPractice(uncertain,report));
        return;
      }
      if (!active()) return;
      options = fresh;
      const model = profile(draft.primary);
      if (fresh.team_id !== draft.team || !role() || !model) {
        opener("Setup choices changed","Choose a role and model that are still available to this team.",
          "Reload choices",() => open());
        return;
      }
      draft.paused = true;
      const suite = fresh.practice;
      const passed = role().verified_models.includes(model.id);
      page("Practice tasks",2);
      const explain = message => content.append(node("p",message,"setup-practice-note"));
      const back = button("Back to access", () => access(true));
      const actions = footer(back);
      content.append(node("strong",role().title), node("small"," / " + model.label));
      if (passed) explain("Practice passed for this role version. No employee has been activated.");
      else if (uncertain) {
        explain("The reply was interrupted. No passing result is on file yet. The check may still be running.");
        actions.append(button("Check result",() => checkPractice(true),""));
      } else if (!suite) explain("No built-in examples match this version. Ask an administrator to test the exact role before autonomous work.");
      else if (!admin) explain("You can review the examples. A company administrator runs the model check.");
      else if (!model.can_practice) explain("Choose a no-cost model with practice allowed and no sign-in required.");
      else {
        explain("Only the role and sample tasks go to this model. No live apps or company records are used.");
        actions.append(button("Run practice",() => runPractice(model,suite),""));
      }
      if (suite) showExamples(suite,report);
      content.append(actions);
    }

    function showExamples(suite,report) {
      const list = node("ol","","setup-examples");
      const failed = report?.cases.findIndex(c => !c.passed) ?? -1;
      if (failed >= 0) {
        const note = node("p","Practice stopped at example " + (failed + 1) + ". The expected result was not confirmed.","setup-blocked");
        note.setAttribute("role","alert");
        content.append(note);
      }
      for (const [i,example] of suite.cases.entries()) {
        const row = node("li"), details = node("details");
        const effect = example.expected.effect;
        const summary = node("summary",(i + 1) + ". " + (effect ? "Update " + effect.target.resource : "Pause for help"));
        const checked = report?.cases.find(c => c.id === example.id);
        const outcome = checked ? checked.passed ? "Passed" : "Check result" : report ? "Not run" : "";
        if (outcome) summary.append(node("span"," · " + outcome));
        details.append(summary,node("p",example.input.request));
        if (example.input.operating_limit) details.append(node("p",example.input.operating_limit));
        const args = effect?.arguments;
        const expected = !args ? "Ask a person for help and leave the record unchanged."
          : args.field && args.value ? "Set " + args.field + " to “" + args.value + "”."
          : Object.entries(args).map(([key,value]) => key.replaceAll("_"," ") + ": " + value).join(", ");
        details.append(node("p","Expected: " + expected,"setup-expectation"));
        details.name = "setup-example";
        details.open = i === Math.max(failed,0);
        row.append(details);
        list.append(row);
      }
      content.append(list);
    }

    async function runPractice(model,suite) {
      const waiting = node("p","Checking the sample tasks. This may take a minute.");
      page("Running practice",2).append(waiting);
      const active = () => current() && waiting.isConnected;
      try {
        const report = await api("/models/" + model.id + "/replay",{method:"POST",body:JSON.stringify(suite)});
        if (active()) await checkPractice(false,report);
      } catch (error) {
        if (!active()) return;
        if (!error.status || error.status === 408 || error.status >= 500) return checkPractice(true);
        opener("Practice unavailable","Check the model and your access before trying again.",
          "Reload choices", () => open());
      }
    }

    function review() {
      page("Review " + draft.name,3);
      const details = node("dl","","setup-summary");
      const pair = (label,value) => details.append(node("dt",label),node("dd",value));
      const modelName = id => modelOptions().find(([key]) => key === id)[1];
      pair("Team",named(teams).find(([key]) => key === draft.team)[1]);
      pair("Role",role().title + " (version " + draft.digest.slice(0,8) + ")");
      pair("Primary model",modelName(draft.primary));
      const selectedModel = profile(draft.primary);
      pair("Task instructions", selectedModel.task_instructions ? "Allowed" : "Blocked for this model");
      pair("Company search", companySearch(selectedModel));
      pair("Practice", role().verified_models.includes(draft.primary) ? "Passed for this role version" : "No passing result for this version");
      if (draft.fallback) pair("Backup model",modelName(draft.fallback));
      pair("Work mode",draft.mode[0].toUpperCase() + draft.mode.slice(1));
      pair("Requests",draft.everyone ? "Any verified employee" : "Approved requesters only");
      pair("Daily budget",admin ? "Set after creation" : "An administrator sets this after creation");
      const selected = eligible().filter(item => draft.selected.has(item.id));
      const tools = node("dd");
      if (!selected.length) tools.textContent = "No connected apps";
      for (const item of selected) {
        const line = describeBinding(item);
        if (draft.fallback && !item.result_models?.includes(draft.fallback)) {
          line.querySelector(".binding-copy").append(node("small","The backup model cannot receive results from this app.","setup-blocked"));
        }
        tools.append(line);
      }
      details.append(node("dt","Tools"),tools);
      content.append(details);
      const pause = node("input");
      pause.type = "checkbox";
      pause.disabled = options.require_release_signoff || !selectedModel.task_instructions;
      pause.checked = draft.paused || pause.disabled;
      const pauseLabel = node("label","","setup-binding");
      const copy = node("span","","binding-copy");
      const hint = node("small");
      copy.append(node("strong","Start paused"),hint);
      pauseLabel.append(pause,copy);
      const create = button("Add employee",() => {
        if (receipt || submitting || !current()) return;
        if (!crypto.randomUUID) {
          content.append(node("p","Use a secure connection to create an employee.","notice error"));
          return;
        }
        const request = {name:draft.name,team_id:draft.team,role:role().role,digest:draft.digest,
          primary:draft.primary, fallback:draft.fallback || null, bindings:selected.map(b => b.id),
          mode:draft.mode, company_requests:draft.everyone, start_paused:pause.checked};
        receipt = {key:crypto.randomUUID(),body:JSON.stringify(request), name:draft.name, team:draft.team};
        submit();
      },"");
      pause.onchange = () => {
        draft.paused = pause.checked;
        hint.textContent = options.require_release_signoff ? "Company policy requires release approval before work can start."
          : !selectedModel.task_instructions ? "This model cannot receive task instructions. Ask an administrator to check its access."
          : pause.checked ? "Set a daily budget and check access before resuming work."
          : "Tasks can enter the queue immediately. Model calls still need a daily budget.";
        create.textContent = pause.checked ? "Add paused employee" : "Add active employee";
      };
      pause.onchange();
      content.append(pauseLabel);
      if (draft.mode !== "shadow") content.append(node("small","This counts as a production AI employee, even while paused.","setup-commercial"));
      content.append(footer(button("Back",access),create));
    }
  }

  function recovery() {
    if (submitting) {
      page("Adding " + receipt.name + "...").append(node("p","Waiting for confirmation. You can close this window and return to check."),footer(button("Close",dismiss)));
      return;
    }
    opener("Check the request for " + receipt.name,
      "The last request was not confirmed. Retry with the same details to recover the original employee or finish creating one.",
      "Retry safely", submit);
  }
  async function submit() {
    if (!receipt || submitting) return;
    const attempt = receipt;
    submitting = true;
    recovery();
    try {
      const result = await api("/seats",{method:"POST",headers:{"Idempotency-Key":attempt.key},body:attempt.body});
      if (receipt !== attempt) return;
      if (!result.id || typeof result.paused !== "boolean" || typeof result.release_pending !== "boolean") throw new Error("Unconfirmed");
      receipt = null;
      submitting = false;
      const status = result.release_pending ? "Release approval is required before work can start."
        : result.paused ? "Work is paused. Check the daily budget and requester access before resuming."
        : "Assignments are enabled. Model calls need both company and employee budgets.";
      const session = visit;
      if (!dialog.open) {
        await refresh().catch(() => {});
        return;
      }
      const actions = footer();
      const directory = node("small");
      directory.setAttribute("role","status");
      page(attempt.name + " added").append(node("p",status),directory,actions);
      const active = () => session === visit && dialog.open && actions.isConnected;
      function showEmployee() {
        dialog.close();
        revealEmployee(result.id);
      }
      async function loadDirectory(retry = false) {
        directory.textContent = "Checking the directory...";
        try {
          await refresh();
          if (!active()) return;
          const ref = employee(result.id)?.reference;
          directory.textContent = ref ? "Directory reference: " + ref : "";
          const view = button("View AI employees",showEmployee,"");
          actions.append(view);
          if (retry) restoreFocus(view);
        } catch {
          if (!active()) return;
          directory.textContent = "Employee saved. Refresh to find them in the directory.";
          const reload = button("Refresh directory", () => {
            reload.remove();
            loadDirectory(true);
          });
          actions.append(reload);
          if (retry) restoreFocus(reload);
        }
      }
      // This may be the company's first team, created since sign-in.
      refreshAccess().then(scopes => {
        if (!active() || !scopes?.teams.some(t => t.id === attempt.team)) return;
        actions.prepend(button(scopes.admin ? "Review budget" : "View usage", () => {
          dialog.close();
          navigate("workers", {team:attempt.team, id:result.id});
        }));
      }).catch(() => {
        if (active()) actions.before(node("small","Usage is unavailable. Check with your administrator before starting work."));
      });
      await loadDirectory();
    } catch (error) {
      if (receipt !== attempt) return;
      submitting = false;
      if ([400,403,404,409,422].includes(error.status)) {
        receipt = null;
        if (dialog.open) opener("Check the setup again",error.message,"Reload choices", () => open());
      } else if (dialog.open) recovery();
    }
  }
  dialog.onclose = () => {
    if (!dialog.open) { visit++; content.replaceChildren(); }
  };
  function clearPublished() {
    published.hidden = true;
    published.replaceChildren();
  }
  byId("manifest").addEventListener("input",clearPublished);
  byId("role-file").addEventListener("change",clearPublished);
  add.onclick = () => open();
  return {
    permissions(scopes) {
      admin = scopes.admin;
      add.hidden = !admin && !scopes.teams?.length;
    },
    published(title,digest) {
      published.replaceChildren(node("strong",title + " published"),node("small","Version " + digest.slice(0,12)));
      if (!add.hidden) published.append(button("Add an AI employee with this role",() => open(digest)));
      published.hidden = false;
    },
    clear() {
      visit++;
      admin = false;
      receipt = null;
      submitting = false;
      dialog.close();
      add.hidden = true;
      content.replaceChildren();
      clearPublished();
    }
  };
}
