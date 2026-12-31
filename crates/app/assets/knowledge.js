import { sourceDesk, sourceLabels } from "./sources.js";
import { fileImports, limitations } from "./imports.js";
import { organizationDesk } from "./organization.js";
import { personalAssistant } from "./assistant.js";
import { mediaDesk, moment } from "./media.js";
import { calculationDesk } from "./calculations.js";
import { correctionDesk } from "./corrections.js";
import { precedenceDesk } from "./precedence.js";
import { collectionAccess } from "./collection-access.js";
import { icon } from "./workspace.js";

export function knowledgeDesk({ api, node, byId, signIn, desk, inspect }) {
  const root = byId("knowledge");
  let generation = 0;
  const send = (path, data, method = "POST", headers, receiveHeaders) => api("/knowledge/" + path,
    { method, headers, body: data == null ? undefined : JSON.stringify(data) }, receiveHeaders);
  const button = (label, action, style = "secondary") => {
    const b = node("button", label, style);
    b.type = action ? "button" : "submit";
    if (action) b.onclick = action;
    return b;
  };
  const field = (label, control) => {
    const el = node("label", label);
    el.append(control);
    return el;
  };
  const input = (required = true, limit = 160) => {
    const el = node("input");
    el.required = required;
    el.maxLength = limit;
    return el;
  };
  const option = (value, label) => new Option(label, value);
  function clear() {
    generation++;
    byId("assign").dispatchEvent(new Event("discard-source-draft"));
    root.hidden = true;
    root.removeAttribute("aria-busy");
    root.replaceChildren();
  }

  async function open(selected = "", message = "", draft = "", evidenceLost = false) {
    const ticket = ++generation;
    byId("assign").dispatchEvent(new Event("discard-source-draft"));
    const active = () => ticket === generation;
    async function sourceError(error) {
      if (active() && [401,403,404,409,410].includes(error.status)) {
        // A claim, comparison or calculation can depend on the same passage.
        // Rebuild the view from current grants, retaining only the typed query.
        await open(selected, "This source is no longer available. Search again to check current results.",
          question.value, true);
      }
      throw error;
    }
    function read(path, options) {
      const request = api("/knowledge/" + path, options);
      return path.startsWith("citations/") ? request.catch(sourceError) : request;
    }
    const notice = node("p", "Loading collections...", "notice");
    notice.setAttribute("role", "status");
    root.hidden = false;
    root.replaceChildren(notice);
    const show = (text, error = false) => {
      notice.textContent = text;
      notice.classList.toggle("error", error);
    };
    let busy = false;
    async function run(fn) {
      if (busy || !active()) return;
      busy = true;
      const controls = root.querySelectorAll("button:enabled, select:enabled, summary");
      for (const control of controls) control.inert = true;
      root.setAttribute("aria-busy", "true");
      show("Working...");
      try {
        const response = await fn();
        if (active()) show(response || "");
      } catch (error) {
        if (active()) show(error.message, true);
      } finally {
        busy = false;
        for (const control of controls) control.inert = false;
        if (active()) root.removeAttribute("aria-busy");
      }
    }
    const form = (action, cls = "") => {
      const el = node("form", "", cls);
      el.onsubmit = event => { event.preventDefault(); run(() => action(event.submitter)); };
      return el;
    };
    let collections, models, teams, employee, admin, capture;
    try {
      const [list, profiles, memberships, identity, session, options] = await Promise.all([
        read("collections"), api("/models"), api("/teams"), read("identity"), api("/session"),
        selected ? api("/local/query-options").catch(() => null) : null
      ]);
      if (!active()) return;
      collections = sourceLabels(list);
      employee = identity;
      admin = session.admin;
      capture = options?.collections.includes(selected) ? options : null;
      models = profiles.items.filter(m => m.enabled && m.profile.data);
      teams = memberships.items;
    } catch (error) {
      if (!active()) return;
      root.removeAttribute("aria-busy");
      show(error.message, true);
      notice.id = "knowledge-load-error";
      notice.setAttribute("role", "alert");
      const retry = button("Reload collections", () => open(selected, message, draft, evidenceLost));
      retry.setAttribute("aria-describedby", notice.id);
      root.append(retry);
      if (document.activeElement === document.body) retry.focus();
      return;
    }
    root.removeAttribute("aria-busy");
    const heading = node("div", "", "knowledge-head knowledge-search-head");
    const actions = node("div", "", "knowledge-actions");
    function shortcut(control, short, glyph) {
      const full = control.textContent;
      control.setAttribute("aria-label", full);
      control.title = full;
      control.replaceChildren(icon(glyph), node("span", full, "wide-label"), node("span", short, "short-label"));
    }
    const connections = node("div", "", "knowledge-connections");
    heading.append(node("h1", "Knowledge"), actions);
    const assistant = button("Personal assistant", () => {
      if (!employee.verified) {
        verifyIdentity();
        show("Verify your own identity before starting a private conversation.");
        return;
      }
      const token = ++generation;
      personalAssistant({ api, node, root, button, field, option, collections, models, teams,
        active: () => token === generation, back: () => open(selected),
        task: id => { desk(); inspect(id); } });
    });
    shortcut(assistant, "Assistant", "studio");
    const search = node("section", "", "knowledge-page");
    const side = node("div", "", "knowledge-index knowledge-manage");
    const toolbox = node("aside", "", "knowledge-toolbox");
    toolbox.id = "knowledge-toolbox";
    toolbox.hidden = true;
    toolbox.setAttribute("aria-label", "Knowledge tools");
    const toggle = button("Tools", () => setTools(toolbox.hidden));
    toggle.prepend(icon("tools"));
    toggle.setAttribute("aria-controls", toolbox.id);
    toggle.setAttribute("aria-expanded", "false");
    function setTools(visible) {
      toolbox.hidden = !visible;
      toggle.setAttribute("aria-expanded", String(visible));
    }
    toolbox.onkeydown = event => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        setTools(false);
        toggle.focus();
      }
    };
    const tools = node("div", "", "knowledge-tools");
    const utility = node("div", "", "knowledge-index knowledge-utility");
    toolbox.append(tools, utility);
    toolbox.addEventListener("click", event => {
      if (event.target.closest(".knowledge-tools > button, .knowledge-utility > button")) setTools(false);
    });
    const saved = button("Search history", () => run(history));
    shortcut(saved, "History", "waiting");
    actions.append(connections, assistant, saved, toggle);
    const results = node("div", "", "knowledge-results");
    results.setAttribute("role", "region");
    results.setAttribute("aria-label", "Knowledge results");
    const question = node("textarea");
    question.required = true;
    question.maxLength = 512;
    question.rows = 1;
    question.enterKeyHint = "search";
    const searchHint = "Keyword or ID";
    question.placeholder = searchHint;
    question.value = draft;
    question.autocomplete = "off";
    // Carry the draft only within this view. Scope changes reset model, follow-up and saving consent.
    const changeScope = id => open(id, "", question.value);
    const scope = node("select");
    scope.append(option("", "All published collections"));
    for (const c of collections) scope.append(option(c.id, c.label));
    scope.value = selected;
    scope.onchange = () => changeScope(scope.value);
    const source = collections.find(c => c.id === selected);
    if (selected && !source) {
      show("You no longer have access to this collection. Choose another collection to continue.", true);
      const back = button("View collections", () => open());
      root.append(back);
      if (document.activeElement === document.body) back.focus();
      return;
    }
    const save = input(false);
    save.type = "checkbox";
    save.autocomplete = "off";
    question.oninput = () => {
      save.checked = false;
      results.querySelector(".knowledge-hybrid-retry")?.remove();
      // The request remains one line even when its display wraps.
      if (question.value.includes("\n")) {
        const start = question.selectionStart, end = question.selectionEnd;
        question.value = question.value.replaceAll("\n", " ");
        question.setSelectionRange(start, end);
      }
      question.setCustomValidity(question.value && !question.value.trim() ? "Enter a search term." : "");
    };
    question.oninput();
    const mode = node("select");
    mode.append(option("", "Keywords and record IDs"));
    let hybrid;
    if (source && !source.paused && !source.refresh_required && source.origin !== "live") {
      try {
        hybrid = await read("collections/" + selected + "/hybrid/options");
      } catch (e) {
        if (active() && e.status !== 404) message = "Hybrid settings unavailable. Keyword search is still available.";
      }
      if (!active()) return;
      if (hybrid?.enabled) mode.append(option("hybrid", "Hybrid search (uses models)"));
    }
    const profile = node("select");
    profile.autocomplete = "off";
    profile.append(option("", "Choose a model"));
    for (const m of models) {
      const groups = m.profile.teams || [];
      if (!groups.length && !m.profile.seats?.length) profile.append(option(m.id, m.profile.label));
      for (const team of teams.filter(t => groups.includes(t.id))) {
        profile.append(option(m.id + ":" + team.id, m.profile.label + " / " + team.label));
      }
    }
    const again = input(false);
    again.type = "checkbox";
    const context = field("Use evidence from the last answer", again);
    context.className = "knowledge-follow-up";
    context.hidden = true;
    let previous = null;
    const go = button("Search", null, "");
    let asking = false;
    const check = input(false);
    check.type = "checkbox";
    check.autocomplete = "off";
    const checkLabel = field("Check claims against quotes", check);
    checkLabel.className = "knowledge-method";
    const premise = input(false);
    premise.type = "checkbox";
    premise.autocomplete = "off";
    const premiseLabel = field("Also check the question’s assumptions", premise);
    premiseLabel.className = "knowledge-method";
    premiseLabel.append(node("small", "Withhold the answer if a quote supports a related fact but misses a condition in your question."));
    const reviewer = node("select");
    reviewer.autocomplete = "off";
    const reviewLabel = field("Check with", reviewer);
    reviewLabel.className = "knowledge-method";
    reviewLabel.append(node("small", "The reviewer receives your question, the claims and their quotes."));
    const estimate = node("small", "", "knowledge-reservation");
    estimate.id = "knowledge-reservation";
    estimate.setAttribute("role", "status");
    estimate.setAttribute("aria-atomic", "true");
    const budget = new Intl.NumberFormat("en-US", {
      style:"currency", currency:"USD", minimumFractionDigits:2, maximumFractionDigits:6
    });
    const indexCosts = new Map();
    if (hybrid?.enabled) indexCosts.set("hybrid", hybrid.reservation);
    const hasEstimate = index => [1, 2].includes(index?.calls) &&
      Number.isSafeInteger(index.max_micros) && index.max_micros >= 0;
    const ceiling = id => models.find(m => m.id === id)?.profile.max_call_micros;
    function showReservation() {
      estimate.hidden = (!asking && !mode.value) || (asking && !profile.value);
      if (estimate.hidden) {
        go.removeAttribute("aria-describedby");
        estimate.textContent = "";
        return;
      }
      go.setAttribute("aria-describedby", estimate.id);
      const author = profile.value.split(":")[0];
      const parts = [];
      if (asking) {
        parts.push(ceiling(author));
        if (check.checked) parts.push(ceiling(reviewer.value || author));
      }
      const index = mode.value ? indexCosts.get(mode.value) : null;
      const calls = parts.length + (index?.calls || 0);
      if (mode.value) parts.push(index?.max_micros);
      if (parts.some(n => !Number.isSafeInteger(n) || n < 0) ||
          (mode.value && !hasEstimate(index))) {
        estimate.textContent = "Model budget unavailable. Check the selected profiles before continuing.";
        return;
      }
      const total = parts.reduce((sum, value) => sum + value, 0);
      estimate.textContent = "Reserves up to " + budget.format(total / 1e6) +
        " for " + calls + (calls === 1 ? " model call" : " model calls");
    }
    reviewer.onchange = showReservation;
    check.onchange = () => {
      reviewLabel.hidden = !check.checked;
      premiseLabel.hidden = !check.checked;
      if (!check.checked) premise.checked = false;
      reviewer.replaceChildren(option("", "Same model as the answer"));
      const [author, team] = profile.value.split(":");
      for (const m of models) {
        const p = m.profile;
        const global = !p.teams?.length && !p.seats?.length;
        if (m.id !== author && p.max_call_micros != null && (global || p.teams?.includes(team))) {
          reviewer.append(option(m.id, p.label));
        }
      }
      showReservation();
    };
    profile.onchange = () => {
      checkLabel.hidden = !profile.value || !asking;
      check.checked = false;
      check.onchange();
    };
    if (source?.refresh_required) {
      question.disabled = go.disabled = true;
    }
    mode.onchange = () => {
      if (canAsk) selectMode(asking && (!mode.value || mode.value === "hybrid"));
      else showReservation();
      context.hidden = true;
      again.checked = false;
      save.checked = false;
      previous = null;
      browse();
    };
    profile.onchange();
    async function recoverAnswer(manifest, saved, reason = "The follow-up reply was interrupted.") {
      // A lost response may already have consumed the model call. Only
      // reopen the prior answer after all its source permissions still hold.
      context.hidden = true;
      again.checked = false;
      previous = null;
      show("Checking the previous answer...");
      try {
        await read("evidence/" + manifest).catch(sourceError);
      } catch {
        if (!active()) return;
        const retry = button("Check previous answer", () => run(() => recoverAnswer(manifest,saved,reason)));
        results.replaceChildren(retry);
        retry.focus();
        return "The reply was interrupted. Reconnect to check the previous answer without asking again.";
      }
      if (!active()) return;
      previous = manifest;
      context.hidden = false;
      again.checked = true;
      results.replaceChildren(saved);
      const heading = results.querySelector(".knowledge-answer-bar h2");
      heading.textContent = "Previous answer";
      heading.focus();
      return reason + " Your question is still in the search box. No retry was started.";
    }
    async function checkAnswer(answer, display) {
      // Access can change after the service sends an answer but before
      // it reaches this tab. Retry only the read, never the original ask.
      let inputs = [];
      if (answer.evidence) {
        show("Checking answer sources...");
        results.replaceChildren();
        try {
          inputs = await read("evidence/" + answer.evidence).catch(sourceError);
        } catch {
          if (!active()) return;
          const retry = button("Check answer sources", () => run(() => checkAnswer(answer, display)));
          retry.classList.add("knowledge-answer-retry");
          results.replaceChildren(retry);
          retry.focus();
          return "The answer is hidden until its sources can be checked. Checking again will not repeat your question.";
        }
      }
      if (!active()) return;
      let comparison;
      const ids = answer.conflicting_citations;
      if (Array.isArray(ids) && ids.length === 2 && ids[0] !== ids[1] &&
          answer.insufficient === true && answer.support_checked === false &&
          !answer.governing_citation && !answer.claims.length) {
        // Resolve both sides from the rechecked manifest, not from the draft.
        const pair = ids.map(id => inputs.find(hit => hit.citation_id === id));
        if (pair.every(Boolean)) {
          // Field order may differ. Only the disputed line on each side
          // is absent from the opposite source.
          const lines = pair.map(hit => hit.excerpt.split(/\r?\n/).filter(Boolean));
          const changed = lines.map((rows, i) => {
            const shared = new Set(lines[1 - i]);
            return rows.filter(row => !shared.has(row));
          });
          if (changed.every(rows => rows.length === 1)) {
            comparison = pair.map((hit, i) => ({hit, line:changed[i][0]}));
          }
        }
      }
      if (answer.claims.some(claim => !inputs.some(hit =>
          hit.citation_id === claim.citation && hit.excerpt.includes(claim.quote))) ||
          (ids !== undefined && !comparison) ||
          (answer.record_mismatch && (!inputs.length || answer.claims.length || !answer.insufficient ||
            answer.support_checked || ids || answer.governing_citation)) ||
          (ids && (!Array.isArray(ids) || ids.length !== 2 || ids[0] === ids[1] ||
            answer.claims.length || !answer.insufficient || answer.support_checked || answer.governing_citation ||
            ids.some(id => !inputs.some(hit => hit.citation_id === id && hit.authority === "procedure" &&
              hit.precedence?.status !== "superseded")))) ||
          (answer.governing_citation && !inputs.some(hit => hit.citation_id === answer.governing_citation &&
            hit.precedence?.status === "governing"))) {
        return open(selected, "The sources changed. Search again to check current results.", question.value, true);
      }
      display(comparison);
    }
    const query = form(async () => {
      const collection_id = selected || null;
      const text = question.value.trim();
      const headers = !asking && saveOptions.open && save.checked && capture
        ? { "X-OpenEmployee-Save-Query": "1" } : undefined;
      const [model, team] = profile.value.split(":");
      const checkSupport = check.checked;
      const checkPremise = checkSupport && premise.checked;
      const checkProfile = checkSupport && reviewer.value ? reviewer.value : undefined;
      const followUp = again.checked ? previous : null;
      const saved = followUp && results.querySelector(".knowledge-answer-bar")
        ? document.createDocumentFragment() : null;
      if (saved) saved.append(...results.childNodes);
      previous = null;
      context.hidden = true;
      again.checked = false;
      save.checked = false;
      saveOptions.open = false;
      setTools(false);
      results.replaceChildren();
      show(asking ? "Checking sources for an answer..." : "Searching...");
      if (source?.origin === "live") {
        await sources.lookup(text);
        if (active()) results.focus();
        return;
      }
      if (source?.origin === "synchronized") {
        await send("collections/" + source.id + "/lookup", { query:text });
        if (!active()) return;
      }
      if (!asking) {
        let searchId;
        const receipt = headers => { searchId = headers.get("x-openemployee-search-id"); };
        const hits = mode.value
          ? (await send("hybrid/search", { query:text, collection_id, request_id:crypto.randomUUID(),
            generation:mode.value === "hybrid" ? null : mode.value }, "POST", headers, receipt)).hits
          : await send("search", { query: text, collection_id }, "POST", headers, receipt);
        if (!active()) return;
        showHits(hits, text, searchId, mode.value ? null : 8);
        return;
      } else {
        const pending = send("ask", { request_id: crypto.randomUUID(), profile: model, team,
          check_support:checkSupport, check_premise:checkPremise || undefined,
          check_profile:checkProfile, previous:followUp,
          collection_id, question:text, hybrid:mode.value === "hybrid" });
        let answer;
        try {
          answer = await pending;
        } catch (error) {
          if (!active()) return;
          if (error.code === "model_reply_invalid") {
            if (saved) return recoverAnswer(followUp,saved,error.message);
            throw error;
          }
          if (saved && (!error.status || error.status === 408 || error.status >= 500)) {
            return recoverAnswer(followUp,saved);
          }
          if (followUp) return sourceError(error);
          throw error;
        }
        if (!active()) return;
        return checkAnswer(answer, comparison => renderAnswer(answer, text, checkProfile || model, comparison));
      }
    }, "knowledge-search");
    question.onkeydown = event => {
      if (event.isComposing || event.defaultPrevented) return;
      if (event.key === "Escape" && question.value) {
        event.preventDefault();
        question.value = "";
        question.dispatchEvent(new Event("input", {bubbles:true}));
        return;
      }
      if (event.key !== "Enter") return;
      event.preventDefault();
      if (!event.repeat && !busy && !go.disabled) query.requestSubmit(go);
    };

    function renderAnswer(answer, text, reviewProfile, comparison) {
      showAnswerSettings(false);
      previous = answer.evidence;
      context.hidden = !previous;
      const edited = question.value.trim() !== text;
      again.checked = !!previous && !edited && !answer.record_mismatch;
      const heading = node("h2", comparison ? "Sources differ" : answer.insufficient ? "Insufficient evidence" : "Answer");
      heading.tabIndex = -1;
      const bar = node("div","","knowledge-answer-bar");
      bar.append(heading);
      if (answer.evidence) {
        const follow = button("Ask a follow-up", () => {
          if (!asking || previous !== answer.evidence) return;
          again.checked = true;
          question.focus();
          if (question.value.trim() === text) question.select();
        });
        bar.append(follow);
      }
      results.append(bar);
      if (edited) results.append(node("p", "Answer to: " + text));
      if (comparison) {
        const pair = node("div", "", "knowledge-comparison");
        results.append(node("p", "These procedures give different values. Confirm which applies before using either."), pair);
        for (const {hit, line} of comparison) {
          const entry = node("article", "", "knowledge-dispute");
          const source = node("small");
          source.append(node("bdi", hit.title), " / ", node("bdi",
            [hit.external_id, displayLocator(hit), versionOf(hit)].filter(Boolean).join(" · ")));
          source.id = "procedure-" + hit.citation_id;
          const excerpt = node("blockquote", line);
          excerpt.dir = "auto";
          excerpt.id = "difference-" + hit.citation_id;
          const proof = citation(hit.citation_id, entry, answer.evidence);
          proof.firstElementChild.setAttribute("aria-describedby", source.id + " " + excerpt.id);
          entry.append(source, excerpt, proof);
          pair.append(entry);
        }
      } else if (answer.governing_citation) {
        const detail = node("article");
        detail.append(node("p", "The draft quoted an older instruction without the current one. Check the governing source or ask for a comparison."),
          citation(answer.governing_citation, detail, answer.evidence));
        results.append(detail);
      } else if (answer.record_mismatch) {
        results.append(node("p", "The draft cited a different record number or reporting period. Check the ID and date in your question or look up the source under Find documents."));
      } else if (answer.support_checked) {
        const checker = models.find(m => m.id === reviewProfile);
        if (checker) results.append(node("small", "Quote review: " + checker.profile.label));
        if (answer.insufficient) results.append(node("p", "The quotes did not support the draft, so it was withheld."));
      } else if (answer.insufficient) results.append(node("p", "The available sources don't establish an answer."));
      for (const claim of answer.claims) {
        const entry = node("article", "", "knowledge-claim");
        if (claim.source_status) entry.append(node("small",
          claim.source_status === "governing" ? "Governing source" : "Superseded source / historical comparison"));
        entry.append(node("p", claim.text), node("blockquote", claim.quote), citation(claim.citation, entry, answer.evidence));
        results.append(entry);
      }
      if (!edited || document.activeElement !== question) heading.focus();
    }
    results.tabIndex = -1;
    query.setAttribute("role", "search");
    const canAsk = collections.length > 0 && source?.origin !== "live" &&
      !source?.refresh_required && profile.options.length > 1;
    question.setAttribute("aria-label", source?.connection_id ? "Search selected source" :
      canAsk ? "Search or ask a question" : "Search company knowledge");
    const prompt = node("div", "", "knowledge-question");
    prompt.append(icon("search"), question, go);
    const filters = node("div", "", "knowledge-filters");
    const method = field("Retrieval", mode);
    method.hidden = mode.options.length < 2;
    const modes = node("div", "", "knowledge-modes");
    modes.setAttribute("role", "group");
    modes.setAttribute("aria-label", "Search mode");
    const find = button("Find documents", () => selectMode(false));
    const ask = button("Ask AI", () => selectMode(true));
    const model = node("div", "", "knowledge-model");
    const options = node("div", "", "knowledge-options");
    const summary = node("div", "", "knowledge-settings-summary");
    const selection = node("div");
    const editSettings = button("Edit", () => showAnswerSettings(filters.hidden), "quiet");
    editSettings.setAttribute("aria-controls", "knowledge-filters knowledge-options");
    filters.id = "knowledge-filters";
    options.id = "knowledge-options";
    summary.append(selection, editSettings);
    summary.hidden = true;
    const saveOptions = node("details", "", "knowledge-save");
    function showAnswerSettings(expanded, reset = false) {
      filters.hidden = !expanded;
      options.hidden = !asking || !expanded;
      summary.hidden = reset;
      editSettings.setAttribute("aria-expanded", String(expanded));
      editSettings.textContent = expanded ? "Done" : "Edit";
      editSettings.setAttribute("aria-label", expanded ? "Done editing answer settings" : "Edit answer settings");
      selection.replaceChildren();
      if (expanded) {
        selection.append(node("strong", "Answer settings"));
      } else {
        const chosen = select => select.selectedOptions[0]?.textContent;
        const items = [chosen(scope), mode.value && chosen(mode), chosen(profile)];
        if (check.checked) items.push(reviewer.value ? "Review: " + chosen(reviewer) : "Quote check on");
        if (check.checked && premise.checked) items.push("Check assumptions");
        for (const item of items.filter(Boolean)) selection.append(node("span", item));
      }
      // Keep the publication tools reachable after the result, including by keyboard.
      if (search.isConnected) {
        const management = side.isConnected ? side : back;
        if (reset) results.before(management);
        else results.after(management);
      }
    }
    function selectMode(useModel) {
      asking = useModel;
      if (asking) results.querySelector(".knowledge-hybrid-retry")?.remove();
      find.setAttribute("aria-pressed", String(!asking));
      ask.setAttribute("aria-pressed", String(asking));
      ask.disabled = !!mode.value && mode.value !== "hybrid";
      go.textContent = asking ? "Ask" : "Search";
      question.enterKeyHint = asking ? "send" : "search";
      question.placeholder = asking ? "Ask a question" : searchHint;
      query.classList.toggle("asking", asking);
      profile.required = asking;
      showAnswerSettings(true, true);
      saveOptions.hidden = asking;
      save.checked = false;
      profile.onchange();
      if (!asking) {
        previous = null;
        again.checked = false;
        context.hidden = true;
        results.querySelector(".knowledge-answer-bar button")?.remove();
        results.querySelector(".knowledge-answer-retry")?.remove();
      }
      if (query.isConnected) (asking && !profile.value ? profile : question).focus();
    }
    if (collections.length) filters.append(field("Search in", scope));
    if (hybrid?.enabled || hybrid?.admin) filters.append(method);
    if (canAsk) {
      modes.append(find, ask);
      model.append(field("Answer with", profile));
      filters.append(model);
      options.append(checkLabel, reviewLabel, premiseLabel);
      selectMode(false);
    }
    const top = node("div", "", "knowledge-query-head");
    if (canAsk) {
      top.append(modes);
      query.append(top);
    }
    query.append(prompt, summary, filters);
    if (!hybrid?.enabled && !capture) query.classList.add("knowledge-quick-search");
    if (canAsk) query.append(options, context);
    query.append(estimate);
    if (capture && source?.origin === "published") {
      const visibility = !capture.operator_content ? "Only you can currently see saved text."
        : capture.allow_export ? "Authorized operators can read and export saved text." : "Authorized operators can read saved text.";
      saveOptions.append(node("summary", "Save search text"), field("Save this search phrase in history", save),
        node("small", "Search only, up to " + capture.content_days + (capture.content_days === 1 ? " day. " : " days. ")
          + visibility + " Visibility can change. Sensitive phrases and searches without matches are skipped."));
      saveOptions.ontoggle = () => { if (!saveOptions.open) save.checked = false; };
      filters.append(saveOptions);
    }
    const back = button("All collections", () => changeScope(""), "quiet knowledge-back");
    if (source) back.classList.add("knowledge-scoped");
    search.append(query, notice, results);
    const markPrecedence = precedenceDesk({node, button, read, send, run, open, active, search, results, side:utility, source, collections, question});
    const calculate = calculationDesk({ node, button, field, input, option, read, send,
      run, active, search, results, side:tools, profile, question, prepareBrief(calculation) {
        desk();
        byId("assign").dispatchEvent(new CustomEvent("prepare-source", {
          detail:{calculation, title:"Reviewed calculation", research:true}
        }));
      } });
    const sources = sourceDesk({ node, button, field, input, option, form, api, read, send, run,
      active, open, employee, admin, heading:tools, connections, side, results, source, collections,
      verify:verifyIdentity });
    shortcut(connections.querySelector("button"), "Sources", "knowledge");
    const describe = organizationDesk({ heading:tools, results, collections, source, node, button, input, api,
      field, option, form, run, active, read, send, citation });
    const corrections = correctionDesk({ results, source, side:utility, node, button, input,
      field, option, form, run, active, read, send, citation });
    const newName = input();
    const create = form(async () => {
      const id = crypto.randomUUID();
      await send("collections", { id, label: newName.value.trim() });
      if (active()) await open(id, "Private collection created.");
    });
    create.append(field("Collection name", newName), button("Create collection"));
    const add = node("details", "", "knowledge-create");
    add.append(node("summary", "New private collection"), create);
    utility.append(add);
    const createCollection = () => {
      setTools(true);
      add.open = true;
      newName.focus();
    };
    if (hybrid?.admin) indexManager();
    if ((source?.origin === "published" || source?.drive_media) && !source.paused && !source.refresh_required) mediaDesk({
      node, button, field, input, option, form, read, send, run, active, result, results,
      source, side:tools, models, teams, employee
    });
    if (source?.can_publish && !source.paused) {
      publication();
      fileImports({ node, button, field, input, option, form, api, read, send, run,
        active, open, side, results, source });
    }
    if (source?.owned || (source?.origin === "published" && source.can_publish && !source.expires_at)) {
      collectionAccess({source, side, active, read, send, field, button, input, node, open});
    }
    const identity = node("details");
    identity.append(node("summary", "My identity"), node("p", "Your principal ID for sharing"), node("small", employee.id));
    if (employee.verified) identity.append(node("p", "Verified employee session."));
    else {
      const code = input(true, 32);
      code.type = "password";
      code.autocomplete = "one-time-code";
      code.minLength = 32;
      const verify = form(async () => {
        const value = code.value;
        code.value = "";
        const verified = await send("identity", { code: value });
        if (active()) await signIn(verified.desk ? { desk: verified.desk } : verified.token);
      });
      verify.append(field("Private verification code", code), button("Verify my identity"));
      identity.append(node("p", "For personal app access, use /openemployee verify in Slack or Verify in Teams. Enter your private code within five minutes."), verify);
    }
    function verifyIdentity() {
      setTools(true);
      identity.open = true;
      (identity.querySelector("input") || identity.querySelector("summary")).focus();
    }
    utility.append(identity);
    tools.prepend(node("h2", "Research"));
    utility.prepend(node("h2", "Manage"));
    if (side.childElementCount) {
      side.prepend(back);
      results.before(side);
    } else results.before(back);
    if (!collections.length && !evidenceLost) {
      query.hidden = true;
    }
    browse();
    root.replaceChildren(heading, toolbox, search);
    show(message, evidenceLost);
    const initial = query.hidden ? results.querySelector("button") : question.disabled ? scope : question;
    initial.focus({ preventScroll: true });

    function browse() {
      const intro = node("section", "", "knowledge-browse");
      results.replaceChildren(intro);
      if (!collections.length) {
        intro.classList.add("knowledge-start");
        intro.append(icon("knowledge"), node("h2", "No collections yet"), node("p",
          "Create a private collection or ask a colleague to share one."),
          button("New collection", createCollection, ""));
        return;
      }
      if (source) {
        intro.classList.add("knowledge-selected");
        intro.append(node("h2", source.label), node("small", accessLabel(source)));
        if (source.refresh_required) {
          intro.append(node("p", "Access is on hold until the next source scan finishes."),
            button("Check access again", () => changeScope(source.id)));
        } else if (source.connection_id) {
          intro.append(node("p", "Search uses your current access to this source."));
        } else {
          intro.append(node("p", source.can_publish && !source.paused
            ? "Only collection members can read what you publish."
            : "Search to find a passage and check its source."));
        }
        return;
      }
      const title = node("div", "", "knowledge-directory-head");
      const total = node("span", String(collections.length));
      total.setAttribute("aria-live", "polite");
      const label = node("h2", "Collections");
      label.append(total);
      const createButton = button("New collection", createCollection, "quiet");
      createButton.prepend(icon("plus"));
      title.append(label);
      if (collections.length > 6) {
        const filter = input(false);
        filter.type = "search";
        filter.autocomplete = "off";
        filter.placeholder = "Filter collections";
        filter.setAttribute("aria-label", "Filter collections");
        filter.oninput = () => {
          const term = filter.value.trim().toLocaleLowerCase();
          matches = collections.filter(c => c.label.toLocaleLowerCase().includes(term));
          count = 0;
          total.textContent = term ? matches.length + " of " + collections.length : String(collections.length);
          list.replaceChildren();
          appendPage(false);
        };
        title.append(filter);
      }
      title.append(createButton);
      const list = node("div", "", "knowledge-collections");
      const header = node("div", "", "knowledge-columns");
      header.setAttribute("aria-hidden", "true");
      header.append(node("span", "Collection"), node("span", "Source"), node("span", "Your access"));
      intro.append(title, header, list);
      let count = 0, matches = collections;
      const more = button("Show more collections", () => appendPage(true));
      function appendPage(focus) {
        const start = count;
        if (!matches.length) list.append(node("p", "No collections match that filter."));
        for (const c of matches.slice(start, start + 6)) {
          const item = button("", () => changeScope(c.id));
          const kind = c.origin === "live" ? "Live" : c.connection_id ? "Connected" : "Published";
          const caption = node("span", "", "knowledge-caption");
          caption.append(icon(c.connection_id ? "rounds" : "knowledge"), node("strong", c.label));
          const status = node("span", accessLabel(c), "knowledge-access");
          if (c.refresh_required || c.paused) status.classList.add("knowledge-hold");
          item.append(caption, node("span", kind), status, icon("next"));
          list.append(item);
          count++;
        }
        if (count < matches.length) intro.append(more);
        else more.remove();
        if (focus) list.children[start]?.focus();
      }
      appendPage(false);
    }

    function accessLabel(c) {
      return c.refresh_required ? "Waiting for scan" : c.paused ? "Paused"
        : c.owned ? "Owner" : c.can_publish ? "Publisher" : "Reader";
    }

    function indexManager() {
      const path = "collections/" + selected + "/hybrid";
      const block = node("section", "", "index-desk");
      const list = node("div", "", "index-list");
      const header = node("div", "", "index-header");
      const title = node("h1", "Search indexes");
      title.tabIndex = -1;
      const identity = node("div");
      identity.append(title, node("span", source.label));
      const backToSearch = button("Back to search", () => close(toggle), "quiet index-back");
      backToSearch.prepend(icon("arrow"));
      const refresh = button("Refresh indexes", () => run(reload));
      refresh.prepend(icon("rounds"));
      const addIndex = button("New index", () => {
        editor.hidden = !editor.hidden;
        addIndex.setAttribute("aria-expanded", String(!editor.hidden));
        if (!editor.hidden) engine.focus();
      }, "");
      addIndex.prepend(icon("plus"));
      const editor = node("section", "", "index-editor");
      editor.id = "index-editor";
      editor.hidden = true;
      addIndex.setAttribute("aria-controls", editor.id);
      addIndex.setAttribute("aria-expanded", "false");
      header.append(identity, refresh, addIndex);
      const status = node("div", "", "index-summary");
      const launch = button("Search indexes", async () => {
        if (!active() || busy) return;
        heading.hidden = search.hidden = true;
        root.append(block);
        header.after(notice);
        list.replaceChildren();
        editor.hidden = !addIndex.hidden;
        addIndex.setAttribute("aria-expanded", String(!editor.hidden));
        status.replaceChildren();
        state.textContent = "";
        title.focus();
        await run(reload);
      });
      function close(focus) {
        if (!active() || busy) return;
        query.after(notice);
        block.remove();
        heading.hidden = search.hidden = false;
        show("");
        focus.focus();
      }
      block.onkeydown = event => {
        if (event.key === "Escape" && !event.defaultPrevented && !busy) {
          event.preventDefault();
          if (editor.contains(event.target) && !editor.hidden) {
            editor.hidden = true;
            addIndex.setAttribute("aria-expanded", "false");
            addIndex.focus();
          } else close(toggle);
        }
      };
      const engine = node("select"), embed = node("select"), rank = node("select"), team = node("select");
      const format = node("select"), formatField = field("Ranking method", format);
      format.append(option("scores", "Score every passage"), option("chat_choice", "Pick the first result with chat"));
      const formatNote = node("small");
      formatField.append(formatNote);
      format.onchange = () => {
        formatNote.textContent = format.value === "chat_choice"
          ? "Use a chat profile with structured replies. The model picks one passage. Source decisions still apply."
          : "Use a reranking endpoint that scores every passage.";
      };
      rank.onchange = () => {
        formatField.hidden = format.disabled = !rank.value;
        format.value = "scores";
        format.onchange();
      };
      const effort = node("select"), effortField = field("Search effort", effort);
      effort.append(option("", "Database setting"), option("128", "128"), option("256", "256"),
        option("exact", "Compare every passage"));
      const effortNote = node("small");
      effortField.append(effortNote);
      effort.onchange = () => {
        effortNote.textContent = effort.value === "exact"
          ? "Ranks all permitted passages before choosing results. Large collections can take much longer."
          : "A larger search can find more relevant passages but may take longer.";
      };
      const dimensions = input(), batchCount = input();
      Object.assign(dimensions, {type:"number", min:2, max:2000, value:1024});
      Object.assign(batchCount, {type:"number", min:1, max:100, value:1});
      if (hybrid.pgvector) engine.append(option("pgvector","PostgreSQL / pgvector"));
      for (const c of hybrid.clusters) engine.append(option(c.id,"OpenSearch / " + c.label));
      team.append(option("", "Company-wide profiles"));
      for (const t of teams) team.append(option(t.id, t.label));
      embed.required = true;
      rank.append(option("","No reranking"));
      rank.onchange();
      embed.append(option("","Select a model"));
      for (const m of models) {
        embed.append(option(m.id,m.profile.label));
        rank.append(option(m.id,m.profile.label));
      }
      engine.onchange = () => {
        const chosen = hybrid.clusters.find(c => c.id === engine.value);
        effortField.hidden = effort.disabled = engine.value !== "pgvector";
        if (effort.disabled) effort.value = "";
        effort.onchange();
        team.value = chosen?.team || "";
        team.disabled = !!chosen?.team;
      };
      engine.onchange();
      const name = id => models.find(m => m.id === id)?.profile.label || "Disabled profile";
      const current = () => active() && block.isConnected;
      const accessChanged = error => [401, 403, 404, 410].includes(error.status);
      const uncertain = error => !error.status || error.status === 408 || error.status >= 500;
      let pending, activeId;
      function closeEditor() {
        editor.hidden = true;
        addIndex.setAttribute("aria-expanded", "false");
      }
      const build = form(async () => {
        if (rank.value === embed.value) throw new Error("Use separate embedding and ranking profiles.");
        const backend = engine.value === "pgvector" ? { kind:"pgvector" } : { kind:"open_search", connection:engine.value };
        const settings = { backend, dimensions:Number(dimensions.value), embedding_profile:embed.value,
          rerank_profile:rank.value || null, team:team.value || null };
        if (rank.value && format.value === "chat_choice") settings.rerank_format = format.value;
        if (backend.kind === "pgvector" && effort.value) {
          settings.pgvector_effort = effort.value === "exact" ? "exact" : Number(effort.value);
        }
        // Reuse the key only if the operator explicitly resubmits the same
        // unconfirmed form. A refresh never sends a write.
        const signature = JSON.stringify(settings);
        const request = pending?.signature === signature ? pending.request : crypto.randomUUID();
        let created;
        try {
          created = await send(path, settings, "PUT", {"Idempotency-Key":request});
        } catch (error) {
          if (accessChanged(error)) return sourceError(error);
          if (!uncertain(error)) throw error;
        }
        if (!current()) return;
        closeEditor();
        pending = {request, signature, created:typeof created?.generation === "string" ? created.generation : null};
        return reload();
      });
      build.append(field("Backend", engine), field("Processing team",team), field("Embedding profile",embed),
        field("Dimensions",dimensions), field("Reranker",rank), formatField, effortField);
      const state = node("p", "", "notice");
      state.setAttribute("role","status");
      function reconcile(items, live) {
        if (!pending) return {};
        const {created, request, target, conflict} = pending;
        if (created) {
          const row = items.find(item => item.id === created);
          if (!row) return {message:"Index " + created + " was created. It is outside the recent index list."};
          const next = row.state === "building" ? " Build its batches, then use Preview to try a query." : "";
          return {focusId:row.id, message:"Index " + created.slice(0, 8) + " was created." + next};
        }
        if (request) return {message:"No saved index for this request yet. Refresh indexes to check again."};
        if (live?.id === target) {
          return {focusId:target, message:"Index " + target.slice(0, 8) + " is active. Current source permissions still apply."};
        }
        const status = live ? "Index " + live.id.slice(0, 8) + " is active." : "No index is active.";
        return {focusId:live?.id, message:(conflict || "The selected index is not active.") +
          " " + status + " Review the current indexes before switching."};
      }
      async function reload() {
        list.replaceChildren();
        state.textContent = "";
        status.textContent = "Checking indexes...";
        batches.hidden = true;
        let response, options;
        try {
          if (pending?.request && !pending.created) {
            const receipt = await read(path + "/registrations/" + pending.request);
            if (!current()) return;
            if (receipt?.generation !== null && typeof receipt?.generation !== "string") {
              throw new Error("Invalid index receipt.");
            }
            pending.created = receipt.generation;
          }
          response = await read(path);
          if (!current()) return;
          if (!Array.isArray(response?.items)) throw new Error("Invalid index list.");
          // An empty list can mean membership ended. Even a listed active
          // index doesn't guarantee permission to use its current profiles.
          const [permissions, profiles] = await Promise.all([read(path + "/options"), api("/models")]);
          if (!current()) return;
          options = permissions;
          if (!options.admin) return open(selected, "Index access changed.", question.value, true);
          const enabled = new Set(profiles.items.filter(m => m.enabled && m.profile.data).map(m => m.id));
          if (models.some(m => !enabled.has(m.id))) {
            return open(selected, "Model access changed. Check the available indexes and models.", question.value, true);
          }
        } catch (error) {
          if (!current()) return;
          if (accessChanged(error)) return sourceError(error);
          addIndex.disabled = true;
          closeEditor();
          mode.replaceChildren(option("", "Keywords and record IDs"));
          indexCosts.clear();
          method.hidden = true;
          mode.onchange();
          status.textContent = "Indexes unavailable";
          notice.tabIndex = -1;
          notice.focus();
          const result = pending?.created ? "Index " + pending.created.slice(0, 8) + " was created. "
            : pending ? "The latest index state is unconfirmed. " : "";
          throw new Error(result + "Refresh indexes to check their status before making changes.");
        }
        addIndex.disabled = false;
        const live = response.items.find(g => g.state === "active");
        const {focusId, message} = reconcile(response.items, live);
        const switched = activeId !== undefined && activeId !== live?.id;
        activeId = live?.id || null;
        const selectedMode = mode.value;
        mode.replaceChildren(option("", "Keywords and record IDs"));
        indexCosts.clear();
        if (live && options.enabled) {
          mode.append(option("hybrid","Hybrid search (uses models)"));
          indexCosts.set("hybrid", options.reservation);
        }
        status.textContent = !live ? "Keyword search only" : options.enabled
          ? "Hybrid search is on" : "Hybrid search is unavailable to you";
        batches.hidden = !response.items.some(item => item.state === "building");
        if ((!response.items.length && !pending) || addIndex.hidden) {
          editor.hidden = false;
          addIndex.setAttribute("aria-expanded", "true");
        }
        if (!pending?.request || pending.created) pending = null;
        const order = {active:0, building:1, retired:2};
        for (const item of response.items.toSorted((a, b) => order[a.state] - order[b.state])) {
          const c = item.configuration;
          const profiles = [c.embedding_profile];
          if (c.rerank_profile) profiles.push(c.rerank_profile);
          const available = profiles.every(id => models.some(m => m.id === id));
          const ceilings = profiles.map(ceiling);
          if (item.state !== "active" && ceilings.every(n => Number.isSafeInteger(n) && n >= 0)) {
            indexCosts.set(item.id, {
              calls:profiles.length, max_micros:ceilings.reduce((sum, value) => sum + value, 0)
            });
          }
          const card = node("article", "", "knowledge-generation");
          const preview = available && item.state !== "active" && item.indexed > 0 && !item.refresh_pending;
          const endpoint = path + "/" + item.id;
          const badge = { active:"Active", building:"Staged", retired:"Retired" }[item.state] || item.state;
          const info = node("div", "", "index-info");
          const label = node("div", "", "index-name");
          const backend = c.backend.kind === "pgvector" ? "PostgreSQL" : "OpenSearch";
          const where = hybrid.clusters.find(cluster => cluster.id === c.backend.connection)?.label;
          const profile = name(c.embedding_profile);
          const code = item.id.slice(0, 8);
          card.dataset.state = item.state;
          card.tabIndex = -1;
          card.setAttribute("aria-label", badge + " index " + code + " for " + profile);
          label.append(node("strong", profile), node("span", badge, "badge"));
          const settings = node("details");
          const description = node("summary", backend + " / " + code);
          settings.append(description, node("small", "Index ID: " + item.id),
            node("small", c.dimensions + " dimensions" + (where ? " / " + where : "")),
            node("small", c.rerank_profile ? "Reranker: " + name(c.rerank_profile) : "No reranking"));
          if (c.rerank_format === "chat_choice") settings.append(node("small", "Ranking method: Chat picks the first result"));
          info.append(label, settings);
          const count = node("div", "", "index-coverage");
          count.append(node("strong", item.indexed.toLocaleString() + (item.indexed === 1 ? " passage" : " passages")));
          if (c.backend.kind === "pgvector") {
            count.append(node("small", "Search effort: " +
              (c.pgvector_effort === "exact" ? "Compare every passage" : c.pgvector_effort || "Database setting")));
          }
          const commands = node("div", "", "index-commands");
          card.append(info, count, commands);
          if (!available) {
            commands.append(node("small", "A required model is unavailable."));
          } else if (item.state === "building") {
            const defer = input(false);
            defer.type = "checkbox";
            defer.autocomplete = "off";
            if (c.backend.kind === "open_search") {
              defer.checked = item.refresh_pending;
              commands.append(field("Defer refresh until I request it", defer),
                node("small", "Requires OpenSearch refresh permission. Refresh the staged passages before preview or activation."));
            }
            commands.append(button("Index batches", () => run(async () => {
              if (!batchCount.reportValidity()) return "Choose how many batches to run.";
              const count = Number(batchCount.value);
              const deferred = defer.checked;
              let total = 0, complete = false;
              for (let n = 0; n < count && active(); ++n) {
                state.textContent = "Indexing batch " + (n + 1) + " of " + count + "...";
                try {
                  const body = { request_id:crypto.randomUUID() };
                  if (deferred) body.defer_refresh = true;
                  const result = await send(endpoint + "/index", body);
                  total += result.indexed;
                  if (result.complete) { complete = true; break; }
                } catch (e) {
                  if (active()) {
                    await reload();
                    if (current()) state.textContent = "Indexing stopped. Check the committed count before retrying.";
                  }
                  throw e;
                }
              }
              if (!active()) return;
              const summary = total + (total === 1 ? " passage indexed." : " passages indexed.") +
                (complete ? " No remaining eligible passages." : "") +
                (deferred && total ? " Choose Refresh staged passages when ready." : "");
              await reload();
              return summary;
            })));
            if (item.refresh_pending) {
              commands.append(node("p", "Staged passages are waiting for refresh."),
                button("Refresh staged passages", () => run(async () => {
                  state.textContent = "Waiting for OpenSearch...";
                  try {
                    await send(endpoint + "/refresh");
                  } finally {
                    if (active()) {
                      state.textContent = "";
                      await reload();
                    }
                  }
                  return "OpenSearch confirmed the refresh. Check the current generation before switching.";
                })));
            }
          }
          if (preview) {
            mode.append(option(item.id,"Preview / " + item.id.slice(0,8)));
            commands.append(button("Preview", () => {
              mode.value = item.id;
              mode.onchange();
              close(question);
              show("Previewing this generation. Ask uses only an active index.");
            }), button(item.state === "retired" ? "Roll back" : "Activate", () => run(async () => {
              const verb = item.state === "retired" ? "Restore" : "Activate";
              if (!confirm(verb + " this index for collection searches and workers?")) return "";
              let conflict;
              try {
                await send(endpoint + "/activate", { previous:live?.id || null });
              } catch (error) {
                if (accessChanged(error)) return sourceError(error);
                if (error.status === 409) conflict = error.message;
                else if (!uncertain(error)) throw error;
              }
              if (!current()) return;
              pending = {target:item.id, conflict};
              return reload();
            })));
          }
          list.append(card);
          if (item.id === focusId) card.focus();
        }
        if (!list.children.length) list.append(node("p","No indexes yet."));
        mode.value = [...mode.options].some(o => o.value === selectedMode) ? selectedMode : "";
        method.hidden = mode.options.length < 2;
        if (mode.value !== selectedMode || (switched && selectedMode === "hybrid")) mode.onchange();
        else showReservation();
        if (message && !focusId) {
          notice.tabIndex = -1;
          notice.focus();
        }
        return message;
      }
      const about = node("p", "Stage a new index before switching search. Each batch sends up to 24 passages to the embedding model and the selected search backend.");
      const dismiss = button("Cancel", () => {
        closeEditor();
        addIndex.focus();
      });
      const submit = node("div", "", "index-submit");
      submit.append(dismiss, button("Create shadow index", null, ""));
      build.append(submit);
      editor.append(node("h2", "New search index"), about, build);
      const batches = field("Batches per run (1-100)", batchCount);
      const toolbar = node("div", "", "index-toolbar");
      toolbar.append(status, batches);
      if (!engine.options.length || !models.length) {
        addIndex.hidden = true;
        editor.replaceChildren(node("p","Register an embedding profile and enable pgvector or an OpenSearch connection to create an index."));
      }
      block.append(backToSearch, header, editor, toolbar, state, list);
      utility.append(launch);
    }

    function highlights(phrase) {
      const words = phrase.split(/\s+/).filter(word => word.length > 1).slice(0, 10)
        .map(word => word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
      return words.length ? new RegExp("(" + words.join("|") + ")", "giu") : null;
    }

    function markText(body, text, pattern) {
      if (!pattern) {
        body.append(text);
        return;
      }
      text.split(pattern).forEach((part, index) => body.append(index % 2 ? node("mark", part) : part));
    }

    function excerpt(text, phrase) {
      const body = node("p");
      const pattern = highlights(phrase);
      // Keep the first match in view even when it is near the end of a
      // long page. Only the preview is shortened; source checks reread it.
      if (text.length > 240) {
        const match = pattern?.exec(text);
        const chars = Array.from(text);
        const start = match ? Math.max(0, Array.from(text.slice(0, match.index)).length - 48) : 0;
        const end = start + Math.max(240, 48 + (match?.[0].length || 0));
        const sample = chars.slice(start, end).join("").replace(/\s+/gu, " ").trim();
        text = (start ? "\u2026 " : "") + sample + (end < chars.length ? " \u2026" : "");
      }
      markText(body, text, pattern);
      return body;
    }

    function showHits(hits, text, searchId, limit) {
      const bar = node("div", "", "knowledge-result-bar");
      if (hits.length && hits.length <= 4) bar.classList.add("compact");
      const heading = node("h2", hits.length
        ? hits.length + (hits.length === 1 ? " result shown" : " results shown")
        : "No matching passages");
      heading.tabIndex = -1;
      bar.append(heading);
      results.replaceChildren(bar);
      const cards = hits.map(hit => result(hit, text));
      if (hits.length > 4) {
        const jump = node("select");
        jump.setAttribute("aria-label", "Jump to a passage");
        jump.append(option("", "Jump to a passage"));
        for (const [index, hit] of hits.entries()) {
          const label = [hit.precedence?.status, hit.title, displayLocator(hit), versionOf(hit)];
          jump.append(option(index, (index + 1) + ". " + label.filter(Boolean).join(" / ")));
        }
        const goTo = button("Go", () => {
          if (!jump.value) return;
          const card = cards[Number(jump.value)];
          jump.value = "";
          goTo.disabled = true;
          const action = card.querySelector(".knowledge-proof > :is(button,section)");
          action.focus({preventScroll:true});
          card.scrollIntoView({block:"start"});
          action.scrollIntoView({block:"nearest"});
        });
        goTo.disabled = true;
        jump.onchange = () => { goTo.disabled = !jump.value; };
        const choose = node("div", "", "knowledge-jump");
        choose.append(jump, goTo);
        bar.append(choose);
      }
      const rating = searchId && feedback(searchId, hits.length);
      if (!hits.length) {
        if (limit === 8 && !asking && !mode.value && question.value.trim() === text &&
            hasEstimate(indexCosts.get("hybrid"))) {
          const retry = node("div", "", "knowledge-hybrid-retry");
          const choose = button("Switch to hybrid search", () => {
            if (!active() || busy || asking || mode.value || question.value.trim() !== text) return;
            // Use the ordinary mode change to clear consent and show the
            // current reservation. Only a separate Search can spend it.
            saveOptions.open = false;
            mode.value = "hybrid";
            mode.onchange();
            go.focus({preventScroll:true});
            query.scrollIntoView({block:"nearest"});
          }, "");
          retry.append(node("p", "Hybrid search can match related ideas across languages. Review the cost before searching."), choose);
          results.append(retry);
        } else {
          results.append(node("p", "Try fewer words or a different collection."));
        }
        if (source) results.append(button("Choose another collection", () => changeScope("")));
      }
      results.append(...cards);
      // Expand only a plain keyword query. Re-read the whole ranked list so a
      // withdrawn result cannot linger, and don't reuse one-time history consent.
      if (limit === 8 && hits.length === limit && (!source || source.origin === "published")) {
        const expand = button("Show up to 50", () => run(async () => {
          if (question.value.trim() !== text || asking || mode.value) {
            question.focus();
            return "Your search has changed. Search again to see the new results.";
          }
          results.replaceChildren();
          let id;
          const all = await send("search", {query:text, collection_id:selected || null, limit:50},
            "POST", undefined, headers => { id = headers.get("x-openemployee-search-id"); });
          if (active()) showHits(all, text, id, 50);
        }));
        bar.append(expand);
      }
      if (rating || hits.length > 4) {
        const end = node("div", "", "knowledge-result-end");
        if (hits.length > 4) end.append(button("Back to search", () => question.focus(), "quiet"));
        if (rating) end.append(rating);
        results.append(end);
      }
      heading.focus({preventScroll:true});
      const target = results.querySelector(".knowledge-hybrid-retry") ? results : heading;
      target.scrollIntoView({block:"nearest"});
    }

    function versionOf(hit) {
      if (!hit.source_revision || hit.file || hit.source_revision.length > 32) return "";
      return "Version " + hit.source_revision;
    }

    function displayLocator(hit) {
      if (!hit.locator || hit.locator === "Main") return "";
      // The hit includes an import label, not the verified file coordinates.
      // Shorten only the known reader format; Check source resolves it afresh.
      if (hit.origin === "published" && /^file:sha256:[a-f0-9]{64}$/.test(hit.source_revision)) {
        const slide = /^Slide (\d+) \/ part \d+ \/ shape \d+(?: \/ row (\d+) \/ cell (\d+))? \/ paragraph (\d+)$/.exec(hit.locator);
        if (slide) {
          const [, number, row, cell, paragraph] = slide;
          return ["Slide " + number, row && "Row " + row + ", cell " + cell,
            "Paragraph " + paragraph].filter(Boolean).join(" · ");
        }
      }
      return hit.locator;
    }

    function sourceDates(hit) {
      const dates = node("div", "", "knowledge-dates");
      const version = versionOf(hit);
      if (version) dates.append(node("span", version));
      for (const [label, value] of [["Observed", hit.observed_at], ["Effective", hit.effective_from], ["Until", hit.effective_until]]) {
        if (!value) continue;
        const date = new Date(value);
        const time = node("time", label + " " + date.toLocaleDateString(undefined, {dateStyle:"medium"}));
        time.dateTime = value;
        time.title = date.toLocaleString();
        dates.append(time);
      }
      return dates;
    }

    function result(hit, phrase = "", sample = null) {
      const article = node("article", "", "knowledge-hit");
      const owner = collections.find(c => c.id === hit.collection_id);
      const actions = node("div", "", "knowledge-hit-actions");
      const extra = node("details");
      extra.append(node("summary", "More actions"), calculate(hit.citation_id));
      if (owner?.can_publish && !owner.paused) extra.append(describe(hit));
      const proof = citation(hit.citation_id, article, null, sample, phrase);
      actions.append(proof, extra);
      const trail = node("div", "", "knowledge-trail");
      trail.append(icon("knowledge"), node("span", owner?.label || "Source"));
      const locator = displayLocator(hit);
      if (locator) trail.append(node("span", locator, "knowledge-locator"));
      if (hit.authority) trail.append(node("span", hit.authority, "knowledge-kind"));
      const preview = excerpt(hit.excerpt, phrase);
      preview.className = "knowledge-preview";
      const title = node("h3", hit.title);
      const dates = sourceDates(hit);
      const ref = "passage-" + (sample || hit.citation_id);
      title.id = ref;
      trail.id = ref + "-location";
      dates.id = ref + "-dates";
      article.setAttribute("aria-labelledby", title.id);
      article.append(title, trail, dates);
      markPrecedence(hit.precedence ? article : extra, hit);
      const marker = article.querySelector(".precedence-marker strong");
      if (marker) marker.id = ref + "-decision";
      proof.firstElementChild.setAttribute("aria-describedby", [title.id, trail.id, dates.id, marker?.id].filter(Boolean).join(" "));
      article.append(preview, actions);
      return article;
    }

    function citation(id, article, evidence = null, sample = null, phrase = "") {
      const origin = {};
      let reviewed;
      const panel = node("div", "", "knowledge-proof");
      const pending = node("small", "", "knowledge-check");
      pending.setAttribute("role", "status");
      const samePassage = (expected, latest) => latest &&
        ["citation_id", "collection_id", "generation", "binding", "revision", "digest", "excerpt"]
          .every(key => latest[key] === expected[key]) &&
        latest.precedence?.decision_id === expected.precedence?.decision_id;
      const changed = () => open(selected, "The source changed. Search again to check current results.", question.value, true);
      async function verifySource(trigger, use) {
        let failed = false;
        await run(async () => {
          trigger.after(pending);
          pending.classList.remove("failed");
          pending.textContent = "Checking source...";
          let current;
          try {
            if (sample && sample !== id) {
              const checked = await read("citations/" + sample + "/media");
              if (checked.citation_id !== id) return changed();
            }
            current = await read("citations/" + id, {headers: {"X-OpenEmployee-Source-Position": "include"}});
            // A readable quotation does not establish access to the other
            // passages behind a contextual answer.
            if (evidence && active() && article.isConnected) {
              const inputs = await read("evidence/" + evidence).catch(sourceError);
              if (!active() || !article.isConnected) return;
              if (!samePassage(current, inputs.find(hit => hit.citation_id === id))) return changed();
            }
          }
          catch (error) {
            failed = true;
            pending.classList.add("failed");
            pending.textContent = error.message;
            return;
          }
          pending.remove();
          if (active() && article.isConnected) return use(current);
        });
        if (failed && active() && trigger.isConnected && document.activeElement === document.body) {
          trigger.focus();
          pending.scrollIntoView({block:"nearest"});
        }
      }
      const showSource = button("Check source", () => verifySource(showSource, h => {
        // Closing the source keeps its assignment draft. A later read of the
        // same citation must not silently rebind it to a different decision.
        if (reviewed && !samePassage(reviewed, h)) return changed();
        reviewed = h;
        const detail = node("section");
        detail.tabIndex = -1;
        const metadata = node("details");
        const record = node("dl");
        const file = h.file;
        const location = file?.locations?.length === 1 ? file.locations[0] : null;
        const cell = location?.cell;
        const email = location?.email;
        const word = location?.docx;
        const slide = location?.pptx;
        const pdf = location?.pdf;
        const field = location?.json;
        const extracted = location?.extracted;
        const position = [];
        detail.append(node("h3", h.title), sourceDates(h));
        if (h.precedence) markPrecedence(detail, h);
        if (cell) {
          const where = node("p", "", "knowledge-place knowledge-cell");
          const sheet = node("bdi", cell.sheet);
          where.append(icon("board"), sheet, node("strong", cell.address));
          detail.append(where);
          position.push(["Cell", "Row " + cell.row + ", column " + cell.column]);
        } else if (field) {
          const where = node("p", "", "knowledge-place knowledge-json");
          where.append(icon("knowledge"), node("span", "Line " + field.line));
          const segments = field.pointer.split("/").slice(1);
          if (!segments.length) where.append(node("strong", "Root value"));
          for (const [i, part] of segments.entries()) {
            if (i) where.append("›");
            const label = node("bdi", part.replaceAll("~1","/").replaceAll("~0","~") || '""');
            if (i === segments.length - 1) {
              const key = node("strong");
              key.append(label);
              where.append(key);
            } else where.append(label);
          }
          detail.append(where);
          position.push(["Field path", field.pointer || "Root value"],
            ["In original file", "Bytes " + (field.start_byte + 1) + " to " + field.end_byte]);
        } else if (email) {
          const where = node("p", "", "knowledge-place knowledge-email");
          const fieldName = {body:"Plain text", html:"Formatted text", "Message-ID":"Message ID",
            "In-Reply-To":"In reply to"}[email.field] || email.field;
          const part = email.part.length ? "Part " + email.part.join(".") : "Email";
          where.append(icon("email"), node("span", part), node("strong", fieldName));
          detail.append(where);
          position.push(["In message", location.locator]);
        } else if (slide) {
          const where = node("p", "", "knowledge-place knowledge-slide");
          where.append(icon(slide.row ? "board" : "knowledge"), node("strong", "Slide " + slide.slide));
          if (slide.row) where.append(node("span", "Row " + slide.row + ", cell " + slide.cell));
          where.append(node("span", "Paragraph " + slide.paragraph));
          detail.append(where);
          position.push(["Slide file", "ppt/slides/slide" + slide.part + ".xml"],
            ["Shape ID", String(slide.shape_id)]);
        } else if (file?.format === "pptx") {
          detail.append(node("p", "This older import may include hidden content. Check the original presentation for slide order and visibility.", "import-notes"));
          position.push(["Earlier location", h.locator]);
        } else if (word) {
          const where = node("p", "", "knowledge-place knowledge-word");
          const place = word.table ? "Table " + word.table + ", row " + word.row + ", cell " + word.cell : "Document body";
          where.append(icon(word.table ? "board" : "knowledge"), node("span", place),
            node("strong", "Paragraph " + word.paragraph));
          detail.append(where);
          position.push(["In document", location.locator]);
        } else if (pdf) {
          const where = node("p", "", "knowledge-place knowledge-pdf");
          const lines = pdf.line ? "Scanned line " + pdf.line : pdf.start_line === pdf.end_line
            ? "Line " + pdf.start_line : "Lines " + pdf.start_line + " to " + pdf.end_line;
          where.append(icon("knowledge"), node("span", "PDF page " + pdf.page), node("strong", lines));
          if (pdf.line) {
            where.append(node("span", location.confidence_percent + "% OCR confidence"));
            position.push(["On page", "Block " + pdf.block + ", paragraph " + pdf.paragraph + ", line " + pdf.line]);
          }
          detail.append(where);
        } else if (extracted?.odf) {
          const where = node("p", "", "knowledge-place knowledge-odf");
          where.append(icon("knowledge"));
          if (extracted.odf.slide) where.append(node("strong", "Slide " + extracted.odf.slide));
          where.append(node("span", "Paragraph " + extracted.odf.paragraph));
          detail.append(where);
          position.push(["In document", h.locator]);
        } else if (["odt","odp"].includes(file?.format)) {
          detail.append(node("p", "This older import may include notes or hidden content. Check the original file before using this excerpt.", "import-notes"));
          position.push(["Earlier location", h.locator]);
        } else if (location?.time_ms) {
          const where = node("p", "", "knowledge-place knowledge-timing");
          where.append(node("span", "Machine transcript"), node("strong", location.time_ms.map(moment).join(" to ")));
          detail.append(where);
          position.push(["Recording", location.locator]);
        } else if (location?.region) {
          const where = node("p", "", "knowledge-place knowledge-scan");
          where.append(icon("knowledge"), node("strong", location.locator));
          if (location.confidence_percent != null) where.append(node("span", location.confidence_percent + "% OCR confidence"));
          detail.append(where);
        } else if (!extracted?.cells) {
          position.push(["Page or section", h.locator]);
        }
        if (location?.region) {
          const [x, y, width, height] = location.region;
          position.push(["Scan region", width + " × " + height + " pixels at x " + x + ", y " + y]);
        }
        if (extracted) {
          position.push(["Reviewed record", String(extracted.record)],
            ["Excerpt", "Bytes " + (extracted.start_byte + 1) + " to " + extracted.end_byte + " of the extracted record"]);
        }
        const span = cell || email || word || slide || pdf;
        if (span) {
          const unit = cell ? "cell" : word || slide ? "paragraph" : email ? "message section" : pdf.line ? "scanned line" : "page";
          position.push(["Excerpt", "Bytes " + (span.start_byte + 1) + " to " + span.end_byte + " of the extracted " + unit]);
        }
        for (const [label, value] of [["Record ID", h.external_id],
          ["Source type", h.authority], ...position,
          ...(file ? [["File type", file.format.toUpperCase()], ["File SHA-256", file.sha256]]
                   : [["Version", h.source_revision]]),
          ["Last observed", new Date(h.observed_at).toLocaleString()]]) {
          if (value) record.append(node("dt", label), node("dd", value));
        }
        metadata.append(node("summary", "Source details"), record);
        const quote = node("blockquote");
        const pattern = highlights(phrase);
        if (extracted?.cells) {
          const bytes = new TextEncoder().encode(h.excerpt);
          const decoder = new TextDecoder("utf-8", {fatal:true, ignoreBOM:true});
          const matches = [];
          let offset = 0;
          for (const [address, [start, end]] of Object.entries(extracted.cells).sort((a,b) => a[1][0] - b[1][0])) {
            const left = start - extracted.start_byte, right = end - extracted.start_byte;
            if (left < offset || right <= left || right > bytes.length) continue;
            quote.append(decoder.decode(bytes.subarray(offset, left)));
            const cell = node("span", "", "knowledge-row-value");
            cell.dataset.address = address;
            cell.title = address + " · Bytes " + (start + 1) + " to " + end;
            markText(cell, decoder.decode(bytes.subarray(left, right)), pattern);
            if (cell.querySelector("mark")) matches.push(address);
            quote.append(cell);
            offset = right;
          }
          quote.append(decoder.decode(bytes.subarray(offset)));
          const where = node("p", "", "knowledge-place knowledge-row");
          where.append(icon("board"), node("strong", h.locator));
          if (matches.length) where.append(node("span", "Matched " + matches.join(", ")));
          detail.append(where);
        } else markText(quote, h.excerpt, pattern);
        if (pdf) {
          quote.className = "knowledge-pdf-quote";
          quote.setAttribute("aria-label", "Excerpt from PDF page " + pdf.page);
        } else if (field) {
          quote.className = "knowledge-json-quote";
          quote.setAttribute("aria-label", "Excerpt from line " + field.line);
        } else if (slide) {
          quote.className = "knowledge-slide-quote";
          quote.setAttribute("aria-label", "Excerpt from slide " + slide.slide);
        } else if (location) {
          quote.className = "knowledge-source-quote";
          quote.setAttribute("aria-label", "Excerpt from " + h.locator);
        }
        detail.append(quote);
        if (file?.warnings?.length) {
          const notes = node("div", "", "import-notes");
          for (const warning of file.warnings) {
            notes.append(node("p", limitations[warning] || "Check the original for omitted content."));
          }
          detail.append(notes);
        }
        detail.append(metadata);
        async function openOriginal(event) {
          const trigger = event.currentTarget;
          if (busy || !active() || !trigger.isConnected) return;
          // Reserve a blank tab on the user gesture. Do not give it a
          // destination until both the citation and answer still check out.
          const tab = window.open("about:blank", "_blank");
          if (!tab || tab.closed) {
            trigger.after(pending);
            pending.classList.add("failed");
            pending.textContent = "Allow pop-ups for this site, then try again.";
            return;
          }
          tab.opener = null;
          const blank = tab.document;
          blank.title = "Checking source";
          blank.body.textContent = "Checking source access...";
          const stillBlank = () => {
            try { return !tab.closed && tab.document === blank; }
            catch { return false; } // The user navigated this tab elsewhere.
          };
          let opened = false;
          try {
            await verifySource(trigger, latest => {
              if (!samePassage(h, latest) || h.url !== latest.url) return changed();
              if (!stillBlank() || !trigger.isConnected) return;
              const link = blank.createElement("a");
              link.href = latest.url;
              link.rel = "noreferrer noopener";
              link.referrerPolicy = "no-referrer";
              link.click();
              opened = true;
            });
          } finally {
            if (!opened && stillBlank()) tab.close();
            if (active() && trigger.isConnected && document.activeElement === document.body) trigger.focus();
          }
        }
        const prepare = research => event => {
          const trigger = event.currentTarget;
          return verifySource(trigger, latest => {
            if (!samePassage(h, latest)) return changed();
            const recordId = h.external_id?.length <= 32 ? h.external_id : "";
            const decision = h.precedence?.status === "superseded" ? "Superseded passage"
              : h.precedence?.status === "governing" ? "Governing passage" : "";
            const title = [h.title, recordId, versionOf(h), decision].filter(Boolean).join(" / ");
            const handoff = evidence || article.classList.contains("knowledge-hit")
              ? suspend(trigger,research) : null;
            if (!handoff) desk();
            byId("assign").dispatchEvent(new CustomEvent("prepare-source", {detail:{id, title, research, handoff}}));
          });
        };
        function suspend(trigger,research) {
          // An answer can depend on passages other than the one being assigned.
          // For keyword search, keep only the checked passage, not its siblings.
          const saved = document.createDocumentFragment();
          if (evidence) saved.append(...results.childNodes);
          else saved.append(node("h2","Checked passage"),article,button("Back to search",() => question.focus(),"quiet"));
          results.replaceChildren();
          const validate = async () => {
            if (!active()) return false;
            try {
              const latest = evidence
                ? (await api("/knowledge/evidence/" + evidence)).find(hit => hit.citation_id === id)
                : await api("/knowledge/citations/" + id);
              return active() && samePassage(h, latest);
            } catch (error) {
              if ([401,403,404,409,410].includes(error.status)) return false;
              throw error;
            }
          };
          function resume(keep,invalid) {
            if (!active()) return;
            if (invalid) return changed();
            const check = () => run(async () => {
              results.replaceChildren();
              show("Checking the source...");
              try {
                const allowed = await validate();
                if (!active()) return;
                if (!allowed) return changed();
              } catch {
                if (!active()) return;
                const retry = button("Check source again",check);
                results.replaceChildren(retry);
                retry.focus();
                return "Reconnect to return to the source. Nothing was retried.";
              }
              if (keep) trigger.textContent = research ? "Continue research brief" : "Continue assignment";
              results.replaceChildren(saved);
              trigger.focus();
              trigger.scrollIntoView({block:"nearest"});
            });
            check();
          }
          return {origin, research, validate, resume};
        }
        const actions = node("div", "", "knowledge-prepare");
        if (h.url && URL.canParse(h.url)) {
          const url = new URL(h.url);
          if (url.protocol === "https:" && !url.username && !url.password) {
            actions.append(button("Open original", openOriginal));
          }
        }
        if (!article.classList.contains("knowledge-dispute")) {
          actions.append(button("Prepare assignment", prepare(false), ""),
            button("Prepare research brief", prepare(true)));
          if (h.origin === "published" && !h.url && ["reference", "procedure"].includes(h.authority)) {
            actions.append(corrections(h));
          }
        }
        actions.append(button("Close source", () => { panel.replaceChildren(showSource); showSource.focus(); }, "quiet"));
        detail.append(actions);
        panel.replaceChildren(detail);
        if (location && quote.scrollHeight > quote.clientHeight) quote.tabIndex = 0;
        detail.focus();
      }));
      panel.append(showSource);
      return panel;
    }

    function feedback(id, hits, revision = 0, current = null) {
      const labels = {
        helpful: "Helpful", incomplete: "Missing information",
        irrelevant: "Not relevant", outdated: "Out of date"
      };
      const details = node("details", "", "search-feedback");
      const title = node("summary");
      const actions = node("div");
      const controls = new Map();
      function render() {
        title.textContent = current ? "Your rating: " + labels[current] : "Rate this search";
        for (const [value, control] of controls) {
          if (value === "clear") control.hidden = !current;
          else control.setAttribute("aria-pressed", String(value === current));
        }
      }
      for (const [rating, label] of Object.entries({ ...labels, clear: "Clear rating" })) {
        if (!hits && !["incomplete", "clear"].includes(rating)) continue;
        const control = button(label, () => run(async () => {
          if (!details.isConnected || current === rating) return;
          const next = await send("history/" + id + "/feedback", { revision, rating }, "PUT");
          if (!active() || !details.isConnected) return;
          revision = next.revision;
          current = next.rating;
          render();
          return current ? "Search rating saved." : "Search rating cleared.";
        }).then(() => {
          if (active() && details.isConnected && !busy) {
            (control.hidden ? title : control).focus();
          }
        }));
        controls.set(rating, control);
        actions.append(control);
      }
      details.append(title, node("p", "Only your rating is added to search history. It does not save the search phrase."), actions);
      render();
      return details;
    }

    async function history(before) {
      const rows = await read("history" + (before ? "?before=" + before : ""));
      if (!active()) return;
      results.replaceChildren(node("h2", "Search history"), node("p", "Only phrases you chose to save and can still access appear here."));
      if (!rows.length) results.append(node("p", "No earlier searches."));
      for (const row of rows) {
        const label = collections.find(c => c.id === row.collection_id)?.label;
        const item = node("article", "", "knowledge-history");
        item.append(node("small", new Date(row.at).toLocaleString()),
          node("strong", label || (row.collection_id ? "Unavailable collection" : "All published collections")),
          node("small", row.hits + (row.hits === 1 ? " result" : " results") + " in " + row.elapsed_ms + " ms"));
        if (row.query) item.append(node("p", row.query));
        if (row.feedback_revision != null) item.append(feedback(row.id, row.hits, row.feedback_revision, row.feedback));
        results.append(item);
      }
      if (rows.length === 50) results.append(button("Earlier searches", () => run(() => history(rows.at(-1).id))));
      results.focus();
    }

    function publication() {
      const block = node("details");
      const title = input(true, 512), identifier = input(true, 512), version = input(), location = input();
      const revision = input(), body = node("textarea"), kind = node("select");
      body.rows = 6;
      body.required = true;
      revision.type = "number";
      revision.min = "0";
      revision.value = "0";
      for (const kindName of ["reference", "record", "procedure", "communication"]) {
        kind.append(option(kindName, kindName[0].toUpperCase() + kindName.slice(1)));
      }
      const publish = form(async () => {
        const receipt = await send("collections/" + selected + "/documents", {
          expected_revision: Number(revision.value),
          document: { external_id: identifier.value.trim(), title: title.value.trim(),
            authority: kind.value, source_revision: version.value.trim(),
            records: [{ locator: location.value.trim(), text: body.value }] }
        });
        if (!active()) return;
        revision.value = receipt.revision;
        version.value = "";
        block.open = false;
        question.value = identifier.value.trim();
        question.setCustomValidity("");
        save.checked = false;
        question.focus();
        return "Published revision " + receipt.revision + ". Search to check the new passage.";
      });
      publish.append(field("Record ID", identifier), field("Title", title), field("Source version", version),
        field("Current revision (0 for new)", revision), field("Source type", kind),
        field("Page or section", location), field("Text to publish", body), button("Publish text", null, ""));
      block.append(node("summary", "Publish a record"), node("p",
        "Publish only material this collection can share. Members will be able to read this version."), publish);
      side.append(block);
    }

  }
  return { clear, open };
}
