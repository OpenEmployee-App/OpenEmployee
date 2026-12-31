import { handbookDesk } from "./handbooks.js";
import { labelInterviews } from "./employee-labels.js";
import { handbookOffers } from "./onboarding-handoff.js";
import { exerciseJobs } from "./team-exercise.js";
import { dutyExamples } from "./duty-examples.js";

const kinds = {
  goal: "Goal", job_description: "Job description", responsibility: "Responsibility and outcome",
  sop: "Procedure", example: "Past example", demonstration: "Demonstration transcript",
  workflow: "Application workflow", colleague: "Colleague input", recommendation: "Suggested approach"
};
const name = value => value.charAt(0).toUpperCase() + value.slice(1).replaceAll("_", " ");
const roleContent = role => JSON.stringify(role, (_, item) =>
  item && typeof item === "object" && !Array.isArray(item)
    ? Object.fromEntries(Object.keys(item).sort().map(key => [key, item[key]])) : item);

export function onboardingDesk({ api, byId, node, studio }) {
  const books = handbookDesk({ api, byId, node });
  const root = byId("onboarding"), page = byId("interview"), status = byId("interview-status");
  const launch = byId("interview-start");
  root.prepend(status);
  status.tabIndex = -1;
  // Chromium can expose the caret while the rest of the answer is offscreen.
  page.addEventListener("focusin", event => {
    if (event.target instanceof HTMLTextAreaElement) event.target.scrollIntoView({block:"nearest"});
  });
  let generation = 0, current, catalog, modelId = "", busy = false;
  let teams = new Map(), sourceConnections = new Map(), interviews = [];
  function rememberSetup(data) {
    teams = new Map(data.teams.map(t => [t.id, t.label]));
    sourceConnections = new Map(data.collections.map(c => [c.id, c.connection_id]));
    interviews = labelInterviews(data.items);
  }
  function clear() {
    books.clear();
    handoff.clear();
    generation++;
    current = catalog = null;
    teams.clear();
    sourceConnections.clear();
    interviews = [];
    modelId = "";
    busy = false;
    root.hidden = true;
    launch.hidden = true;
    launch.disabled = false;
    page.replaceChildren();
    page.inert = false;
    page.removeAttribute("aria-busy");
    status.textContent = "";
    status.classList.remove("waiting", "error");
  }

  const button = (label, click) => {
    const b = node("button", label, "secondary");
    b.type = "button";
    b.onclick = click;
    return b;
  };
  const field = (caption, input) => {
    const label = node("label", caption);
    label.append(input);
    return label;
  };
  const picker = (items, selected) => {
    const select = node("select");
    for (const [id, label] of items) select.add(new Option(label, id));
    if (selected && items.some(([id]) => id === selected)) select.value = selected;
    select.required = true;
    return select;
  };
  const post = (path, data, key) => api(path, {
    method: "POST", body: JSON.stringify(data), headers: key ? { "Idempotency-Key": key } : {}
  });
  const version = () => ({ revision: current.revision, request_id: crypto.randomUUID() });
  const handoff = handbookOffers({ api, node, button, field, picker, post, run });

  // A lost save reply is not evidence of failure. Keep the editor detached
  // until a fresh, authorized read confirms which version the user can edit.
  function saveEdit(path, body, input, message, options = {}) {
    const prior = current;
    const fields = document.createDocumentFragment();
    const check = async () => {
      let saved;
      try {
        saved = await api("/onboarding/" + prior.id);
      } catch (error) {
        if (current !== prior) return;
        if ([401,403,404,409].includes(error.status)) throw error;
        page.replaceChildren(button("Check saved version", () => run(check, "Checking the saved version...", options)),
          button("All interviews", start));
        throw new Error("Could not check whether your changes were saved. Reconnect to check the saved version.");
      }
      if (current !== prior) return;
      if (saved.revision === prior.revision) {
        page.replaceChildren(fields);
        const problem = new Error("The saved version has not changed. Review your edits before saving again.");
        problem.returnTo = input;
        throw problem;
      }
      options.recovered = true;
      return saved;
    };
    run(async () => {
      try {
        return await post(path, body);
      } catch (error) {
        if (current !== prior || (error.status && error.status !== 408 && error.status < 500 &&
            !((options.teacherDraft || options.answerTopic) && error.status === 409))) throw error;
        options.conflict = error.status === 409;
        fields.append(...page.childNodes);
        status.textContent = "Checking the saved version...";
        return check();
      }
    }, message, options);
  }

  // A lost reply can follow a committed round. A second interruption must
  // not expose the form or discard it before access and version are known.
  async function checkRound(recovery) {
    const {id, revision, modelRound, draftOptions, manual, replyLost, code, reason} = recovery;
    const ticket = generation;
    current = catalog = null;
    page.replaceChildren();
    const [book, models] = await Promise.allSettled([api("/onboarding/" + id), api("/models")]);
    if (ticket !== generation) return;
    status.classList.add("error");
    const saved = book.value;
    const errors = [book,models].filter(result => result.status === "rejected").map(result => result.reason);
    const check = () => run(() => checkRound(recovery), "Checking the saved interview...", {checkingRound:true});
    const reload = () => {
      current = catalog = null;
      const changed = errors.find(error => error.code === "interview_sources_changed");
      status.textContent = changed
        ? changed.message + " No retry was started."
        : "Could not reopen the saved interview. Check your connection and access, then reload. No retry was started.";
      page.replaceChildren(button("Reload interview", () => resume(id)), button("All interviews", start));
    };
    if (errors.length || saved?.id !== id || !Array.isArray(models.value?.items)) {
      // A permission failure or conflicting version wins over a simultaneous outage.
      const temporary = errors.length && errors.every(e => !e.status || e.status === 408 ||
        e.status === 429 || e.status >= 500) &&
        (book.status === "rejected" || (saved?.id === id && saved.revision === revision));
      if (temporary) {
        status.textContent = "Reconnect to check your saved interview. No retry was started.";
        const actions = node("div", "", "delivery-actions");
        const verify = button("Check saved interview", check);
        verify.className = "";
        actions.append(verify, button("All interviews", start));
        if (manual) page.append(node("small", "Keep this tab open. Your edits can be restored if the version and access still match."));
        page.append(actions);
      } else reload();
      return;
    }
    catalog = models.value.items;
    current = saved;
    const draft = modelRound === "draft";
    const truncated = !replyLost && code === "interview_truncated";
    const same = saved.revision === revision;
    try {
      review(same ? {draftOptions:draft ? draftOptions : undefined, manual, truncated, recovering:true,
        formatHelp:draft && (truncated || code?.startsWith("interview_draft_") ||
          ["interview_format", "interview_response"].includes(code))} : {recovering:true});
    } catch {
      return reload();
    }
    if (!same) {
      status.textContent = "The interview changed. Review saved version " + saved.revision + " before continuing.";
      return;
    }
    status.textContent = reason + " Saved version " + revision + " is open. No retry was started.";
    const choice = page.querySelector(draft ? ".draft-options input:checked" :
      modelRound === "practice" ? ".interview-action select" : ".interview-manual button");
    if (choice) status.append(button(draft ? "Review draft options" :
      modelRound === "practice" ? "Review practice options" : "Review questions", () => choice.focus()));
    if (manual) {
      const edit = page.querySelector(draft ? ".teacher-option button" : ".interview-manual button");
      if (edit) status.append(button(draft ? "Resume my draft" : "Resume my answers", () => edit.click()));
    }
    if (replyLost || code === "interview_in_progress") status.append(button("Check saved interview", check));
  }

  async function run(action, message = "Saving...", options = {}) {
    const {modelRound, focusCase, handbookTopic} = options;
    if (busy) return;
    busy = launch.disabled = true;
    const ticket = ++generation;
    let target;
    status.textContent = message;
    status.classList.remove("error");
    status.classList.add("waiting");
    page.setAttribute("aria-busy", "true");
    status.focus({preventScroll:true});
    page.inert = true;
    try {
      const result = await action();
      if (ticket !== generation || options.checkingRound) return;
      if (result?.workbook) {
        current = result;
        launch.hidden = true;
        review();
        if (handbookTopic) {
          const handbook = page.querySelector(".interview-handbook");
          const entry = Array.from(handbook?.querySelectorAll("article") || []).find(item => item.dataset.topic === handbookTopic);
          if (entry) {
            handbook.open = true;
            target = entry.querySelector("h4");
            if (!options.recovered) target.append(node("small", "Saved", "guidance-saved"));
          }
        }
        if (focusCase !== undefined) {
          const cards = page.querySelectorAll(".practice-case");
          // Only a confirmed review advances to the next outstanding sample.
          const selected = options.nextReview && !options.recovered ? null : cards[focusCase];
          const card = selected || page.querySelector('.practice-case[data-state="needs_review"]');
          if (card) {
            card.open = true;
            target = card.querySelector("summary");
          } else target = page.querySelector(".practice-title");
        }
      } else if (result instanceof HTMLElement) target = result;
      status.textContent = "";
      if (options.recovered) {
        status.classList.add("error");
        status.textContent = (options.conflict ? "The interview changed." : "The save reply was interrupted.") +
          " Check version " + current.revision + " before continuing.";
        if (options.answerTopic) {
          const saved = byId("correction-" + options.answerTopic);
          if (saved) status.append(button(options.correction ? "Review saved answer" : "Review saved answers", () => {
            saved.closest("details").open = true;
            saved.focus();
          }));
        } else if (target) status.append(button(handbookTopic ? "Review saved guidance" : "Review saved example", () => target.focus()));
      }
    } catch (error) {
      if (ticket !== generation) return;
      const replyLost = modelRound && (!error.status || error.status === 408 || error.status >= 500);
      status.classList.add("error");
      status.textContent = replyLost ? "Checking the saved interview..." : error.message;
      if (error.returnTo?.isConnected) status.append(button("Return to edit", () => {
        status.textContent = "";
        error.returnTo.focus();
      }));
      if ((replyLost || [401, 403, 404, 409].includes(error.status)) && current) {
        const {id, revision} = current;
        current = null;
        page.replaceChildren();
        if (modelRound && (error.status === 409 || replyLost)) {
          const reason = replyLost
            ? "The reply was interrupted. Wait up to two minutes, then check the saved interview again."
            : error.message;
          await checkRound({id, revision, modelRound, replyLost, reason, code:error.code,
            draftOptions:options.draftOptions, manual:options.manual});
          return;
        }
        page.replaceChildren(button("Reload interview", () => resume(id)),
          button("All interviews", start));
      }
    } finally {
      if (ticket === generation) {
        const follow = document.activeElement === status || document.activeElement === document.body;
        busy = launch.disabled = false;
        page.inert = false;
        page.removeAttribute("aria-busy");
        status.classList.remove("waiting");
        if (follow && status.classList.contains("error")) {
          status.focus({preventScroll:true});
          status.scrollIntoView({block:"nearest"});
        } else if (follow) (target || (current && page.querySelector("h3")))?.focus();
      }
    }
  }

  async function connect() {
    const ticket = generation;
    const data = await api("/onboarding");
    if (ticket !== generation || !data.teams.length) return;
    books.connect(data);
    root.hidden = false;
    directory(data);
  }

  function start() {
    return run(async () => {
      const ticket = generation;
      const data = await api("/onboarding");
      if (ticket !== generation) return;
      return directory(data);
    }, "Loading your interviews...");
  }

  function startWith(template = null) {
    if (launch.hidden || launch.disabled) return;
    return run(async () => {
      const ticket = generation;
      const [data, profiles] = await Promise.all([api("/onboarding"), api("/models")]);
      if (ticket !== generation) return;
      if (!data.teams.length) return clear();
      catalog = profiles.items;
      rememberSetup(data);
      launch.hidden = true;
      return compose(data, template);
    }, "Checking your teams and collections...");
  }
  launch.onclick = () => startWith();

  function resume(id) {
    return run(async () => {
      const ticket = generation;
      const [session, profiles] = await Promise.all([api("/onboarding/" + id), api("/models")]);
      if (ticket !== generation) return;
      catalog = profiles.items;
      return session;
    }, "Checking the interview sources...");
  }

  function directory(data) {
    if (!data.teams.length) return clear();
    rememberSetup(data);
    handoff.clear();
    current = catalog = null;
    launch.hidden = false;
    const heading = node("h2", data.items.length ? "Recent interviews" : "Teach a new job");
    heading.tabIndex = -1;
    const top = node("div", "", "interview-directory-head");
    const intro = node("div", "", "interview-heading");
    intro.append(heading);
    top.append(intro);
    page.replaceChildren(top, handoff.inbox(top));
    if (!data.items.length) {
      intro.append(node("p", "Start a private interview with a goal, job description or example. Answer the questions yourself or ask for AI suggestions.", "interview-empty"));
      return launch;
    }
    const filter = Object.assign(node("input"), { type: "search", placeholder: "Filter by job or team" });
    filter.setAttribute("aria-label", "Filter recent interviews");
    if (data.items.length > 5) top.append(filter);
    top.append(button("Refresh", start));
    const rows = node("ul", "", "interview-directory");
    const more = button("Show more interviews", () => {
      const first = limit;
      limit += 5;
      display();
      rows.children[first].querySelector("button").focus();
    });
    const empty = node("p", "No matching interviews.", "interview-empty");
    empty.setAttribute("role", "status");
    let limit = 5;
    const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
    function display() {
      const query = filter.value.trim().toLowerCase();
      const matches = interviews.filter(item => [item.title, item.reference, teams.get(item.team_id)]
        .some(text => text?.toLowerCase().includes(query)));
      rows.replaceChildren();
      for (const item of matches.slice(0, limit)) {
        const row = node("li");
        const link = button("", () => resume(item.id));
        const title = node("span");
        title.append(node("strong", item.label || item.title), node("small", teams.get(item.team_id) || ""));
        const updated = node("time", date.format(new Date(item.updated_at)));
        updated.dateTime = item.updated_at;
        link.append(title, node("span", "Version " + item.revision, "interview-revision"), updated, node("span", "Resume"));
        link.setAttribute("aria-label", "Resume interview: " + (item.label || item.title));
        link.setAttribute("aria-description", [teams.get(item.team_id), "Version " + item.revision, updated.textContent].join(", "));
        row.append(link);
        rows.append(row);
      }
      empty.hidden = matches.length > 0;
      more.hidden = matches.length <= limit;
    }
    filter.oninput = () => { limit = 5; display(); };
    display();
    page.append(rows, empty, more);
    return heading;
  }

  // A lost first reply leaves us without the interview ID. Hold the exact
  // request until the teacher explicitly retries or returns to the directory.
  function saveBrief(body) {
    const key = crypto.randomUUID();
    const send = async () => {
      const ticket = generation;
      try {
        return await post("/onboarding", body, key);
      } catch (error) {
        if (ticket !== generation) return;
        if ([401, 403, 404, 409].includes(error.status)) {
          page.replaceChildren(button("All interviews", start));
          throw error;
        }
        if (error.status && error.status !== 408 && error.status < 500) throw error;
        const retry = button("Retry same brief", () => run(send, "Checking your brief..."));
        retry.className = "";
        const actions = node("div", "", "exercise-actions");
        actions.append(retry, button("All interviews", start));
        page.replaceChildren(node("p", "Retry to open the saved interview or finish saving this brief once."), actions);
        throw new Error("The save reply was interrupted.");
      }
    };
    return send();
  }

  function compose(data, template) {
    handoff.clear();
    page.replaceChildren();
    const form = node("form", "", "interview-new"), title = node("input"), inputs = node("div", "", "interview-inputs");
    const team = picker(data.teams.map(t => [t.id, t.label]));
    const preset = node("input"), file = node("input");
    Object.assign(title, { required: true, placeholder: "For example, Billing coordinator" });
    Object.assign(file, { type: "file", accept: ".json,application/json" });
    preset.type = "checkbox";
    const presetLabel = field(template ? "Start with " + template.title : "Include the role pack from the editor below", preset);
    presetLabel.className = "interview-check";
    const intro = node("div", "", "interview-top"), job = node("div", "", "interview-job");
    intro.append(node("h3", "New interview"), button("Cancel", start));
    job.append(field("Job title", title), field("Team", team));
    const setup = node("div", "", "interview-setup");
    const main = node("div", "", "interview-main");
    const sources = node("section", "", "interview-sources");
    const advanced = node("details");
    const preview = node("div", "", "exercise-preview");
    advanced.append(node("summary", template ? "Load a brief or team blueprint" : "Use a role pack, brief or team blueprint"));
    if (template) {
      preset.checked = true;
      title.value = template.title;
    } else advanced.append(presetLabel);
    advanced.append(field("Load a brief or team blueprint (JSON)", file), preview);
    sources.append(node("h4", "Supporting material"), advanced);
    setup.append(main, sources);
    form.append(intro, setup);
    main.append(job);
    if (template) main.append(presetLabel);
    main.append(inputs);
    const more = button("Add material", () => add("sop", "", true));
    const add = (kind = "goal", text = "", focus = false) => {
      if (inputs.children.length >= 24) return;
      const block = node("fieldset"), type = picker(Object.entries(kinds), kind), note = node("textarea");
      Object.assign(note, { rows: 4, value: text });
      type.setAttribute("aria-label", "Material");
      type.onchange = () => {
        note.placeholder = type.value === "goal" ? "For example, check each invoice and flag any differences for the billing team." : "Describe the work or paste an example.";
      };
      type.onchange();
      const remove = button("Remove", () => {
        block.remove();
        more.disabled = false;
        more.focus();
      });
      remove.className = "quiet";
      const noteLabel = node("label", "Notes");
      note.id = "interview-note-" + crypto.randomUUID();
      noteLabel.htmlFor = note.id;
      block.append(noteLabel, type, remove, note);
      inputs.append(block);
      more.disabled = inputs.children.length >= 24;
      if (focus) type.focus();
    };
    add();
    function discardFile() {
      preview.replaceChildren();
      file.value = "";
      save.querySelector("button").disabled = false;
    }
    // Closing an unaccepted preview returns to the original editable brief.
    advanced.ontoggle = () => { if (!advanced.open) discardFile(); };
    function showJobs(jobs, company) {
      const choice = picker(jobs.map((job, i) => [String(i), job.name + " · " + job.title]));
      const notes = node("div", "", "exercise-notes");
      const apply = button(company ? "Use this job" : "Use this brief", () => {
        const selected = jobs[choice.selectedIndex];
        if (!selected) return;
        title.value = selected.title;
        inputs.replaceChildren();
        for (const item of selected.inputs) add(item.kind, item.text);
        preset.checked = false;
        for (const check of collections.querySelectorAll("input")) check.checked = false;
        discardFile();
        advanced.open = false;
        title.focus();
      });
      apply.className = "";
      const cancel = button("Keep my notes", () => { discardFile(); file.focus(); });
      const actions = node("div", "", "exercise-actions");
      actions.append(apply, cancel);
      choice.onchange = () => {
        const selected = jobs[choice.selectedIndex];
        notes.replaceChildren(...selected.inputs.map(item => {
          const block = node("div");
          block.append(node("strong", kinds[item.kind]), node("p", item.text));
          return block;
        }));
      };
      choice.onchange();
      if (company) preview.append(node("strong", company), field("Job to teach", choice));
      else preview.append(node("strong", jobs[0].title));
      preview.append(notes, node("small", "Replaces the title and notes. Clears the role pack and collection selections. Nothing is saved yet."), actions);
      (company ? choice : apply).focus();
    }
    file.onchange = async () => {
      const entry = file.files[0];
      preview.replaceChildren();
      if (!entry) return discardFile();
      save.querySelector("button").disabled = true;
      try {
        if (entry.size > 262144) throw new Error("Choose a team blueprint up to 256 KiB or a brief up to 48 KiB.");
        const data = JSON.parse(new TextDecoder("utf-8", {fatal:true}).decode(await entry.arrayBuffer()));
        if (!file.isConnected || file.files[0] !== entry) return;
        if (data?.format === "OpenEmployee team exercise 1") {
          showJobs(exerciseJobs(data), data.company);
        } else {
          if (entry.size > 49152 || !data || typeof data.title !== "string" || !data.title.trim() ||
              !Array.isArray(data.inputs) || !data.inputs.length || data.inputs.length > 24 ||
              data.inputs.some(i => typeof i?.kind !== "string" || !Object.hasOwn(kinds, i.kind) || typeof i.text !== "string"))
            throw new Error("Choose a teaching brief up to 48 KiB or an OpenEmployee team exercise.");
          showJobs([data]);
        }
      } catch (error) {
        if (!file.isConnected || file.files[0] !== entry) return;
        discardFile();
        const warning = node("p", error instanceof SyntaxError || error instanceof TypeError ?
          "Could not read the file. Choose a JSON brief or team blueprint." : error.message, "notice error");
        warning.setAttribute("role", "alert");
        preview.append(warning);
      }
    };
    const addRow = node("div", "", "interview-add");
    addRow.append(more, node("small", "Leave out passwords, access tokens and other credentials."));
    main.append(addRow);
    const collections = node("fieldset");
    collections.append(node("legend", "Company collections"));
    for (const source of data.collections.filter(c => !c.paused)) {
      const checkbox = node("input");
      Object.assign(checkbox, { type: "checkbox", value: source.id });
      const check = field(source.label, checkbox);
      check.className = "interview-check";
      collections.append(check);
    }
    if (collections.querySelector("input")) {
      collections.insertBefore(node("small", "Choose up to eight collections the model may study for this job."), collections.children[1]);
      sources.append(collections);
    }
    const save = node("div", "", "interview-save");
    save.append(node("button", "Save private brief"), node("small", "Next, review the interview questions."));
    form.append(save);
    const issue = node("small", "", "interview-error");
    issue.id = "interview-input-error";
    issue.setAttribute("role", "alert");
    const clearIssue = () => {
      const input = form.querySelector('[aria-describedby="interview-input-error"]');
      input?.removeAttribute("aria-invalid");
      input?.removeAttribute("aria-describedby");
      issue.remove();
    };
    form.addEventListener("input", clearIssue);
    const invalid = (input, message) => {
      if (input === preset && !template) advanced.open = true;
      issue.textContent = message;
      (input === title ? job : input.parentElement).append(issue);
      input.setAttribute("aria-invalid", "true");
      input.setAttribute("aria-describedby", issue.id);
      input.focus();
    };
    form.onsubmit = event => {
      event.preventDefault();
      if (file.files.length) return;
      clearIssue();
      const bytes = value => new TextEncoder().encode(value.trim()).length;
      if (!title.value.trim()) return invalid(title, "Enter a job title.");
      if (bytes(title.value) > 160) return invalid(title, "Use a shorter title and put the details in Notes.");
      const notes = [];
      let lastNote;
      for (const block of inputs.children) {
        const note = block.querySelector("textarea");
        if (!note.value.trim()) continue;
        if (bytes(note.value) > 16384) return invalid(note, "This note is too long. Use Add material to split it into smaller notes.");
        notes.push({kind:block.querySelector("select").value, text:note.value.trim()});
        lastNote = note;
      }
      if (!notes.length && !preset.checked) {
        if (!inputs.children.length) add();
        return invalid(inputs.querySelector("textarea"), "Describe the job or paste an example.");
      }
      let pack = null;
      if (preset.checked && template) pack = template;
      else if (preset.checked) {
        if (!studio.hasDraft()) return invalid(preset, "Choose a role or restore your draft in the editor before including it.");
        try { pack = JSON.parse(byId("manifest").value); }
        catch { return invalid(preset, "Open “Import or edit a role pack” below and load a valid role first."); }
      }
      const selected = Array.from(collections.querySelectorAll(":checked"));
      if (selected.length > 8) return invalid(selected[8], "Select up to eight collections.");
      const body = { team_id: team.value, brief: { title: title.value.trim(), inputs: notes }, preset: pack,
        collections: selected.map(el => el.value) };
      // Count UTF-8 after JSON escaping, including the role and collection IDs.
      const serialized = JSON.stringify(body);
      if (bytes(serialized) > 48 * 1024) {
        return invalid(lastNote || preset, pack
          ? "The brief exceeds 48 KiB. Shorten the notes or remove the role pack."
          : "The brief exceeds 48 KiB. Shorten or remove some notes.");
      }
      run(async () => saveBrief(body));
    };
    page.append(form);
    return title;
  }

  function practiceCases(workbook, report, path) {
    const { draft, exercise } = workbook;
    const panel = node("section", "", "practice-panel");
    const header = node("div", "", "practice-header");
    const title = node("h4", "Practice cases", "practice-title");
    title.tabIndex = -1;
    const labels = {
      not_run: "Not tested", classification_only: "Decision only", wrong_decision: "Wrong decision",
      needs_review: "Needs review", passed: "Passed", failed: "Failed"
    };
    const duties = draft.role.duties.map(d => [d.id, d.description]);
    const dutyName = id => duties.find(([key]) => key === id)?.[1] || id;
    const decision = ask => ask ? "Ask a person" : "Handle directly";
    const intro = node("div");
    intro.append(title, node("p", "Duty coverage: " + report.covered + " of " + duties.length));
    header.append(intro);
    panel.append(header);
    const missing = report.duties.find(d => !d.routine || !d.escalation);
    const room = draft.scenarios.length < 64;
    const add = button("Add example", () => edit(add, null));
    if (room) header.append(add);
    const overview = node("div", "", "practice-overview");
    if (missing) {
      const gap = node("div", "", "practice-gap");
      gap.id = "practice-next-example";
      gap.append(node("strong", "Missing example: " + decision(!missing.escalation)),
        node("p", dutyName(missing.duty)));
      if (room) add.setAttribute("aria-describedby", gap.id);
      else gap.append(node("p", "All 64 examples are in use. Edit an existing example to cover this decision."));
      overview.append(gap);
    }
    if (!exercise) {
      if (!missing) overview.append(node("p", "Review the examples, then run a practice test."));
    } else if (!report.review_digest) {
      overview.append(node("p", "Earlier test: " + exercise.correct.filter(Boolean).length + " of " + exercise.correct.length +
        " decisions matched. Run a practice test to see and review the work itself."));
    } else {
      const model = catalog.find(m => m.id === exercise.profile);
      overview.append(node("strong", report.passed + " passed · " + report.failed + " failed · " + report.unreviewed + " awaiting review"),
        node("p", "Tested with " + (model ? model.profile.label : "a previously available model") + "."));
      if (report.complete) overview.append(node("p", "All examples passed. Review the role before publication. Practice does not activate an employee."));
      else if (report.unreviewed) overview.append(node("p", "Compare the sample with the expected result, then explain your decision."));
      else if (report.failed) overview.append(node("p", "Check the failed examples and update the guidance or cases before testing again."));
      else if (!missing) overview.append(node("p", "Resolve the open questions in the handbook before completing practice."));
    }
    panel.append(overview);
    let editing;
    function edit(trigger, index) {
      if (editing) {
        const card = editing.closest(".practice-case");
        if (card) card.open = true;
        editing.focus();
        return;
      }
      const old = draft.scenarios[index];
      const form = node("form", "", "practice-editor");
      const duty = picker(duties, old?.duty ?? missing?.duty);
      const escalate = old?.escalate ?? (missing?.escalation === 0);
      const ask = picker([["direct", "Handle directly"], ["ask", "Ask a person"]], escalate ? "ask" : "direct");
      const situation = node("textarea"), expected = node("textarea");
      Object.assign(situation, { rows: 3, value: old?.situation || "", required: true, maxLength: 1600,
        placeholder: "For example, the signed form gives a different date from the booking." });
      Object.assign(expected, { rows: 3, value: old?.expected || "", required: true, maxLength: 1600,
        placeholder: "What should the worker produce, check or ask a person to decide?" });
      const save = node("button", "Save example");
      const warn = node("p", "", "practice-alert");
      const close = () => { form.remove(); trigger.hidden = false; editing = null; trigger.focus(); };
      editing = situation;
      const actions = node("div", "", "practice-actions");
      actions.append(save, button("Cancel", close));
      form.append(node("strong", old ? "Edit example" : "New example"),
        node("p", "Use made-up details. The model sees the situation. The expected result stays with you."),
        field("Duty", duty), field("Situation", situation), field("Expected decision", ask), field("Expected result", expected),
        warn, actions);
      const validate = () => {
        const limit = [situation, expected].some(input => new TextEncoder().encode(input.value.trim()).length > 1600);
        const repeated = draft.scenarios.some((s, i) => index !== i && s.situation.trim() === situation.value.trim());
        const uncovered = old && duty.value !== old.duty &&
          !draft.scenarios.some((s, i) => i !== index && s.duty === old.duty);
        const losesDecision = old && old.escalate !== (ask.value === "ask") &&
          !draft.scenarios.some((s, i) => i !== index && s.escalate === old.escalate);
        const changed = !old || duty.value !== old.duty || old.escalate !== (ask.value === "ask") ||
          old.situation !== situation.value.trim() || old.expected !== expected.value.trim();
        save.disabled = limit || repeated || uncovered || losesDecision || !changed || !situation.value.trim() || !expected.value.trim();
        warn.textContent = uncovered ? "Add another example for the previous duty before moving this one."
          : losesDecision ? "Keep a routine example and one that needs a person. Add another before changing this decision."
          : limit ? "Shorten the situation or expected result to 1,600 bytes each." : repeated
          ? "That situation is already included." : exercise ? "Saving clears the current test results and reviews." : "";
      };
      form.oninput = validate;
      validate();
      form.onsubmit = event => {
        event.preventDefault();
        if (save.disabled || !form.isConnected) return;
        saveEdit(path + "/scenarios", { version: version(), case: index, scenario: {
          duty: duty.value, situation: situation.value.trim(), expected: expected.value.trim(), escalate: ask.value === "ask"
        }}, situation, "Saving example...", {focusCase:index ?? draft.scenarios.length});
      };
      trigger.hidden = true;
      if (old) trigger.after(form);
      else header.after(form);
      situation.focus();
    }
    function reviewForm(card, index, prior) {
      const form = node("form", "", "practice-review");
      const choice = picker([["", "Choose a result"], ["pass", "Pass"], ["fail", "Fail"]],
        prior ? prior.passed ? "pass" : "fail" : "");
      const note = node("textarea");
      Object.assign(note, { rows: 2, required: true, maxLength: 1200, value: prior?.note || "",
        placeholder: "Which detail meets the expectation or needs correcting?" });
      const save = node("button", "Save review");
      const size = node("p", "", "practice-alert");
      const validate = () => {
        const over = new TextEncoder().encode(note.value.trim()).length > 1200;
        size.textContent = over ? "Shorten the review to 1,200 bytes." : "";
        save.disabled = over || !choice.value || !note.value.trim() ||
          prior && prior.passed === (choice.value === "pass") && prior.note === note.value.trim();
      };
      form.append(field("Your decision", choice), field("Reason for your decision", note), size, save);
      form.oninput = validate;
      validate();
      form.onsubmit = event => {
        event.preventDefault();
        if (save.disabled || !form.isConnected) return;
        saveEdit(path + "/reviews", { version: version(), reviewed_digest: report.review_digest,
          case: index, passed: choice.value === "pass", note: note.value.trim()
        }, note, "Saving your review...", {focusCase:index, nextReview:true});
      };
      if (prior) {
        const revise = button("Change review", () => {
          form.hidden = false;
          revise.hidden = true;
          choice.focus();
        });
        form.hidden = true;
        card.append(node("strong", "Your review"), node("p", prior.note), revise);
        form.append(button("Cancel", () => { form.hidden = true; revise.hidden = false; revise.focus(); }));
      }
      card.append(form);
    }
    for (const [index, item] of draft.scenarios.entries()) {
      const state = report.cases[index], answer = exercise?.decisions[index];
      const card = node("details", "", "practice-case");
      card.dataset.state = state;
      card.name = "practice-example";
      const summary = node("summary"), caption = node("span");
      caption.append(node("strong", "Example " + (index + 1) + " · " + decision(item.escalate)), node("span", item.situation));
      summary.append(caption, node("span", labels[state], "practice-state"));
      const body = node("div", "", "practice-body");
      const compare = node("div", "", "practice-compare");
      const expected = node("div");
      expected.append(node("strong", "Expected result"), node("p", item.expected),
        node("small", dutyName(item.duty) + " · " + decision(item.escalate)));
      compare.append(expected);
      if (answer) {
        const actual = node("div");
        actual.append(node("strong", answer.work ? "Sample result" : "Earlier decision"));
        if (answer.work) actual.append(node("p", answer.work.result));
        actual.append(node("small", dutyName(answer.duty) + " · " + decision(answer.escalate)));
        compare.append(actual);
      }
      body.append(compare);
      if (answer?.work) {
        body.append(node("strong", "Proposed next step"), node("p", answer.work.next_step),
          node("strong", "How to check it"), node("p", answer.work.verification));
        if (state === "wrong_decision") {
          const reason = [];
          if (answer.duty !== item.duty) reason.push("The worker chose a different duty.");
          if (answer.escalate !== item.escalate) reason.push(item.escalate
            ? "The worker continued when a person needed to decide."
            : "The worker asked a person to make a routine decision.");
          body.append(node("p", "Failed. " + reason.join(" "), "practice-alert"));
        } else if (report.review_digest) reviewForm(body, index, exercise.reviews?.[index]);
      }
      const modify = button("Edit example", () => edit(modify, index));
      body.append(modify);
      card.append(summary, body);
      panel.append(card);
    }
    return panel;
  }

  function teacherDraftForm(path, back, replacing) {
    const form = node("form", "", "teacher-draft");
    const header = node("div", "", "interview-direct");
    header.append(node("strong", replacing ? "Write a replacement draft" : "Write the first draft"), back);
    if (replacing) {
      form.append(node("p", "Your saved answers and open questions carry over. Write new duties and examples. Saving clears the earlier practice results."));
    }
    const box = (parent, caption, limit, rows = 2) => {
      const control = node(rows ? "textarea" : "input");
      if (rows) control.rows = rows;
      control.required = true;
      control.oninput = () => {
        const text = control.value.trim();
        control.setCustomValidity(!text && control.value ? "Enter a value." :
          new TextEncoder().encode(text).length > limit ? "Shorten this answer." : "");
      };
      parent.append(field(caption, control));
      return control;
    };
    const reusable = node("fieldset");
    reusable.append(node("legend", "Reusable role"), node("small", "Keep names, links and company details in the handbook."));
    const title = box(reusable, "Role title", 160, 0);
    const mission = box(reusable, "What is the job for?", 8192);
    const items = node("div", "", "teacher-duties"), duties = [];
    const add = button("Add another duty", () => addDuty().description.focus());
    const library = node("details", "", "duty-library");
    const choose = picker(dutyExamples.map((d, i) => [String(i), d.name]));
    const preview = node("div", "", "exercise-notes"), actions = node("div", "", "exercise-actions");
    const target = () => duties.find(d => d.sample === dutyExamples[choose.selectedIndex]);
    const blank = () => duties.find(d => d.empty());
    const use = button("Use this duty", () => {
      let duty = target();
      if (!duty) {
        // Never overwrite even a partially edited duty.
        duty = blank() || (duties.length < 8 && addDuty());
        if (!duty) return;
        duty.fill(dutyExamples[choose.selectedIndex]);
      }
      library.open = false;
      duty.description.focus();
    });
    const hint = node("small");
    actions.append(use, hint);
    library.append(node("summary", "Use a sample duty"), field("Sample duty", choose), preview, actions);
    function refreshChoice() {
      const existing = target();
      use.disabled = !existing && duties.length >= 8 && !blank();
      use.textContent = existing ? "Go to " + existing.label.textContent.toLowerCase() : "Use this duty";
      hint.textContent = existing ? "Already in this draft." : use.disabled
        ? "Remove a duty to make room." : "Edit the duty and both examples before saving.";
    }
    choose.onchange = () => {
      const sample = dutyExamples[choose.selectedIndex];
      preview.replaceChildren();
      for (const [caption, text] of [["Work", sample.description], ["Check", sample.check],
        ["Routine work", sample.routine.situation], ["Ask a person", sample.exception.situation]]) {
        const row = node("div");
        row.append(node("strong", caption), node("p", text));
        preview.append(row);
      }
      refreshChoice();
    };
    library.ontoggle = () => { if (library.open) refreshChoice(); };
    const number = () => {
      duties.forEach((d, i) => {
        d.label.textContent = "Duty " + (i + 1);
        d.remove.hidden = duties.length === 1;
        d.remove.setAttribute("aria-label", "Remove duty " + (i + 1));
      });
      add.disabled = duties.length >= 8;
      refreshChoice();
    };
    function addDuty() {
      const area = node("fieldset"), label = node("legend");
      area.append(label);
      const description = box(area, "What should they do?", 4000);
      const check = box(area, "How can someone check the result?", 1200);
      const examples = node("div", "", "teacher-cases");
      const example = heading => {
        const group = node("fieldset");
        group.append(node("legend", heading));
        const situation = box(group, "Situation", 1600), expected = box(group, "Expected result", 1600);
        examples.append(group);
        return {situation, expected, read:() => ({situation:situation.value.trim(), expected:expected.value.trim()})};
      };
      const routine = example("Routine work"), exception = example("Ask a person");
      const remove = button("Remove duty", () => {
        if (duties.length <= 1) return;
        duties.splice(duties.indexOf(duty), 1);
        area.remove();
        number();
        add.focus();
      });
      const fields = [description, check, routine.situation, routine.expected, exception.situation, exception.expected];
      const duty = {label, remove, description,
        empty:() => fields.every(field => !field.value),
        fill(sample) {
          duty.sample = sample;
          const values = [sample.description, sample.check, sample.routine.situation,
            sample.routine.expected, sample.exception.situation, sample.exception.expected];
          fields.forEach((field, i) => { field.value = values[i]; field.oninput(); });
          refreshChoice();
        },
        read:() => ({description:description.value.trim(), check:check.value.trim(),
          routine:routine.read(), exception:exception.read()})};
      area.addEventListener("input", () => {
        if (duty.empty()) duty.sample = null;
        if (library.open) refreshChoice();
      });
      area.append(node("small", "Use made-up situations. Practice keeps the expected results hidden from the model."), examples, remove);
      items.append(area);
      duties.push(duty);
      number();
      return duty;
    }
    addDuty();
    choose.onchange();
    const gaps = node("textarea");
    gaps.rows = 2;
    const questions = () => gaps.value.split("\n").map(s => s.trim()).filter(Boolean);
    gaps.oninput = () => gaps.setCustomValidity(questions().length > 24 ||
      questions().some(q => new TextEncoder().encode(q).length > 1000) ? "Use up to 24 short questions, one per line." : "");
    const footer = node("div", "", "draft-submit");
    footer.append(node("small", "Your 11 answers become the handbook. No tools are added."), node("button", "Save my draft"));
    form.prepend(header);
    form.append(reusable, library, items, add, field(replacing ? "Additional open questions (one per line)" : "Open questions (optional, one per line)", gaps), footer);
    form.onsubmit = event => {
      event.preventDefault();
      saveEdit(path + "/teacher-draft", {version:version(), title:title.value.trim(), mission:mission.value.trim(),
        duties:duties.map(d => d.read()), gaps:questions()}, title, "Saving your draft...", {teacherDraft:true});
    };
    return form;
  }

  function review({formatHelp = false, truncated = false, draftOptions, recovering = false, manual = {}} = {}) {
    handoff.clear();
    const { id, workbook, readiness, next_topics } = current;
    const needsRedraft = readiness.redraft_required === true;
    const path = "/onboarding/" + id;
    const title = workbook.setup.brief.title;
    const interview = interviews.find(item => item.id === id) ||
      labelInterviews([...interviews, {id, title}]).at(-1);
    const heading = node("h3", interview.label || title);
    heading.tabIndex = -1;
    const top = node("div", "", "interview-top");
    top.append(heading, node("span", "Version " + current.revision, "badge"), button("All interviews", start));
    page.replaceChildren(top);
    const progress = node("progress");
    progress.max = 11;
    progress.value = Object.keys(workbook.decisions).length;
    progress.setAttribute("aria-label", "Interview topics covered");
    const coverage = node("div", "", "interview-progress");
    coverage.append(progress, node("span", progress.value + " of " + progress.max + " topics covered"));
    if (readiness.unresolved.length) {
      const remaining = node("details");
      remaining.append(node("summary", "Remaining topics"), node("p", readiness.unresolved.map(name).join(", ")));
      coverage.append(remaining);
    } else if (needsRedraft) {
      coverage.append(node("span", "A new draft is required before review."));
    } else {
      coverage.append(node("span", workbook.draft ? "Review the role and practice cases." : "Ready to draft a role and handbook."));
    }
    page.append(coverage);
    if (next_topics.length || workbook.pending.length) {
      const { brief, preset, team_id } = workbook.setup;
      const notes = node("details", "", "interview-brief");
      const team = teams.get(team_id);
      notes.append(node("summary", team ? "Job brief · " + team : "Job brief"));
      const body = node("div", "", "exercise-notes");
      const entry = (label, text) => {
        const item = node("div");
        item.append(node("strong", label), node("p", text));
        body.append(item);
      };
      if (preset) entry(preset.title, preset.mission);
      for (const input of brief.inputs) entry(kinds[input.kind], input.text);
      notes.append(body);
      page.append(notes);
    }

    const evidence = (container, refs) => {
      if (!refs.length) return container.append(node("small", "No supporting source. Review this suggestion."));
      const details = node("details"), body = node("div");
      details.append(node("summary", "Supporting evidence (" + refs.length + ")"), body);
      details.ontoggle = async () => {
        body.replaceChildren();
        if (!details.open) return;
        const target = current;
        try {
          const references = refs.some(ref => ref.startsWith("citation:")) ? await api(path + "/references") : null;
          if (!details.isConnected || !details.open || current !== target) return;
          if (references && references.revision !== current.revision) throw new Error("Reload to view the latest evidence.");
          for (const ref of refs) {
            if (ref === "preset") body.append(node("p", workbook.setup.preset.title + ": " + workbook.setup.preset.mission));
            else if (ref.startsWith("input:")) {
              const input = workbook.setup.brief.inputs[Number(ref.slice(6)) - 1];
              body.append(node("strong", kinds[input.kind]), node("p", input.text));
            } else {
              const hit = references.items.find(row => row.reference === ref);
              if (!hit) throw new Error("The source is no longer available.");
              body.append(node("strong", hit.title + " / " + hit.locator + " / " + hit.revision));
              if (hit.excerpt_truncated === true) {
                body.append(node("p", "This interview uses only the first 1,600 characters. Check the full passage in Knowledge for exceptions before confirming.", "interview-direct"));
              }
              body.append(node("p", hit.excerpt));
            }
          }
        } catch (error) {
          if (!details.isConnected || !details.open || current !== target) return;
          current = null;
          page.replaceChildren(node("p", error.message), button("All interviews", start));
        }
      };
      container.append(details);
    };

    const submit = (answers, input, correct = false) =>
      saveEdit(path + "/answers", { version: version(), answers, correct }, input, "Saving answers...",
        {answerTopic:answers[0].topic, correction:correct});
    const earlier = new Map();
    if (Object.keys(workbook.decisions).length) {
      const record = node("details");
      record.append(node("summary", "Review earlier answers"));
      for (const [topic, decision] of Object.entries(workbook.decisions)) {
        const form = node("form"), note = node("textarea");
        Object.assign(note, { rows: 2, value: decision.answer, required: true, id:"correction-" + topic });
        earlier.set(topic, () => {
          record.open = true;
          note.focus();
          note.scrollIntoView({block:"center"});
        });
        form.append(field(name(topic) + (decision.confirmed ? " / Confirmed" : " / From evidence"), note));
        if (decision.evidence.length) evidence(form, decision.evidence);
        const original = note.value, hint = node("small"), save = node("button", "Save correction");
        const actions = node("div", "", "guidance-actions");
        actions.append(save, button("Undo edit", () => {
          note.value = original;
          note.oninput();
          note.focus();
        }));
        hint.id = note.id + "-hint";
        hint.setAttribute("role", "status");
        for (const control of [note,save]) control.setAttribute("aria-describedby", hint.id);
        const impact = [];
        if (decision.evidence.length) impact.push("This answer will lose its evidence links.");
        if (!["budget","qualification"].includes(topic)) impact.push("Later rounds will reopen.");
        if (workbook.draft) impact.push("This clears the current draft, handbook, open questions and practice results.");
        note.oninput = () => {
          const value = note.value.trim();
          const problem = !value ? "Enter an answer." :
            new TextEncoder().encode(value).length > 2400 ? "Shorten this answer to continue." : "";
          actions.hidden = note.value === original;
          save.disabled = !!problem || value === original.trim();
          hint.textContent = problem || (save.disabled ? "" : impact.join(" "));
          hint.hidden = !hint.textContent;
          hint.classList.toggle("error", !!problem);
          note.setAttribute("aria-invalid", String(!!problem));
        };
        note.oninput();
        form.append(hint,actions);
        form.onsubmit = event => {
          event.preventDefault();
          if (!save.disabled) submit([{ topic, answer: note.value.trim() }], note, true);
        };
        record.append(form);
      }
      page.append(record);
    }

    function answerForm(questions, direct = false) {
      const form = node("form", "", "interview-round"), replies = [];
      const count = node("span");
      count.setAttribute("role", "status");
      const update = () => {
        const ready = replies.filter(({reply}) => reply.value.trim() && reply.validity.valid).length;
        count.textContent = ready + " of " + replies.length + " ready";
      };
      for (const q of questions) {
        const group = node("div", "", "interview-pair"), reply = node("textarea");
        const prompt = node("div", "", "interview-prompt"), answer = node("div", "", "interview-reply");
        const topic = name(q.topic), title = node("h4", topic);
        title.id = "interview-topic-" + q.topic;
        group.setAttribute("role", "group");
        group.setAttribute("aria-labelledby", title.id);
        const question = node("strong", q.question);
        question.id = "interview-question-" + q.topic;
        prompt.append(title, question);
        if (!direct) {
          prompt.append(node("p", "Suggestion: " + q.recommendation));
          evidence(prompt, q.evidence);
        }
        Object.assign(reply, { rows: 3, required: true, id: "interview-answer-" + q.topic });
        const actions = node("div", "", "reply-actions"), label = node("label", "Your answer");
        label.htmlFor = reply.id;
        const hint = node("small", "", "error");
        hint.id = reply.id + "-error";
        reply.setAttribute("aria-describedby", question.id + " " + hint.id);
        let before;
        const use = button("Use suggestion", () => {
          if (before === undefined) {
            before = reply.value;
            reply.value = q.recommendation;
          } else {
            reply.value = before;
            before = undefined;
          }
          check();
          reply.focus();
        });
        use.className = "quiet";
        const check = () => {
          const value = reply.value.trim();
          const tooLong = new TextEncoder().encode(value).length > 2400;
          hint.textContent = tooLong ? "Shorten this answer to continue." :
            reply.value && !value ? "Enter an answer before confirming." : "";
          reply.setCustomValidity(hint.textContent);
          use.textContent = before === undefined ? "Use suggestion" : "Undo suggestion";
          if (hint.textContent) reply.setAttribute("aria-invalid", "true");
          else reply.removeAttribute("aria-invalid");
          update();
        };
        reply.oninput = () => { before = undefined; check(); };
        actions.append(label);
        if (!direct) actions.append(use);
        answer.append(actions, reply, hint);
        group.append(prompt, answer);
        replies.push({ topic: q.topic, reply });
        form.append(group);
      }
      const footer = node("div", "", "interview-confirm");
      footer.append(count, node("button", direct ? "Save my answers" : "Confirm this round"));
      form.append(footer);
      update();
      form.onsubmit = event => {
        event.preventDefault();
        const answers = replies.map(({ topic, reply }) => ({ topic, answer: reply.value.trim() }));
        if (direct) saveEdit(path + "/direct-answers", {version:version(), answers}, replies[0].reply,
          "Saving your answers...", {answerTopic:answers[0].topic});
        else submit(answers, replies[0].reply);
      };
      return form;
    }

    if (workbook.pending.length) {
      page.append(answerForm(workbook.pending));
      return;
    }

    if (needsRedraft) {
      const panel = node("section", "", "practice-panel");
      panel.append(node("h4", "Rebuild the handbook from your answers"),
        node("p", "This draft has missing or repeated topics. Write a replacement from your 11 saved answers, or use an approved model. Earlier versions stay available."));
      const prior = node("details");
      prior.append(node("summary", "Previous handbook (read only)"));
      for (const entry of workbook.draft.handbook) {
        prior.append(node("strong", name(entry.topic)), node("p", entry.guidance));
      }
      panel.append(prior);
      page.append(panel);
    } else if (workbook.draft) {
      const draft = workbook.draft;
      const setup = node("details");
      setup.append(node("summary", "Before starting work"),
        node("p", "Review and publish the role. In AI employees, choose an approved model, check app access and have the owner start the employee."),
        node("p", "Shadow is read-only. Supervised changes require approval of the exact action."),
        node("p", "Autonomous work also needs a verified replay for the published role version and model. Draft practice does not qualify an employee for the job."));
      coverage.append(setup);
      if (workbook.teacher_draft_revision) {
        page.append(node("small", "Teacher-written draft · Version " + workbook.teacher_draft_revision +
          " · Practice is checked separately.", "teacher-origin"));
      }
      const duties = node("details", "", "duty-coverage");
      duties.append(node("summary", "Duties and outcome checks (" + draft.role.duties.length + ")"));
      for (const duty of draft.role.duties) {
        const item = node("article");
        const score = readiness.practice.duties.find(d => d.duty === duty.id);
        const { routine, escalation: exceptions } = score;
        const checks = node("ul");
        for (const check of duty.evidence) checks.append(node("li",check));
        item.append(node("strong", duty.description), node("p", "How to check the result"), checks,
          node("p", "Routine examples: " + routine), node("p", "Human decisions: " + exceptions),
          node("strong", score.passed + " of " + (routine + exceptions) + " examples passed"));
        if (!routine || !exceptions) item.append(node("small", !routine
          ? "Missing a routine example."
          : "Missing an example where a person decides."));
        duties.append(item);
      }
      const handbook = node("details", "", "interview-handbook"), tests = practiceCases(workbook, readiness.practice, path), role = node("details");
      let editing = null;
      if (draft.gaps.length) {
        const gaps = node("div", "", "interview-gaps");
        gaps.append(node("strong", "Open questions"));
        for (const gap of draft.gaps) gaps.append(node("p", gap));
        gaps.append(button("Open handbook", () => {
          handbook.open = true;
          (editing || handbook.querySelector("summary")).focus();
        }), node("small", "Edit the guidance and select the question it resolves."));
        page.append(gaps);
      }
      handbook.append(node("summary", "Operating handbook"));
      if (workbook.teacher_draft_revision) {
        handbook.append(node("small", "Started from the 11 saved interview answers in teacher draft " +
          workbook.teacher_draft_revision + "."));
      }
      for (const [index, item] of draft.handbook.entries()) {
        const entry = node("article"), topic = name(item.topic);
        entry.dataset.topic = item.topic;
        const title = node("h4", topic), copy = node("div");
        title.tabIndex = -1;
        copy.append(node("p", item.guidance));
        entry.append(title, copy);
        if (item.evidence.length) evidence(copy, item.evidence);
        if (["authority", "budget", "qualification"].includes(item.topic)) {
          const original = earlier.get(item.topic);
          if (original) {
            const reviewAnswer = button("Review answer", () => editing ? editing.focus() : original());
            reviewAnswer.setAttribute("aria-label", "Review answer for " + topic.toLowerCase());
            entry.append(reviewAnswer);
          } else copy.append(node("small", "Use Review earlier answers to change this decision."));
        } else {
          const edit = button("Edit", () => {
            if (editing) { editing.focus(); return; }
            const form = node("form"), note = node("textarea");
            Object.assign(note, { required: true, maxLength: 3200, rows: 4, value: item.guidance });
            editing = note;
            edit.hidden = true;
            form.append(field("New guidance", note),
              node("small", "Saving removes citations from this entry and clears the exercise result. The worker's adopted handbook stays as it is."));
            const gap = picker([["", "Keep all questions open"], ...draft.gaps.map((g, i) => [String(i), g])]);
            gap.required = false;
            if (draft.gaps.length) form.append(field("Question this edit resolves", gap));
            const save = node("button", "Save guidance");
            const size = node("small");
            size.setAttribute("role", "status");
            save.disabled = true;
            note.oninput = () => {
              const bytes = new TextEncoder().encode(note.value.trim()).length;
              size.textContent = bytes > 3200 ? "Shorten the guidance by " + (bytes - 3200) + " bytes." : "";
              save.disabled = !bytes || note.value.trim() === item.guidance.trim() || bytes > 3200;
            };
            const controls = node("div", "", "guidance-actions");
            controls.append(save, button("Cancel edit", () => {
              editing = null;
              form.remove();
              edit.hidden = false;
              edit.focus();
            }));
            form.append(size, controls);
            form.onsubmit = event => {
              event.preventDefault();
              if (save.disabled || !form.isConnected) return;
              saveEdit(path + "/guidance", { version: version(), entry: index, guidance: note.value.trim(),
                resolve_gap: gap.value ? Number(gap.value) : null }, note, "Saving guidance...", {handbookTopic:item.topic});
            };
            entry.append(form);
            note.focus();
          });
          edit.setAttribute("aria-label", "Edit " + topic.toLowerCase());
          entry.append(edit);
        }
        handbook.append(entry);
      }
      role.append(node("summary", "Proposed role manifest"), node("pre", JSON.stringify(draft.role, null, 2)));
      const pack = node("section", "", "interview-delivery");
      pack.append(node("h4", "Portable role"),
        node("p", "Only the role definition travels with this file. Your interview, handbook and practice cases stay here."),
        role);
      page.append(duties, handbook, tests, pack);
      const reviewed = node("input");
      reviewed.type = "checkbox";
      const check = field("I reviewed the proposed role for private information.", reviewed);
      check.className = "interview-check";
      check.prepend(reviewed);
      const { revision } = current;
      const portable = async () => {
        if (!reviewed.checked || !reviewed.isConnected) return;
        const result = await post(path + "/role", {
          revision, role_digest: readiness.draft_digest, confirm_portable: true
        });
        if (!reviewed.isConnected || current?.id !== id || current.revision !== revision) return;
        if (roleContent(result) !== roleContent(draft.role)) {
          reviewed.checked = false;
          reviewed.onchange();
          throw new Error("The role differs from the version you reviewed. Reopen the interview and check the file.");
        }
        return result;
      };
      const download = button("Download role pack", () => run(async () => {
        const result = await portable();
        if (!result) return;
        const file = new Blob([JSON.stringify(result, null, 2) + "\n"], { type: "application/json" });
        const link = node("a");
        link.href = URL.createObjectURL(file);
        link.download = result.role + ".json";
        link.click();
        setTimeout(() => URL.revokeObjectURL(link.href), 1000);
        return download;
      }, "Checking the role file..."));
      const editor = byId("manifest"), actions = node("div", "", "delivery-actions");
      const controls = () => actions.replaceChildren(download, transfer);
      const unchanged = expected => {
        if (expected !== studio.editorRevision()) {
          throw new Error("The role editor changed. Your latest edits are still there. Review them before replacing the draft.");
        }
      };
      const openEditor = expected => run(async () => {
        controls();
        unchanged(expected);
        const [result, data] = await Promise.all([portable(), api("/onboarding")]);
        if (!result || !reviewed.isConnected) return;
        // The editor remains usable while the exact role and current access are checked.
        unchanged(expected);
        byId("role-editor").open = true;
        byId("role-definition").open = true;
        byId("role-file").value = "";
        editor.value = JSON.stringify(result, null, 2);
        editor.dispatchEvent(new Event("input"));
        directory(data);
        return editor;
      }, "Checking the reviewed role...");
      const transfer = button("Review in role editor", () => {
        const expected = studio.editorRevision();
        // A partial edit or failed file import may still have text to recover.
        if (!editor.value.trim() && !byId("role-file").files.length) return openEditor(expected);
        const warning = node("p", "Replace the current draft with ");
        warning.id = "interview-replace";
        warning.append(node("bdi", draft.role.title), "? Unsaved edits in the role editor will be lost.");
        const keep = button("Keep draft", () => { controls(); transfer.focus(); });
        const replace = button("Replace draft", () => openEditor(expected));
        for (const action of [keep,replace]) action.setAttribute("aria-describedby", warning.id);
        actions.replaceChildren(warning, keep, replace);
        keep.focus();
      });
      transfer.disabled = download.disabled = true;
      reviewed.onchange = () => {
        controls();
        transfer.disabled = download.disabled = !reviewed.checked;
      };
      controls();
      pack.append(check, actions);
      page.append(handoff.sender(current));
    }

    const model = node("div", "", "interview-action");
    const teacherOption = node("div", "", "teacher-option");
    // Retain the input elements and their validation, never the old model
    // picker or its spending controls. Rebind Back to this render's options.
    const edit = (trigger, backLabel, create) => {
      if (!manual.form) {
        manual.back = button(backLabel);
        manual.form = create(manual.back);
      }
      manual.back.onclick = () => {
        manual.form.replaceWith(model);
        trigger.focus();
      };
      status.textContent = "";
      model.replaceWith(manual.form);
      manual.form.querySelector("input, textarea").focus();
    };
    const write = button("Write the draft myself", () => edit(write, "Back to draft options",
      back => teacherDraftForm(path, back, needsRedraft)));
    const offerDraft = first => {
      if ((workbook.draft && !needsRedraft) || next_topics.length) return;
      if (first) write.className = "";
      teacherOption.append(write, node("small", "Keep all 11 answers. No model request."));
      if (first) model.prepend(teacherOption);
      else model.append(teacherOption);
    };
    const questions = current.direct_questions ?? next_topics.map(topic => ({
      topic, question:"What should this employee know about " + topic + "?"
    }));
    const answerDirectly = button("Answer this round myself", () =>
      edit(answerDirectly, "Back to options", back => {
        const direct = answerForm(questions, true);
        const intro = node("div", "", "interview-direct");
        intro.append(node("small", "Answers guide the draft. They do not grant access or change spending limits."), back);
        direct.prepend(intro);
        return direct;
      }));
    // Every model round resolves saved evidence. A collection selected for
    // research may yield no hits, so selection alone does not require a grant.
    const required = new Set(["role.onboarding"]);
    for (const source of workbook.sources) {
      required.add("knowledge.search");
      required.add("knowledge.collection." + source.collection_id);
      const connection = sourceConnections.get(source.collection_id);
      if (connection) required.add("connection." + connection.replaceAll("-", ""));
    }
    const permits = (p, tag) => p.data.scope === "all_authorized" || p.data.names?.includes(tag);
    const sources = [...required];
    const available = catalog.filter(({ enabled, profile: p }) => enabled && p.max_call_micros != null &&
      (!p.teams.length && !p.seats.length || p.teams.includes(workbook.setup.team_id)) &&
      sources.every(tag => permits(p, tag)));
    let assistance = model;
    if (next_topics.length) {
      model.className = "interview-options";
      const preview = node("section", "", "interview-preview");
      const list = node("ol");
      for (const q of questions) {
        const row = node("li");
        row.append(node("strong", name(q.topic)), node("p", q.question));
        list.append(row);
      }
      const choice = node("div", "", "interview-manual");
      answerDirectly.className = "";
      choice.append(answerDirectly, node("small", "No model request."));
      preview.append(node("h4", "This round"), list, choice);
      assistance = node("section", "", "interview-action");
      assistance.append(node("h4", "AI suggestions"));
      model.append(preview, assistance);
    }
    if (!available.length) {
      const needs = ["role interviews"];
      if (workbook.draft) needs.push("operating handbooks");
      if (workbook.sources.length) needs.push("knowledge searches and the saved sources");
      assistance.append(node("p", "Ask an administrator to approve a model for this team with access to " +
        needs.join(", ") + "."));
      offerDraft(true);
      (workbook.draft ? page.querySelector(".practice-panel") : page).append(model);
      return;
    }
    const practice = new Set(available.filter(m => permits(m.profile, "role.handbook")).map(m => m.id));
    const select = picker(available.map(m => [m.id,
      workbook.draft && !practice.has(m.id) ? "Draft only: " + m.profile.label : m.profile.label]), modelId);
    if (recovering && select.value !== modelId) {
      select.add(new Option("Choose an approved model", "", false, true), 0);
      select.options[0].disabled = true;
    }
    const cost = node("small");
    cost.id = "interview-request-cost";
    cost.setAttribute("role", "status");
    select.setAttribute("aria-describedby", cost.id);
    select.onchange = () => {
      if (!select.value) {
        cost.textContent = "The previous model is no longer available. Choose another approved model and check its cost.";
        return;
      }
      modelId = select.value;
      const p = available.find(m => m.id === modelId).profile;
      cost.textContent = p.max_call_micros === 0 ? "No spending reserved for this request."
        : "Maximum reservation: $" + (p.max_call_micros / 1e6).toFixed(6) + " for this request.";
    };
    select.onchange();
    const operation = next_topics.length ? "recommend" : "draft";
    const prefersCompact = () => ["rejected","inconclusive"].includes(
      available.find(m => m.id === select.value)?.schema_probe);
    const action = node("button", next_topics.length ? "Research and recommend" : workbook.draft ? "Generate another version" : "Draft role and handbook");
    action.type = "button";
    const longer = node("input");
    longer.type = "checkbox";
    const lengthChoice = node("label", "", "interview-check");
    lengthChoice.append(longer, node("span", "Allow a longer reply this time. It may cost more."));
    const lengthNote = node("small", "Longer reply selected for the next " + (next_topics.length ? "question set." : "draft."));
    lengthNote.hidden = true;
    longer.onchange = () => { lengthNote.hidden = !longer.checked; };
    const resetLength = () => { longer.checked = false; lengthNote.hidden = true; };
    select.addEventListener("change", resetLength);
    const requestRound = (options = {}) => {
      if (!select.reportValidity()) return;
      const edited = manual.form && Array.from(manual.form.querySelectorAll("input, textarea")).some(el => el.value);
      const send = () => {
        // Only the saved interview goes to the model, never the local form.
        const length = longer.checked ? {longer_response:true} : {};
        resetLength();
        run(() => post(path + "/round", {
          version: version(), profile: select.value, operation, ...options, ...length
        }), "Checking sources and preparing the next version...", {
          modelRound:operation, draftOptions:options, manual:edited ? manual : undefined
        });
      };
      if (!edited) return send();
      const drafting = operation === "draft";
      const dialog = node("dialog", "", "interview-unsaved");
      const title = node("h3", drafting ? "Replace your unsaved draft?" : "Replace your unsaved answers?");
      title.id = "interview-unsaved-title";
      dialog.setAttribute("aria-labelledby", title.id);
      const description = node("p", "Your edits stay in this tab and won't be sent to the model. A new saved version will replace them.");
      description.id = "interview-unsaved-note";
      const limit = node("small", cost.textContent);
      limit.id = "interview-confirm-price";
      dialog.setAttribute("aria-describedby", description.id + " " + limit.id);
      const actions = node("div", "", "delivery-actions");
      const keep = button("Keep editing", () => finish(() => (drafting ? write : answerDirectly).click()));
      const proceed = button("Request anyway", () => finish(send));
      function finish(action) {
        if (!dialog.open || !dialog.isConnected) return;
        dialog.close();
        dialog.remove();
        action();
      }
      dialog.oncancel = event => {
        event.preventDefault();
        finish(() => {});
      };
      actions.append(keep, proceed);
      dialog.append(title, description, limit, actions);
      model.append(dialog);
      dialog.showModal();
      keep.focus();
    };
    action.onclick = () => requestRound();
    const controls = operation === "recommend" && truncated ? node("div", "", "interview-action") : assistance;
    controls.append(field("Approved model", select), cost);
    if (workbook.draft && !needsRedraft) {
      const reviewed = node("input");
      const test = node("button", workbook.exercise ? "Run practice again" : "Run practice test");
      const access = node("small");
      access.id = "interview-practice-access";
      access.setAttribute("role", "status");
      select.setAttribute("aria-describedby", cost.id + " " + access.id);
      test.setAttribute("aria-describedby", cost.id + " " + access.id);
      test.type = "button";
      test.onclick = () => {
        if (!reviewed.checked || !practice.has(select.value)) return;
        updatePractice();
        run(() => post(path + "/round", {
          version: version(), profile: select.value, operation: "practice", reviewed_digest: readiness.exercise_digest
        }), "Preparing sample results for the reviewed examples...", {modelRound:"practice", focusCase:-1});
      };
      reviewed.type = "checkbox";
      reviewed.setAttribute("aria-describedby", access.id);
      reviewed.onchange = () => { test.disabled = !reviewed.checked || !practice.has(select.value); };
      const updatePractice = () => {
        reviewed.checked = false;
        reviewed.disabled = !practice.has(select.value);
        test.disabled = true;
        access.textContent = !reviewed.disabled
          ? "One model request. No tools run and no messages are sent." +
            (workbook.exercise ? " A new test replaces these results and reviews." : "")
          : practice.size
            ? "This model can draft the role. To run practice, choose a model approved for operating handbooks."
            : "You can generate another draft. For practice, ask an administrator to approve a model for operating handbooks.";
      };
      select.addEventListener("change", updatePractice);
      updatePractice();
      const check = field("I checked the situations, expected results and when to ask a person.", reviewed);
      check.prepend(reviewed);
      check.className = "interview-check";
      model.append(access, check, test);
    }
    const drafting = workbook.draft ? node("details") : assistance;
    if (workbook.draft) {
      drafting.append(node("summary", "Generate a different draft"), node("p",
        "A replacement draft can change your examples and handbook. It clears practice reviews."));
      model.append(drafting);
    }
    if (operation === "recommend") {
      action.className = "secondary";
      action.setAttribute("aria-describedby", cost.id);
      controls.append(lengthNote, action);
      const guided = node("details", "", "question-help");
      guided.open = truncated;
      const guidedOption = node("div");
      const shortOption = node("div");
      const direct = node("input"), directOption = node("label", "", "interview-check");
      direct.type = "checkbox";
      directOption.append(direct, node("span", "Skip extra reasoning for short answers (compatible models only)."));
      select.addEventListener("change", () => { direct.checked = false; });
      shortOption.append(button("Suggest short answers", () => requestRound({
        retry_guidance:direct.checked ? "direct_suggestions" : "short_suggestions"
      })), node("small", "One request. Review each suggestion before saving."), directOption);
      guidedOption.append(button("Use guided questions", () => requestRound({retry_guidance:"interview_schema"})),
        node("small", "One model request in a fixed format."));
      if (truncated) guided.append(node("summary", "Ask the model again"), controls);
      else guided.append(node("summary", "Trouble getting questions?"));
      guided.append(shortOption, guidedOption, lengthChoice);
      drafting.append(guided);
      const showFormat = () => {
        if (prefersCompact()) {
          guided.open = true;
          shortOption.querySelector("small").textContent =
            "Recommended for this model. It did not pass the guided response check.";
        } else {
          shortOption.querySelector("small").textContent = "One request. Review each suggestion before saving.";
        }
      };
      select.addEventListener("change", showFormat);
      showFormat();
    }
    if (operation === "draft") {
      const compact = node("div", "", "interview-action");
      compact.append(node("p", "This model did not pass the guided response check. Keep your answers as the handbook and ask only for duties and examples."),
        button("Draft a compact outline", () => requestRound({ use_interview_handbook:true, retry_guidance:"duty_outline" })));
      const showFormat = () => { compact.hidden = !prefersCompact(); };
      select.addEventListener("change", showFormat);
      showFormat();
      drafting.append(compact);
      draftChoices(drafting, action, requestRound, {
        replacing:workbook.draft, formatHelp, previous:draftOptions, select, longer, lengthChoice, lengthNote
      });
      if (draftOptions && !workbook.draft) action.className = "secondary";
      offerDraft(Boolean(draftOptions));
    }
    if (workbook.draft) {
      drafting.open = needsRedraft || Boolean(draftOptions);
      page.querySelector(".practice-panel").append(model);
    } else page.append(model);
  }

  function draftChoices(container, action, send, {replacing, formatHelp, previous = {}, select, longer, lengthChoice, lengthNote}) {
    const options = node("fieldset", "", "draft-options");
    options.append(node("legend", "Operating handbook"));
    function option(title, description, checked) {
      const label = node("label"), radio = node("input"), copy = node("span");
      Object.assign(radio, {type:"radio", name:"handbook-method", checked});
      copy.append(node("strong", title), node("small", description));
      label.append(radio, copy);
      options.append(label);
      return radio;
    }
    const keep = previous.use_interview_handbook === true;
    const full = option("Draft from the interview", "Turn the answers into working instructions.", !keep);
    const short = option("Keep my exact answers", "Use all 11 saved answers and their sources.", keep);
    const change = node("small", "Open questions carry over. Edits made only in the previous handbook won’t be copied.");
    const help = node("details", "", "draft-help");
    help.open = formatHelp || Boolean(previous.retry_guidance);
    const check = node("input"), caption = node("span"), label = node("label", "", "interview-check");
    const outline = node("input"), outlineLabel = node("label", "", "interview-check");
    outline.type = "checkbox";
    outline.checked = keep && ["duty_outline", "direct_duty_outline"].includes(previous.retry_guidance);
    outlineLabel.append(outline, node("span", "Draft just the duties. Include one check and two examples per duty, without tools."));
    const direct = node("input"), directLabel = node("label", "", "interview-check");
    direct.type = "checkbox";
    direct.checked = keep && previous.retry_guidance === "direct_duty_outline";
    directLabel.append(direct, node("span", "Ask for a direct answer without extra reasoning (compatible models only)."));
    check.type = "checkbox";
    check.checked = !outline.checked && Boolean(previous.retry_guidance);
    label.append(check, caption);
    help.append(node("summary", help.open && !formatHelp ? "Draft options" : "Trouble with the draft format?"),
      outlineLabel, directLabel, label, lengthChoice);
    const footer = node("div", "", "draft-submit");
    const summary = node("small");
    summary.setAttribute("role", "status");
    footer.append(summary, action);
    const update = () => {
      change.hidden = !short.checked || !replacing;
      outlineLabel.hidden = !short.checked;
      directLabel.hidden = !outline.checked;
      if (!outline.checked) direct.checked = false;
      label.hidden = outline.checked;
      summary.textContent = direct.checked ?
        "One request, up to " + (longer.checked ? "4,096" : "2,048") + " output tokens and 90 seconds. You review the draft." :
        "One model request. You review the draft before publishing.";
      caption.textContent = short.checked ? "Use a guided format without tools (compatible models only)" :
        "Include a checklist of required fields and examples";
      action.textContent = outline.checked ? "Draft duties" : short.checked ? "Create shorter draft" :
        replacing ? "Generate another version" : "Draft role and handbook";
    };
    full.onchange = short.onchange = () => { check.checked = outline.checked = false; update(); };
    outline.onchange = () => { check.checked = false; update(); };
    direct.onchange = update;
    longer.addEventListener("change", update);
    select.addEventListener("change", () => { direct.checked = false; update(); });
    action.onclick = () => send(outline.checked
      ? {use_interview_handbook:true, retry_guidance:direct.checked ? "direct_duty_outline" : "duty_outline"}
      : short.checked
      ? {use_interview_handbook:true, ...(check.checked ? {retry_guidance:"short_draft_schema"} : {})}
      : check.checked ? {retry_guidance:"format_checklist"} : {});
    update();
    container.append(options, change, help, lengthNote, footer);
  }

  return { connect, clear, startWith };
}
