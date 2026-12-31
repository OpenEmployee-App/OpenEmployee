import { labelInterviews, labelRoster } from "./employee-labels.js";

const sections = ["responsibility", "procedure", "term", "contact", "system", "exception", "method", "decision", "gap"];
const money = n => "$" + (n / 1e6).toFixed(6);
const caption = s => s.charAt(0).toUpperCase() + s.slice(1).replaceAll("_", " ");

export function handbookDesk({ api, byId, node }) {
  const root = byId("handbooks"), panel = byId("book-panel"), status = byId("book-status");
  let generation = 0, selected = "", busy = false;
  root.insertBefore(status, panel);
  status.tabIndex = -1;
  const button = (text, onClick) => {
    const b = node("button", text, "secondary");
    b.type = "button";
    b.onclick = onClick;
    return b;
  };
  const field = (text, el) => {
    const label = node("label", text, el.type === "checkbox" ? "book-check" : "");
    if (el.type === "checkbox") label.prepend(el);
    else label.append(el);
    return label;
  };
  const choose = (choices, current) => {
    const select = node("select");
    for (const [id, text] of choices) select.add(new Option(text, id));
    if (current != null) select.value = current;
    select.required = true;
    return select;
  };
  const input = (props = {}) => Object.assign(node("input"), props);
  const put = (path, body) => api(path, { method: "PUT", body: JSON.stringify(body) });
  const details = text => {
    const el = node("details");
    el.append(node("summary", text));
    return el;
  };

  // Compare the live forms only. Do not retain edits across accounts or employees.
  const original = new WeakMap();
  const values = form => JSON.stringify(Array.from(form.querySelectorAll("input,textarea,select"),
    field => field.type === "checkbox" ? field.checked : field.value));
  const watch = form => original.set(form, values(form));
  function leave(proceed, trigger) {
    const dirty = Array.from(panel.querySelectorAll("form")).some(form =>
      original.has(form) && original.get(form) !== values(form));
    if (!dirty) return proceed();
    const ticket = generation;
    const box = node("dialog", "", "book-discard");
    const heading = node("h3", "Discard unsaved changes?");
    heading.id = "book-discard-title";
    box.setAttribute("aria-labelledby", heading.id);
    const subject = panel.querySelector(".book-row select").selectedOptions[0].textContent;
    const detail = node("p", "Handbook and study settings for ");
    detail.append(node("bdi", subject));
    detail.id = "book-discard-subject";
    box.setAttribute("aria-describedby", detail.id);
    const actions = node("div", "", "book-row");
    const keep = button("Keep editing", () => finish(false));
    const discard = button("Discard changes", () => finish(true));
    actions.append(keep, discard);
    box.append(heading, detail, actions);
    panel.append(box);
    // Native close events are queued. Finish before the next keystroke can
    // move focus or start editing a different employee.
    function finish(confirmed) {
      if (!box.open) return;
      box.close();
      box.remove();
      if (ticket !== generation || !root.open) return;
      trigger.focus();
      if (confirmed) proceed();
    }
    box.oncancel = event => {
      event.preventDefault();
      finish(false);
    };
    box.showModal();
    keep.focus();
    if (detail.scrollHeight > detail.clientHeight) detail.tabIndex = 0;
  }
  const summary = root.querySelector("summary");
  summary.addEventListener("click", event => {
    if (!root.open || busy) return;
    event.preventDefault();
    leave(() => { root.open = false; }, summary);
  });

  function reset() {
    generation++;
    busy = panel.inert = false;
    panel.replaceChildren();
    status.textContent = "";
  }
  function clear() {
    selected = "";
    root.hidden = true;
    root.open = false;
    reset();
  }
  function connect(data) {
    root.hidden = !data.seats.length;
    root.ontoggle = () => { if (root.open) reload(); else reset(); };
  }

  async function checkInterview(path, source) {
    const query = new URLSearchParams({ session:source.id, revision:source.revision });
    const result = await api(path + "/handbook/adoption?" + query);
    if (path !== "/seats/" + result.seat || result.session !== source.id || result.revision !== source.revision) {
      throw new Error("The interview changed. Refresh the handbook.");
    }
    return result;
  }

  async function reload(change, message = "", adoption = null) {
    if (busy || !root.open) return;
    const ticket = ++generation;
    const follow = panel.contains(document.activeElement);
    busy = true;
    status.classList.remove("error");
    status.textContent = change ? "Applying changes..." : adoption ? "Checking current handbook..." : "Checking source access...";
    if (follow) status.focus();
    panel.inert = true;
    // A control is bound to the seat that rendered it. Never leave the
    // previous seat's editor underneath the next employee's name.
    if (!change) panel.replaceChildren();
    try {
      const result = change ? await change() : null;
      if (ticket !== generation) return;
      const catalog = await api("/onboarding");
      if (ticket !== generation) return;
      if (!catalog.seats.length) return clear();
      const seat = selected ? catalog.seats.find(s => s.id === selected) : catalog.seats[0];
      // Put the distinguishing reference first so it survives a narrow picker.
      const labels = labelRoster(catalog.seats.map(({id, name}) => ({id, name})));
      const options = labels.map(s => [s.id, s.label || s.name]);
      if (!seat) options.unshift(["", "Choose an employee"]);
      const picker = choose(options, seat?.id || "");
      picker.onchange = () => {
        const next = picker.value;
        picker.value = seat?.id || "";
        if (!next || busy || next === selected) return;
        leave(() => { selected = next; reload(); }, picker);
      };
      const header = node("div", "", "book-row");
      header.append(field("AI employee", picker), button("Refresh", event => leave(() => reload(), event.currentTarget)));
      if (!seat) {
        panel.replaceChildren(header);
        status.textContent = "This handbook is no longer available. Choose another employee.";
        status.classList.add("error");
        return;
      }
      selected = seat.id;
      const path = "/seats/" + seat.id;
      const [book, statusView] = await Promise.all([api(path + "/handbook"), api(path + "/study")]);
      if (ticket !== generation) return;
      if (adoption && !change) {
        const reviewed = await checkInterview(path, adoption);
        if (ticket !== generation) return;
        if (reviewed.status === "in_use" && reviewed.handbook_revision === book.revision) {
          message = "Handbook v" + book.revision + " uses the reviewed interview.";
        } else {
          message = "The save could not be confirmed. Review the current handbook before making changes.";
          status.classList.add("error");
        }
      }
      const identity = details("Employee ID for source access");
      identity.append(node("code", seat.principal_id));
      panel.replaceChildren(header);
      const apply = (action, confirm = false) => reload(() => put(path + "/handbook", {
        expected_revision: book.revision, change: action, confirm_responsibilities: confirm
      }), "Handbook saved.");
      const conflict = result?.handbookConflict;
      renderBook(book, seat, catalog, apply, path, conflict?.seat === selected ? conflict : null);
      renderStudy(statusView, catalog, book, apply, path);
      panel.append(identity);
      if (conflict) {
        status.textContent = "Correction not saved. " + conflict.reason + " Review the current edition before trying again.";
        status.classList.add("error");
      } else status.textContent = typeof message === "function" ? message(result) : message;
    } catch (error) {
      if (ticket !== generation) return;
      if (adoption && (!error.status || error.status >= 500 || error.status === 408)) {
        // A lost write or follow-up read leaves no submit control. This
        // retry can only read, and only for the seat being reviewed.
        const retry = button("Check current handbook", () => {
          if (ticket === generation && selected === adoption.seat) reload(null, "", adoption);
        });
        panel.replaceChildren(retry);
        status.textContent = "Could not confirm the save. Check the current handbook before trying again.";
        status.classList.add("error");
        return;
      }
      if (adoption || !change || [401, 403, 404, 409].includes(error.status)) {
        panel.replaceChildren(button("Reload handbook", () => reload()));
      }
      status.textContent = error.message;
      status.classList.add("error");
    } finally {
      if (ticket === generation) {
        busy = panel.inert = false;
        if (document.activeElement === status) {
          const correction = status.classList.contains("error") && panel.querySelector(".book-correction textarea");
          (correction || panel.querySelector("select,button"))?.focus();
        }
      }
    }
  }

  function displayEntries(parent, book, path = null, conflict = null) {
    const references = new Map(book.references.map(ref => [ref.citation_id, ref]));
    if (book.started_from_teacher_draft) {
      parent.append(node("small", "This handbook began with a teacher-written draft."));
    }
    if (book.correction) {
      const { reviewed_revision, previous_revision } = book.correction;
      parent.append(node("small", "Guidance corrected after review of v" + reviewed_revision +
        (previous_revision === reviewed_revision ? "." : ". Other edits through v" + previous_revision + " were retained.")));
    }
    for (const [index, entry] of book.entries.entries()) {
      const line = node("article");
      line.append(node("small", caption(entry.section)), node("strong", entry.title), node("p", entry.guidance));
      for (const id of book.procedure_links?.[index] || []) {
        const ref = references.get(id);
        if (!ref) continue;
        const source = details("Procedure: " + ref.title + " / " + ref.locator);
        const body = node("div");
        source.append(body);
        let read = 0;
        source.ontoggle = async () => {
          const ticket = generation, request = ++read;
          body.replaceChildren();
          if (!source.open) return;
          const current = () => ticket === generation && request === read && source.isConnected && source.open;
          try {
            const passage = await api("/knowledge/citations/" + encodeURIComponent(id));
            if (current()) body.append(node("small", "Source revision " + passage.source_revision), node("blockquote", passage.excerpt));
          } catch {
            if (current()) body.append(node("p", "Procedure unavailable. Refresh the handbook to recheck access."));
          }
        };
        line.append(source);
      }
      parent.append(line);
      const id = book.guidance_edit?.entry_ids[index];
      if (!path || !book.matches_role || book.term_refresh_pending || !id) continue;
      const start = button("Correct guidance", () => edit());
      start.setAttribute("aria-label", "Correct guidance for entry " + (index + 1) + ": " + entry.title);
      line.append(start);
      if (conflict?.entry_id === id) edit(conflict);

      function edit(previous) {
        const existing = panel.querySelector(".book-correction textarea");
        if (existing) {
          status.textContent = "Save or cancel the open correction first.";
          existing.focus();
          return;
        }
        const form = node("form", "", "book-correction");
        const note = Object.assign(node("textarea"), { rows: 4, maxLength: 3200, required: true, value: entry.guidance });
        const submit = node("button", "Save this correction");
        const validate = () => {
          submit.disabled = !note.value.trim() || note.value.trim() === entry.guidance;
          note.setCustomValidity(new TextEncoder().encode(note.value.trim()).length > 3200
            ? "Guidance must fit in 3,200 UTF-8 bytes." : "");
        };
        note.oninput = validate;
        validate();
        form.append(node("p", "Only this entry changes. A save can keep your changes to other entries in another tab. Existing source restrictions remain in effect."));
        if (book.procedure_links?.[index]?.length) {
          form.append(node("p", "This correction removes the procedure link from this entry."));
        }
        if (previous) {
          form.append(node("strong", "Your unsaved correction from v" + previous.version),
            node("blockquote", previous.guidance),
            button("Use my draft for review", () => {
              note.value = previous.guidance;
              validate();
              note.focus();
            }));
        }
        const actions = node("div", "", "book-row");
        actions.append(submit, button("Cancel correction", () => {
          form.remove();
          start.hidden = false;
          start.focus();
        }));
        form.append(field("Revised guidance", note), actions);
        watch(form);
        form.onsubmit = event => {
          event.preventDefault();
          if (submit.disabled || !form.isConnected || !note.reportValidity()) return;
          const seat = selected;
          const body = { expected_revision: book.revision, review: book.guidance_edit.review,
            entry_id: id, guidance: note.value.trim() };
          reload(async () => {
            try {
              return await api(path + "/handbook", { method: "PATCH", body: JSON.stringify(body) });
            } catch (error) {
              if (error.status !== 409) throw error;
              // Show a conflict draft only after a fresh, authorized read of
              // the same seat and entry. Never retry a save automatically.
              return { handbookConflict: { seat, entry_id: id, version: book.revision,
                guidance: body.guidance, reason: error.message } };
            }
          }, result => "Correction saved as v" + result.revision +
            (result.rebased ? ". Your other edits through v" + result.correction.previous_revision + " were retained." : "."));
        };
        start.hidden = true;
        line.append(form);
        note.focus();
      }
    }
  }

  function renderBook(book, seat, catalog, apply, path, conflict) {
    const version = book.revision;
    panel.append(node("h3", version ? "Operating handbook / v" + version : "Start an operating handbook"));
    if (book.term_refresh_pending) panel.append(node("p",
      "A term refresh is authorized. A matching edit can publish a one-time update. To use a recurring rule, go to Knowledge > Review corrections. Other handbook edits cancel the rule.",
      "notice"));
    if (!book.available) panel.append(node("p", "One or more original sources are no longer available. The handbook text is restricted."));
    else {
      if (!book.matches_role) panel.append(node("p", "This edition belongs to an earlier role. Adopt an updated interview or clear this edition."));
      for (const source of book.references) panel.append(node("p", source.title + " / " + source.locator + " / " + source.revision, "badge"));
      displayEntries(panel, book, path, conflict);
    }
    const changedDuties = entries => entries.some(e => e.section === "responsibility" && !book.entries?.some(v =>
      v.section === e.section && v.title === e.title && v.guidance === e.guidance));
    const confirmDuties = box => field("I confirm the new responsibilities. This does not grant any additional permissions.", box);
    if (book.available && book.matches_role) {
      const edit = details(version ? "Edit local entries" : "Write the first entry");
      const form = node("form"), rows = node("div", "", "book-changes");
      const duties = input({ type: "checkbox" }), confirmation = confirmDuties(duties);
      const entries = () => Array.from(rows.children, row => ({
        section: row.querySelector("select").value, title: row.querySelector("input").value.trim(), guidance: row.querySelector("textarea").value.trim()
      }));
      const recheck = () => {
        duties.checked = false;
        confirmation.hidden = !changedDuties(entries());
      };
      rows.oninput = recheck;
      const add = (entry = { section: "procedure", title: "", guidance: "" }) => {
        if (rows.children.length >= 64) return;
        const row = node("fieldset");
        const type = choose(sections.map(s => [s, caption(s)]), entry.section);
        const title = input({ required: true, value: entry.title, maxLength: 180 });
        const note = Object.assign(node("textarea"), { required: true, value: entry.guidance, rows: 3, maxLength: 3200 });
        row.append(field("Section", type), field("Heading", title), field("Guidance", note), button("Remove entry", () => {
          row.remove();
          recheck();
        }));
        rows.append(row);
      };
      for (const entry of book.entries) add(entry);
      if (!book.entries.length) add();
      recheck();
      const citations = input({ placeholder: "Citation IDs, comma separated" }), sources = details("Additional source citations");
      sources.append(field("Citation IDs", citations), node("small", "Editing keeps the current source restrictions."));
      form.append(rows, button("Add entry", () => { add(); recheck(); }), sources, confirmation, node("button", "Save handbook"));
      watch(form);
      form.onsubmit = event => {
        event.preventDefault();
        const next = entries();
        if (changedDuties(next) && !duties.checked) {
          confirmation.hidden = false;
          status.textContent = "Confirm the new responsibilities before saving."; duties.focus(); return;
        }
        apply({ kind: "edit", entries: next, citations: citations.value.split(",").map(s => s.trim()).filter(Boolean) }, duties.checked);
      };
      edit.append(form);
      panel.append(edit);
    }
    const sessions = labelInterviews(catalog.items).filter(s => s.team_id === seat.team_id);
    if (sessions.length) reviewInterview(book, seat, path, sessions, catalog.collections);
    if (version > 1) {
      const history = details("Earlier versions");
      const prior = input({ type: "number", min: 1, max: version - 1, value: version - 1, step: 1 });
      const preview = node("div");
      let read = 0;
      const invalidate = () => { ++read; preview.replaceChildren(); };
      const show = button("Read earlier version", async () => {
        const before = prior.valueAsNumber;
        invalidate();
        if (!prior.reportValidity()) return;
        const ticket = generation, request = read;
        const current = () => ticket === generation && read === request &&
          history.isConnected && history.open && prior.valueAsNumber === before;
        preview.append(node("p", "Loading version " + before + "..."));
        try {
          const old = await api(path + "/handbook?revision=" + before);
          if (!current()) return;
          preview.replaceChildren();
          if (!old.available) { preview.append(node("p", "The sources are restricted.")); return; }
          displayEntries(preview, old);
          if (old.matches_role) {
            const duties = input({ type: "checkbox" }), changed = changedDuties(old.entries);
            if (changed) preview.append(confirmDuties(duties));
            preview.append(button("Restore v" + before, () => {
              if (changed && !duties.checked) { duties.focus(); status.textContent = "Confirm the restored responsibilities first."; return; }
              apply({ kind: "restore", revision: before }, duties.checked);
            }));
          }
        } catch (error) {
          if (!current()) return;
          if ([401, 403, 404].includes(error.status)) {
            reset();
            status.textContent = "This handbook is no longer available.";
            status.classList.add("error");
            const retry = button("Reload handbook", () => reload());
            panel.append(retry);
            retry.focus();
          } else preview.replaceChildren(node("p", error.message));
        }
      });
      prior.oninput = invalidate;
      history.ontoggle = () => { if (!history.open) invalidate(); };
      history.append(field("Version", prior), show, preview);
      panel.append(history);
    }
    if (version) {
      const clear = details("Clear current guidance");
      clear.append(node("p", "Save an empty edition. Prior versions are retained."), button("Save empty edition", () => apply({ kind: "clear" })));
      panel.append(clear);
    }
  }

  function reviewInterview(book, seat, path, sessions, collections) {
    const adopt = details("Adopt a reviewed interview");
    const picker = choose([["", "Choose an interview"], ...sessions.map(s => [
      s.id, (s.reference ? s.reference + " · " : "") + "v" + s.revision + " · " + s.title
    ])]);
    const preview = node("div", "", "book-preview");
    const review = button("Preview handbook", load);
    const row = node("div", "", "book-row");
    const title = Object.assign(node("p"), {tabIndex:-1});
    title.setAttribute("role", "status");
    row.append(field("Interview", picker), review);
    adopt.append(row, title, preview);
    panel.append(adopt);
    let read = 0;
    function invalidate() {
      read++;
      title.textContent = "";
      preview.replaceChildren();
      review.disabled = !picker.value;
    }
    invalidate();
    picker.onchange = invalidate;
    adopt.ontoggle = () => { if (!adopt.open) invalidate(); };

    async function load() {
      const source = sessions.find(s => s.id === picker.value);
      if (!source) return;
      invalidate();
      const ticket = generation, request = read;
      const current = () => ticket === generation && request === read && root.open && adopt.isConnected &&
        adopt.open && selected === seat.id && picker.value === source.id;
      title.textContent = "Checking role and source access...";
      try {
        const view = await checkInterview(path, source);
        if (!current()) return;
        if (view.handbook_revision !== book.revision) {
          title.textContent = "The handbook changed. Refresh to review the current version.";
        } else if (view.status === "ready") {
          title.textContent = book.revision
            ? "This replaces handbook v" + book.revision + ". Earlier versions stay available."
            : "This will be the first handbook.";
          const employee = panel.querySelector(".book-row select").selectedOptions[0].textContent;
          const summary = node("strong", "Proposed guidance for ");
          summary.append(node("bdi", employee));
          const lines = node("dl");
          for (const entry of view.entries) lines.append(node("dt", entry.title), node("dd", entry.guidance));
          const duties = input({ type:"checkbox" });
          const save = button("Adopt this handbook", () => {
            if (!current() || !duties.checked || !save.isConnected) return;
            leave(() => {
              if (!current()) return;
              reload(() => put(path + "/handbook", {
                expected_revision:book.revision, confirm_responsibilities:true,
                change:{ kind:"adopt", session:source.id, revision:source.revision }
              }), "Handbook saved.", { id:source.id, revision:source.revision, seat:seat.id });
            }, save);
          });
          save.className = "";
          save.disabled = true;
          duties.onchange = () => { save.disabled = !duties.checked; };
          const coverage = view.source_count ? view.source_count + (view.source_count === 1
            ? " source passage checked" : " source passages checked") : "No linked sources";
          preview.append(summary, node("small", coverage), lines,
            field("I confirm these responsibilities. Access stays the same.", duties), save);
        } else if (view.status === "missing_access") {
          title.textContent = "The employee needs access to the source material. Ask a source owner to check:";
          const names = labelRoster(collections.map(c => ({id:c.id, name:c.label})));
          const list = node("ul");
          for (const id of view.missing_collections) {
            const entry = names.find(c => c.id === id);
            list.append(node("li", entry?.label || entry?.name || "Source collection"));
          }
          preview.append(list);
        } else {
          title.textContent = ({
            different_role:"This interview is for a different role version. Choose a matching interview or update the employee’s role first.",
            unfinished:"Finish this interview and draft a handbook first.",
            busy:"Work is in progress. Preview again at the next safe stopping point.",
            in_use:"The current handbook already uses this interview."
          })[view.status] || "Refresh to check the interview again.";
        }
      } catch (error) {
        if (!current()) return;
        if ([401, 403, 404, 409].includes(error.status)) {
          reset();
          status.textContent = error.status === 409 && error.code === "conflict" ? error.message
            : "The interview, handbook or source access changed. Reload before continuing.";
          status.classList.add("error");
          const retry = button("Reload handbook", () => reload());
          panel.append(retry);
          retry.focus();
          return;
        }
        title.textContent = "Could not load the preview. Check your connection and try again.";
      }
      if (document.activeElement === review) title.focus();
    }
  }

  function renderStudy(state, catalog, book, apply, path) {
    const policy = state.policy ?? { enabled: false, interval_minutes: 60, daily_searches: 4, daily_ceiling: 0, topics: [] };
    panel.append(node("h3", "Background study"), node("p", (policy.enabled ? "Enabled" : "Off") + " / " +
      state.searches + " searches / " + money(state.reserved) + " reserved today (UTC)"));
    if (state.matches_role === false) panel.append(node("p", "Review the settings after a role change to resume study."));
    const configure = details("Study settings"), form = node("form");
    const enabled = input({ type: "checkbox", checked: policy.enabled });
    const minutes = input({ type: "number", min: 5, max: 10080, required: true, value: policy.interval_minutes });
    const searches = input({ type: "number", min: 1, max: 96, required: true, value: policy.daily_searches });
    const ceiling = input({ type: "number", min: 0, max: 1000000, required: true, value: policy.daily_ceiling / 1e6, step: .000001 });
    const topics = node("div", "", "book-changes");
    const choices = catalog.collections.filter(item => !item.paused).map(item => [item.id, item.label]);
    const add = (topic = {}) => {
      if (topics.children.length >= 16) return;
      const row = node("fieldset");
      const source = choose(choices, topic.collection_id);
      const query = input({ type: "text", maxLength: 256, value: topic.query || "" });
      source.required = false;
      row.append(field("Collection", source), field("Research topic", query), button("Remove topic", () => row.remove()));
      topics.append(row);
    };
    for (const topic of policy.topics) add(topic);
    if (!policy.topics.length && choices.length) add();
    form.append(field("Enable idle study", enabled),
      node("p", "The worker reads using its own access. Assigned work takes priority. Spending is part of the regular worker budget."),
      field("Minutes between searches", minutes), field("Maximum daily searches", searches), field("Daily study limit (USD)", ceiling), topics);
    if (choices.length) form.append(button("Add topic", () => add()));
    else form.append(node("p", "Connect a collection and grant the worker read access to begin."));
    form.append(node("button", "Save study settings"));
    watch(form);
    form.onsubmit = event => {
      event.preventDefault();
      const selected = Array.from(topics.children, row => ({
        collection_id: row.querySelector("select").value, query: row.querySelector("input").value.trim()
      })).filter(t => t.collection_id && t.query);
      if (enabled.checked && (!selected.length || selected.length !== topics.children.length)) {
        status.textContent = "Choose an accessible collection and fill in each topic.";
        return;
      }
      reload(() => put(path + "/study", { expected_revision: state.revision, policy: {
        enabled: enabled.checked, topics: selected, daily_searches: searches.valueAsNumber,
        interval_minutes: minutes.valueAsNumber, daily_ceiling: Math.round(ceiling.valueAsNumber * 1e6)
      } }), "Study settings saved.");
    };
    configure.append(form);
    panel.append(configure);
    const history = details("Recent study (" + state.history.length + ")");
    for (const item of state.history) {
      if (!item.proposal) {
        history.append(node("p", new Date(item.started_at).toLocaleString() + " / " + caption(item.state)));
        continue;
      }
      const row = node("article"), entry = item.proposal;
      row.append(node("small", "Suggested " + entry.section), node("strong", entry.title), node("p", entry.guidance));
      for (const ref of item.references) row.append(node("p", ref.title + " / " + ref.locator + " / " + ref.revision, "badge"));
      if (book.available && item.handbook_revision === book.revision) {
        const duty = input({ type: "checkbox" });
        if (entry.section === "responsibility") row.append(field("Confirm this new ongoing responsibility", duty));
        row.append(button("Add to handbook", () => {
          if (entry.section === "responsibility" && !duty.checked) { duty.focus(); return; }
          apply({ kind: "accept_study", study: item.id }, duty.checked);
        }));
      } else row.append(node("p", "This proposal no longer matches the current handbook."));
      row.append(button("Dismiss", () => reload(() => api(path + "/study/" + item.id + "/dismiss", { method: "POST" }), "Proposal dismissed.")));
      panel.append(row);
    }
    if (state.history.some(row => !row.proposal)) panel.append(history);
  }
  return { clear, connect };
}
