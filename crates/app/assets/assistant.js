import { icon } from "./workspace.js";

export function personalAssistant({ api, node, root, button, field, option, collections, models, teams, active, back, task }) {
  const base = "/assistant";
  const post = (path, data) => api(base + path, { method: "POST", body: JSON.stringify(data) });
  const grid = node("div", "", "knowledge-grid assistant-grid");
  const body = node("section", "", "knowledge-page assistant-page");
  const side = node("aside", "", "assistant-list");
  const heading = node("div", "", "assistant-head");
  const status = node("div", "", "assistant-status");
  status.id = "assistant-status";
  status.tabIndex = -1;
  status.setAttribute("role", "status");
  const action = (label, fn, symbol, style = "secondary") => {
    const b = button(label, fn, style);
    if (symbol) b.prepend(icon(symbol));
    return b;
  };
  const privacy = node("span", "Only you", "assistant-private");
  privacy.prepend(icon("sessions"));
  heading.append(node("h1", "Personal assistant"), privacy, button("Back to knowledge", back));
  grid.append(body, side);
  root.replaceChildren(heading, status, grid);
  let current, busy = false, target, expiryTimer;
  const cleanup = new MutationObserver(() => {
    if (!grid.isConnected) {
      clearTimeout(expiryTimer);
      cleanup.disconnect();
    }
  });
  cleanup.observe(root, { childList: true });
  function stillCurrent(thread) {
    clearTimeout(expiryTimer);
    const remaining = Date.parse(thread.expires_at) - Date.now();
    if (!(remaining > 0)) {
      unavailable({ status: 404 });
      return false;
    }
    // A 30-day lifetime exceeds a single browser timer's range.
    const { id, expires_at } = thread;
    expiryTimer = setTimeout(() => {
      if (active() && current === id && !stillCurrent({ id, expires_at }) && !busy) focus(target);
    }, Math.min(remaining, 2_000_000_000));
    return true;
  }
  const focus = el => {
    if (!el || !active()) return;
    el.focus({ preventScroll: true });
    el.scrollIntoView({ block: "nearest" });
  };
  function notice(text, ...actions) {
    status.replaceChildren(node("span", text), ...actions);
    target = status;
  }
  function form(css, label, submit) {
    const el = node("form", "", css);
    el.onsubmit = event => {
      event.preventDefault();
      run(submit, label);
    };
    return el;
  }
  const consent = () => Object.assign(node("input"), { type: "checkbox", required: true, autocomplete: "off" });
  const agree = (control, copy) => {
    const label = node("label", "", "assistant-consent");
    label.append(control, node("span", copy));
    return label;
  };
  function limit(control, bytes) {
    control.required = true;
    control.maxLength = bytes;
    control.autocomplete = "off";
    control.addEventListener("input", () => {
      const value = control.value.trim();
      control.setCustomValidity(!value ? "Enter some text." : new TextEncoder().encode(value).length > bytes
        ? "Shorten this text before sending." : "");
    });
    return control;
  }
  async function run(work, label = "Checking access...") {
    if (busy || !active()) return;
    busy = grid.inert = true;
    target = null;
    grid.setAttribute("aria-busy", "true");
    status.textContent = label;
    focus(status);
    try {
      await work();
      if (active() && status.textContent === label) status.replaceChildren();
    } catch (error) {
      if (!active()) return;
      unavailable(error);
    } finally {
      busy = grid.inert = false;
      grid.removeAttribute("aria-busy");
      focus(target);
    }
  }
  function remove(id) {
    const panel = node("details", "", "assistant-forget");
    panel.append(node("summary", "Forget conversation"),
      node("p", "Deletes the private conversation. Shared tasks and usage records remain."),
      button("Delete conversation", () => run(async () => {
        await api(base + "/" + id, { method: "DELETE" });
        if (active()) await index();
        if (active()) notice("Conversation deleted.");
      }, "Deleting conversation...")));
    return panel;
  }
  function choose(id) {
    clearTimeout(expiryTimer);
    current = id;
    for (const row of side.querySelectorAll("[data-thread]")) row.setAttribute("aria-pressed", String(row.dataset.thread === id));
  }
  function unavailable(error) {
    clearTimeout(expiryTimer);
    const id = current;
    // Do not keep a transcript or unsent request on screen after a denied check.
    body.replaceChildren();
    status.replaceChildren();
    const gone = error.status === 404;
    const denied = [401,403,409,410].includes(error.status);
    const title = node("h2", gone ? "Conversation no longer available" :
      denied ? "Access needs review" : "Could not check the conversation");
    title.tabIndex = -1;
    target = title;
    const reason = gone ? "It may have expired or been deleted. Previously shared tasks stay in Tasks." :
      denied ? "Check your identity and access to the source and model. Private messages are hidden." :
      "Check your connection, then reload the saved conversation. No message will be sent.";
    body.append(title, node("p", reason));
    if (gone) side.querySelector('[data-thread="' + id + '"]')?.remove();
    if ([401,403].includes(error.status)) side.replaceChildren();
    if (!gone) body.append(button("Check access again", () => run(() => id ? load(id) : index())));
    if (id && !gone) body.append(remove(id));
  }
  function entry(row, item) {
    const count = row.revision;
    item.replaceChildren(node("span", new Date(row.created_at).toLocaleString(undefined, {
      month: "short", day: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit",
    })), node("span", count === 0 ? "Empty" : count + (count === 1 ? " reply" : " replies")));
  }
  async function index(selected = "", before = "") {
    const data = await api(base + (before ? "?before=" + before : ""));
    if (!active()) return;
    side.replaceChildren();
    if (!data.configured) {
      body.replaceChildren(node("h2", "Private storage unavailable"),
        node("p", "Ask an administrator to set up private conversation storage."));
      return;
    }
    const history = node("details");
    history.open = !matchMedia("(max-width: 950px)").matches;
    history.append(node("summary", "Conversations"));
    const list = node("div", "", "assistant-threads");
    if (before) list.append(button("Newest", () => run(() => index()), "quiet"));
    for (const row of data.items) {
      const item = button("", () => run(() => load(row.id)));
      item.dataset.thread = row.id;
      item.dataset.date = row.created_at;
      entry(row, item);
      list.append(item);
    }
    if (!data.items.length) list.append(node("p", "Your conversations will appear here."));
    if (data.items.length === 50) list.append(button("Earlier conversations",
      () => run(() => index("", data.items.at(-1).id)), "quiet"));
    history.append(list);
    side.append(action("New conversation", () => {
      status.replaceChildren();
      start();
      focus(target);
    }, "plus"), history);
    if (selected) await load(selected);
    else start();
  }

  function start() {
    choose("");
    const model = node("select"), source = node("select"), allowed = consent();
    target = source;
    model.required = true;
    source.append(option("", "No company sources"));
    for (const c of collections.filter(c => !c.paused && ["published", "synchronized"].includes(c.origin))) {
      source.append(option(c.id, c.label));
    }
    const empty = node("p", "No model is approved for this source. Choose a different source or ask an administrator.", "notice");
    const create = action("Start private conversation", null, "arrow", "");
    function choices() {
      const old = model.value;
      const required = ["assistant.private"];
      if (source.value) required.push("knowledge.search", "knowledge.collection." + source.value);
      model.replaceChildren(option("", "Select an approved model"));
      for (const { id, profile: p } of models) {
        if (p.max_call_micros == null || !(p.data.scope === "all_authorized" || required.every(k => p.data.names?.includes(k)))) continue;
        if (!p.teams?.length && !p.seats?.length) model.append(option(id, p.label));
        for (const team of teams.filter(t => p.teams?.includes(t.id))) model.append(option(id + ":" + team.id, p.label + " / " + team.label));
      }
      model.value = old;
      if (model.selectedIndex < 0) model.selectedIndex = 0;
      allowed.checked = false;
      model.disabled = create.disabled = allowed.disabled = model.options.length === 1;
      empty.hidden = !model.disabled;
    }
    source.onchange = choices;
    model.onchange = () => { allowed.checked = false; };
    choices();
    const editor = form("assistant-setup", "Starting conversation...", async () => {
      const [profile, team] = model.value.split(":");
      const id = crypto.randomUUID();
      const saved = await post("", { id, profile, team, collection: source.value || null, consent: allowed.checked });
      if (active()) await index(saved.id);
    });
    editor.append(field("Knowledge source", source), field("Model", model), empty,
      agree(allowed, "Let this model read my messages, earlier replies and matching passages each time I send a message."), create);
    body.replaceChildren(node("h2", "Start a private conversation"),
      node("p", "Choose a source for cited answers, or leave it blank to draft privately."), editor,
      node("p", "Conversations last 30 days or up to 24 replies. Starting one sends no message.", "assistant-meta"));
  }
  async function read(id) {
    const path = base + "/" + id;
    const [thread, tasks, people] = await Promise.all([api(path), api(path + "/handoffs"), api("/seats")]);
    return { thread, tasks, workers: people.items.filter(p => p.can_assign && !p.disabled) };
  }
  async function load(id) {
    choose(id);
    body.replaceChildren();
    const saved = await read(id);
    if (active()) render(saved);
  }
  function history(thread) {
    const transcript = node("div", "", "assistant-history");
    const labels = { draft: "Draft", answer: "Answer", clarify: "Follow-up", escalate: "Review suggested", insufficient: "Insufficient evidence" };
    for (const { message, reply } of thread.turns) {
      const item = node("article");
      const question = node("p", message, "assistant-question");
      const kind = node("h3", labels[reply.kind]);
      kind.prepend(icon("studio"));
      item.append(question, kind, node("p", reply.text));
      for (const ref of reply.citations || []) {
        const cite = node("div", "", "assistant-citation");
        cite.append(node("blockquote", ref.quote), action("Check source", () => run(async () => {
          const latest = await api(base + "/" + thread.id);
          if (!active() || !stillCurrent(latest)) return;
          if (latest.revision !== thread.revision) {
            await load(thread.id);
            if (active()) notice("The conversation changed. Check the source in the latest reply.");
            return;
          }
          const hit = await api("/knowledge/citations/" + ref.citation);
          if (!active() || !body.contains(cite)) return;
          const label = node("strong", hit.title + " / " + hit.locator);
          label.tabIndex = -1;
          cite.replaceChildren(label, node("small", hit.source_revision), node("blockquote", hit.excerpt));
          target = label;
        }, "Checking source..."), "knowledge", "quiet"));
        item.append(cite);
      }
      transcript.append(item);
    }
    return transcript;
  }
  function showTasks(tasks, id) {
    if (!tasks.length) return;
    const list = node("section", "", "assistant-tasks");
    list.append(node("h3", "Shared tasks"));
    for (const row of tasks) {
      const link = button(row.title, () => task(row.id), "quiet");
      link.append(node("span", row.state.replaceAll("_", " ")));
      list.append(link);
    }
    list.append(action("Refresh tasks", () => run(() => load(id)), "rounds", "quiet"));
    body.append(list);
  }

  async function recover(id, revision, kind, original) {
    // Only read here. A reply may already be metered or an assignment
    // committed. A matching title is not an idempotency receipt.
    body.replaceChildren();
    let saved;
    try {
      saved = await read(id);
    } catch (error) {
      if (!active()) return;
      if (error.status && error.status < 500) throw error;
      const check = () => run(() => recover(id, revision, kind, original));
      const label = kind === "message" ? "Check saved reply" : "Check saved tasks";
      target = node("h2", "Could not check what was saved");
      target.tabIndex = -1;
      body.append(target, node("p", "Reconnect and check again. This will not send another message or task."),
        action(label, check, "rounds", ""));
      return;
    }
    if (!active() || !stillCurrent(saved.thread)) return;
    if (saved.thread.revision !== revision) {
      render(saved);
      notice(kind === "message" ? "Showing the latest saved reply. No message was resent." :
        "The conversation changed. Review the latest reply and shared tasks before assigning work.");
      return;
    }
    if (kind === "assignment" && original) {
      const recipient = saved.workers.find(p => p.id === original.seat);
      const instruction = recipient ? "Check shared tasks below. Retrying the same request cannot create a duplicate." :
        "This AI employee is no longer available for assignments. Check shared tasks before proceeding.";
      body.append(node("h2", "Task confirmation missing"), node("p", instruction));
      if (recipient) {
        body.append(sharedTerms(original, recipient.name),
          button("Retry same request", () => run(() => assign(id, original), "Checking task...")));
      }
      body.append(button("Open conversation", () => run(() => load(id)), "quiet"));
      showTasks(saved.tasks, id);
      notice("We could not confirm the assignment.");
      return;
    }
    const pending = kind === "message" ? "No new reply yet" : "Review the latest reply";
    const instruction = kind === "message" ?
      "Your message may still be processing. Checking again will not send another message." :
      "A reply may still be in progress. Check again before sending a task request.";
    const check = () => run(() => recover(id, revision, kind), "Checking saved replies...");
    body.append(node("h2", pending), node("p", instruction),
      action("Check for reply", check, "rounds", ""), button("Open conversation", () => run(() => load(id)), "quiet"));
    if (kind === "message") body.append(node("p", "Sending a new message may incur another charge.", "assistant-meta"));
    target = body.querySelector("h2");
    target.tabIndex = -1;
  }
  async function assign(id, request) {
    let result;
    try {
      result = await post("/" + id + "/handoffs", request);
    } catch (error) {
      if (!active()) return;
      if (error.status === 409 || !error.status || error.status >= 500) {
        return recover(id, request.expected_revision, "assignment", error.status === 409 ? null : request);
      }
      throw error;
    }
    if (!active()) return;
    await load(id);
    if (active()) notice(result.state === "waiting" ? "Shared for human review." : "Task assigned.",
      button("View task", () => task(result.id), "quiet"));
  }
  function sharedTerms(request, recipient) {
    const terms = node("dl", "", "assistant-terms");
    const line = (label, value) => terms.append(node("dt", label), node("dd", value));
    line("AI employee", recipient);
    line("Handling", request.destination === "worker" ? "Queue for the worker" : "Hold for a human reviewer");
    line("Task", request.title);
    if (request.draft) line("Reviewed draft text", request.draft.correction ?? request.draft.excerpt);
    if (request.outcome) line("Requested outcome", request.outcome);
    if (request.deadline) line("Requested deadline", new Date(request.deadline).toLocaleString(undefined, {
      year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit", timeZoneName: "short"
    }));
    return terms;
  }
  function draftPicker(thread, seat, editor) {
    const reply = thread.turns.at(-1)?.reply;
    if (thread.collection || reply?.kind !== "draft") return;
    const box = node("div", "", "assistant-draft");
    const choose = button("Choose draft text", select, "quiet");
    const valid = text => text && !/\p{Cc}/u.test(text) && new TextEncoder().encode(text).length <= 1000;
    let excerpt, edit;
    function clear() {
      excerpt = edit = null;
      box.replaceChildren(choose);
      choose.disabled = !seat.value;
    }
    function remove() {
      clear();
      focus(choose);
    }
    function select() {
      if (busy || !active() || !stillCurrent(thread)) return;
      const source = Object.assign(node("textarea"), {value:reply.text, rows:4, dir:"auto",
        autocomplete:"off", spellcheck:false, inputMode:"none"});
      // Chromium ignores caret movement in a native readonly textarea.
      // Keep native keyboard selection and reject edits, including IME input.
      const original = source.value;
      source.setAttribute("aria-readonly","true");
      source.onbeforeinput = event => event.preventDefault();
      source.oninput = () => { source.value = original; };
      const hint = node("small", "Select a passage on one line. You can edit it before sharing.");
      hint.id = "assistant-selection-hint";
      hint.setAttribute("role", "status");
      source.setAttribute("aria-describedby", hint.id);
      const selected = () => original.slice(source.selectionStart, source.selectionEnd).trim();
      const use = button("Use selected text", () => {
        const text = selected();
        if (!valid(text) || !active() || !stillCurrent(thread)) return;
        excerpt = text;
        edit = Object.assign(node("textarea"), {required:true, value:text, rows:3, dir:"auto", autocomplete:"off"});
        edit.oninput = () => edit.setCustomValidity(valid(edit.value.trim()) ? "" : "Use one line of up to 1,000 bytes.");
        const help = node("small", "Edit the excerpt here. Only this version will be shared.");
        help.id = "assistant-excerpt-hint";
        edit.setAttribute("aria-describedby", help.id);
        box.replaceChildren(field("Draft excerpt", edit), help, button("Remove excerpt", remove, "quiet"));
        focus(edit);
      });
      use.disabled = true;
      source.onselect = source.onselectionchange = () => {
        const text = selected();
        use.disabled = !valid(text);
        hint.textContent = text && use.disabled ? "Select one line of up to 1,000 bytes." :
          "Select a passage on one line. You can edit it before sharing.";
      };
      box.replaceChildren(field("Latest private draft", source), hint, use, button("Cancel selection", remove, "quiet"));
      focus(source);
      source.setSelectionRange(0,0);
    }
    clear();
    seat.addEventListener("change", clear);
    editor.append(box);
    return () => {
      if (!excerpt) return;
      const text = edit.value.trim();
      return text === excerpt ? {excerpt} : {excerpt, correction:text};
    };
  }
  function handoff(thread, workers) {
    const panel = node("details", "", "assistant-share");
    const summary = node("summary", "Assign work or request a review");
    summary.prepend(icon("handoffs"));
    panel.append(summary);
    if (!workers.length) {
      panel.append(node("p", "You do not currently have permission to assign work to an AI employee."));
      body.append(panel);
      return;
    }
    const seat = node("select"), mode = node("select");
    seat.required = true;
    seat.append(option("", "Choose an AI employee"));
    for (const p of workers) {
      const duplicate = workers.some(other => other.id !== p.id && other.name === p.name);
      seat.append(option(p.id, duplicate ? p.name + " / " + p.id : p.name));
    }
    mode.append(option("human_review", "Hold for a human reviewer"), option("worker", "Queue for the worker"));
    const title = limit(node("input"), 200);
    const outcome = Object.assign(node("input"), { maxLength: 1000, autocomplete: "off" });
    const deadline = Object.assign(node("input"), { type: "datetime-local", autocomplete: "off" });
    const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || "local time";
    const editor = node("form", "", "assistant-request");
    outcome.oninput = () => outcome.setCustomValidity(new TextEncoder().encode(outcome.value.trim()).length > 1000
      ? "Shorten the requested outcome." : "");
    deadline.oninput = () => deadline.setCustomValidity("");
    editor.append(field("AI employee", seat), field("Handling", mode), field("Shared task title", title));
    const selection = draftPicker(thread, seat, editor);
    editor.append(field("Requested outcome (optional)", outcome), field("Requested deadline (optional, " + zone + ")", deadline),
      button("Review request", null, ""));
    editor.onsubmit = event => {
      event.preventDefault();
      if (busy || !active() || !stillCurrent(thread)) return;
      const request = {request_id: crypto.randomUUID(), expected_revision: thread.revision,
        title: title.value.trim(), seat: seat.value, destination: mode.value};
      const draft = selection?.();
      if (draft) request.draft = draft;
      if (outcome.value.trim()) request.outcome = outcome.value.trim();
      if (deadline.value) {
        const date = new Date(deadline.value);
        // A clock change can silently move a nonexistent local time forward.
        if (!(date.getTime() > Date.now()) || date.getTime() - date.getTimezoneOffset() * 60000 !== deadline.valueAsNumber) {
          deadline.setCustomValidity("Choose a valid future date and time.");
          deadline.reportValidity();
          return;
        }
        request.deadline = date.toISOString();
      }
      const consentBox = consent(), send = button("Send request", null, "");
      send.disabled = true;
      consentBox.onchange = () => { send.disabled = !consentBox.checked; };
      const edit = () => {
        review.remove();
        editor.hidden = false;
        focus(title);
      };
      const review = node("form", "", "assistant-confirmation");
      const heading = node("h3", "Review request");
      heading.tabIndex = -1;
      const actions = node("div", "", "actions");
      actions.append(send, button("Edit request", edit));
      review.append(heading, sharedTerms(request, seat.selectedOptions[0].textContent),
        agree(consentBox, draft ? "Share this request, the reviewed excerpt and my name with the selected team. Keep the rest private."
          : "Share this request and my name with the selected team. Messages and sources stay private."), actions);
      review.onsubmit = event => {
        event.preventDefault();
        if (!consentBox.checked || !active() || !stillCurrent(thread)) return;
        if (request.deadline && Date.parse(request.deadline) <= Date.now()) {
          edit();
          deadline.setCustomValidity("Choose a future date and time.");
          deadline.reportValidity();
          return;
        }
        run(() => assign(thread.id, { ...request, share:true }), "Submitting task...");
      };
      editor.hidden = true;
      panel.append(review);
      focus(heading);
    };
    panel.append(editor);
    body.append(panel);
  }

  function render({ thread, workers, tasks }) {
    if (!stillCurrent(thread)) return;
    const model = models.find(m => m.id === thread.profile)?.profile.label || "Approved model";
    const collection = collections.find(c => c.id === thread.collection)?.label;
    const top = node("div", "", "assistant-context");
    const label = node("h2", collection || (thread.collection ? "Company source" : "Private draft"));
    label.prepend(icon(thread.collection ? "knowledge" : "studio"));
    top.append(label, node("span", model + " / Expires " + new Date(thread.expires_at).toLocaleDateString()));
    body.replaceChildren(top, history(thread));
    const row = side.querySelector('[data-thread="' + thread.id + '"]');
    if (row) {
      entry({ revision: thread.revision, created_at: row.dataset.date }, row);
      if (matchMedia("(max-width: 950px)").matches) side.querySelector("details").open = false;
    }
    if (thread.revision < 24) {
      const message = limit(node("textarea"), 4096);
      message.rows = 3;
      message.placeholder = thread.revision ? "What else would you like to know?" :
        (thread.collection ? "Ask a question about this source" : "Describe what you want to draft");
      const editor = form("assistant-compose", "Waiting for a private reply...", async () => {
        let saved;
        try {
          saved = await post("/" + thread.id + "/messages", {
            message: message.value.trim(), request_id: crypto.randomUUID(), expected_revision: thread.revision
          });
        } catch (error) {
          if (!active()) return;
          if (!error.status || error.status >= 500 || error.status === 409) {
            return recover(thread.id, thread.revision, "message");
          }
          throw error;
        }
        if (!active()) return;
        render({ thread: saved, workers, tasks });
      });
      editor.append(field(thread.revision ? "Ask a follow-up" : "Message your assistant", message),
        action("Send message", null, "arrow", ""));
      body.append(editor);
      target = message;
    } else {
      body.append(node("p", "This conversation has 24 replies. Start a new one to continue."));
      label.tabIndex = -1;
      target = label;
    }
    if (thread.revision) handoff(thread, workers);
    showTasks(tasks, thread.id);
    body.append(remove(thread.id));
  }

  run(() => index(), "Loading conversations...");
}
