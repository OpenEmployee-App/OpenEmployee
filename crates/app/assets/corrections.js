// A reviewer always retrieves the current server-computed comparison.
// The browser never submits a replacement document or a publisher identity.
export function correctionDesk({ results, source, side, node, button, input, field, option,
  form, run, active, read, send, citation }) {
  const link = (label, fn) => button(label, () => run(fn));
  const when = value => new Date(value).toLocaleString();
  if (source?.origin === "published" && !source.paused) {
    side.append(link("Review corrections", () => open(source.id)));
  }
  return hit => link("Suggest correction", () => open(hit.collection_id, hit.citation_id));

  async function open(collection, target, preferred) {
    const base = "collections/" + collection + "/corrections";
    const { items } = await read(base);
    if (!active()) return;
    const box = node("section", "", "correction-desk"), picker = node("select"), holder = node("div");
    results.replaceChildren(box);
    box.append(node("h2", target ? "Suggest a correction" : "Knowledge corrections"));
    if (!items.length) {
      box.append(node("p", "You need to manage a supervised or autonomous worker with access to this collection. Paused workers are unavailable."));
      results.focus();
      return;
    }
    for (const seat of items) picker.add(option(seat.id, seat.name + " / " + seat.mode));
    if (items.some(s => s.id === preferred)) picker.value = preferred;
    picker.onchange = () => run(reload);
    box.append(field("Responsible worker", picker), holder);
    await reload();
    if (active() && box.isConnected) results.focus();

    async function reload(before) {
      const seat = picker.value, path = base + "/" + seat;
      holder.replaceChildren();
      const state = await read(path + (before ? "?before=" + before : target ? "?target=" + target : ""));
      if (!active() || !box.isConnected || picker.value !== seat) return;
      const ready = () => active() && holder.isConnected && picker.value === seat;
      const back = () => open(collection, undefined, seat);
      const details = node("div");
      if (state.target) {
        compose(state, path, details, ready, back);
        if (state.can_authorize && state.target.authority === "reference") {
          routine(state.target, collection, path, details, ready, back);
        }
      }
      holder.append(details);
      const rule = state.term_rule;
      if (rule) {
        holder.append(node("h3", rule.max_publications > 1 ? "Recurring term refresh" : "One-time term refresh"),
          node("small", rule.state + " / " + (rule.ended_at ? "Ended " + when(rule.ended_at) : "Expires " + when(rule.expires_at))));
        if (rule.max_publications > 1) holder.append(node("p", rule.published + " of " + rule.max_publications + " changes published."));
        if (state.can_authorize && rule.state === "authorized") {
          if (rule.max_publications > 1) {
            const change = node("section");
            const usePath = path + "/term-rules/" + rule.id;
            holder.append(link("Check next term change", async () => {
              change.replaceChildren();
              let view;
              try { view = await read(usePath); }
              catch (error) {
                if (![403,404,409,422].includes(error.status)) throw error;
                if (ready()) change.append(node("p", "No eligible change. Check the next source revision and your original sign-in, or revoke this rule."));
                return;
              }
              if (!ready() || !change.isConnected) return;
              const heading = node("h3", view.term);
              heading.tabIndex = -1;
              change.append(heading, node("small", view.target + " / Revision " + view.target_revision +
                " / Source: " + view.source + " / Revision " + view.source_revision),
                comparison(view.previous, view.next),
                node("p", "This updates the worker's handbook term and publishes the reference to this collection."),
                link("Approve term and publish", async () => {
                  if (!ready() || !change.isConnected) return;
                  change.replaceChildren();
                  try { await send(usePath, {digest:view.digest}); }
                  catch {
                    if (ready()) change.append(node("p", "Publication not confirmed. Refresh suggestions to check the saved count."));
                    return;
                  }
                  if (ready()) await back();
                }));
              heading.focus();
            }), change);
          }
          holder.append(link("Revoke term refresh", async () => {
            await send(path + "/term-rules/" + rule.id, null, "DELETE");
            if (ready()) await back();
            return "Term refresh revoked.";
          }));
        }
      }
      holder.append(node("h3", "Recent suggestions"), link("Refresh suggestions", back));
      if (!state.items.length) holder.append(node("p", "No recent suggestions for this worker and access scope. Check a procedure or reference in search to suggest a change."));
      for (const item of state.items) {
        const line = node("article");
        if (item.title) line.append(node("strong", item.title + " / " + item.locator));
        const kind = item.independent ? item.assigned_to_me ? "For your review" : "Named reviewer" :
          item.routine ? "Term refresh" : "Handbook";
        line.append(node("small", [when(item.created_at), item.state, kind,
          item.publication ? "Revision " + item.publication.revision : ""].filter(Boolean).join(" / ")));
        if (item.state === "pending") line.append(link("Review correction " + item.id.slice(0, 8),
          () => inspect(path, item.id, holder, ready, back)));
        if (item.state === "resubmit" && item.target) {
          line.append(node("p", "The original approval roles could not be confirmed. Check the current text and evidence again."),
            link("Start a new suggestion", () => open(collection, item.target, seat)));
        }
        holder.append(line);
      }
      if (state.next_before) holder.append(link("Older suggestions", () => reload(state.next_before)));
    }
  }

  function reviewerChoice(parent, path, ready) {
    const mode = node("select"), block = node("fieldset", "", "correction-choice");
    mode.add(option("", "Any authorized publisher"));
    mode.add(option("one", "Only a reviewer I select"));
    const query = input(false, 160), picker = node("select"), until = input();
    const note = node("small"), hint = node("small"), search = node("div", "", "correction-lookup");
    note.setAttribute("role", "status");
    Object.assign(until, {type:"datetime-local", step:60});
    picker.required = true;
    let people = [];
    const reset = () => {
      people = [];
      picker.replaceChildren(option("", "Choose a reviewer"));
      until.value = hint.textContent = note.textContent = "";
    };
    const find = async () => {
      reset();
      const text = query.value.trim();
      let data;
      await run(async () => {
        data = await read(path + "/independent?query=" + encodeURIComponent(text));
      });
      if (!data) return;
      if (!ready() || !block.isConnected || text !== query.value.trim() || !mode.value) return;
      people = data.items;
      search.hidden = !text && !data.more && people.length > 0;
      for (const row of people) {
        const namesake = data.more || people.some(p => p.id !== row.id && p.name === row.name);
        picker.add(option(row.id, namesake ? row.name + " / " + row.id.slice(0, 8) : row.name));
      }
      note.textContent = data.more ? "Showing 25 people. Search by name to narrow the list." :
        people.length ? "" : "No matching publisher manages this employee.";
      (people.length ? picker : query).focus();
    };
    const minute = time => new Date(time - new Date(time).getTimezoneOffset() * 60000).toISOString().slice(0, 16);
    query.oninput = reset;
    query.onkeydown = event => {
      if (event.key === "Enter") { event.preventDefault(); find(); }
    };
    picker.onchange = () => {
      const person = people.find(row => row.id === picker.value);
      until.value = hint.textContent = "";
      if (!person) return;
      const last = Math.min(Date.parse(person.until), Date.now() + 7 * 86400000);
      until.max = minute(last);
      until.value = minute(Math.min(last, Date.now() + 3600000));
      hint.textContent = "Only " + person.name + " can publish. Your sign-in must still be valid.";
    };
    search.append(field("Find a publisher", query), button("Find reviewers", find));
    block.append(node("legend", "Independent review"), search, note, field("Reviewer", picker),
      field("Review by (" + Intl.DateTimeFormat().resolvedOptions().timeZone + ")", until), hint);
    block.disabled = block.hidden = true;
    mode.onchange = () => {
      block.disabled = block.hidden = !mode.value;
      search.hidden = false;
      reset();
      if (mode.value) find();
    };
    parent.append(field("Who can publish this change?", mode), block);
    return () => {
      if (!mode.value) return null;
      const person = people.find(row => row.id === picker.value);
      if (!person) throw new Error("Choose a reviewer before saving.");
      const expiry = Date.parse(until.value);
      if (!Number.isFinite(expiry) || expiry <= Date.now() || minute(expiry) !== until.value) {
        throw new Error("Choose a future review deadline in your local time.");
      }
      return {reviewer:person.id, selection:person.selection, expires_at:new Date(expiry).toISOString()};
    };
  }

  function compose(state, path, holder, ready, back) {
    const { target, handbook } = state;
    holder.append(node("h3", target.title), node("small", target.locator + " / Revision " + target.revision),
      node("blockquote", target.text));
    if (!handbook?.entries.length || !handbook.evidence.length) {
      holder.append(node("p", "Approve a handbook entry with independent evidence in this collection first. All handbook sources must be current and in the same collection."));
      return;
    }
    const entry = node("select"), evidence = node("select");
    const previous = node("textarea"), proposed = node("textarea");
    const text = node("blockquote"), proof = node("blockquote");
    for (const item of handbook.entries) entry.add(option(item.index, item.title + " / " + item.section));
    for (const record of handbook.evidence) evidence.add(option(record.citation_id, record.title + " / " + record.locator + " / " + record.source_revision));
    Object.assign(previous, { value: target.text, required: true, rows: 4, maxLength: 4096 });
    Object.assign(proposed, { required: true, rows: 4, maxLength: 3200 });
    const prepare = () => {
      text.textContent = handbook.entries[entry.selectedIndex].guidance;
      proof.textContent = handbook.evidence[evidence.selectedIndex].excerpt;
      proposed.value = proof.textContent.includes(text.textContent) ? text.textContent
        : text.textContent.includes(proof.textContent) ? proof.textContent : "";
    };
    entry.onchange = evidence.onchange = prepare;
    prepare();
    let request, requestId;
    const editor = form(async () => {
      if (!ready()) return;
      const change = { target: target.citation_id, handbook_revision: handbook.revision,
        entry: Number(entry.value), evidence: evidence.value, before: previous.value, after: proposed.value };
      if (!change.before.trim() || change.before === change.after || !target.text.includes(change.before)) {
        throw new Error("Select the exact wording to replace in the current passage.");
      }
      if (!text.textContent.includes(change.after) || !proof.textContent.includes(change.after)) {
        throw new Error("Use exact wording present in both the approved entry and its evidence.");
      }
      const review = selected();
      const body = JSON.stringify({change, review});
      if (body !== request) { request = body; requestId = crypto.randomUUID(); }
      const proposal = {...change, id:requestId};
      const result = review ? await send(path + "/independent", {proposal, ...review}) : await send(path, proposal);
      if (ready()) await inspect(path, result.id, holder, ready, back);
      return "Suggestion saved. Publication requires a separate decision.";
    });
    editor.append(field("Approved handbook entry / v" + handbook.revision, entry), text,
      field("Supporting passage", evidence), proof,
      node("p", "Replace one unique phrase in the selected passage. Use wording from both the handbook and its source."),
      field("Exact text to replace", previous), field("Replacement text", proposed));
    const selected = state.can_assign_reviewer ? reviewerChoice(editor, path, ready) : () => null;
    editor.append(button("Save suggestion", null, ""));
    holder.append(editor);
  }

  function comparison(previous, proposed, change) {
    const grid = node("div", "", "correction-compare");
    let start = 0, end = 0;
    const a = Array.from(previous), b = Array.from(proposed);
    if (change) {
      start = change.start;
      end = a.length - start - Array.from(change.before).length;
    } else {
      while (start < a.length && start < b.length && a[start] === b[start]) start++;
      while (end < a.length - start && end < b.length - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++;
    }
    for (const [label, value] of [["Before", a], ["After", b]]) {
      const column = node("div"), body = node("p");
      body.append(value.slice(0, start).join(""), node("mark", value.slice(start, value.length - end).join("")),
        value.slice(value.length - end).join(""));
      column.append(node("strong", label), body);
      grid.append(column);
    }
    return grid;
  }

  async function inspect(path, id, holder, ready, back) {
    const reviewPath = path + "/drafts/" + id;
    holder.replaceChildren(link("All suggestions", back));
    const item = await read(reviewPath);
    if (!ready()) return;
    const draft = item.review, proof = draft.evidence, assigned = item.independent;
    const panel = node("article"), heading = node("h3", draft.title);
    heading.tabIndex = -1;
    panel.append(heading, node("small", [draft.external_id, draft.locator, draft.source_revision,
      "Revision " + draft.revision].join(" / ")));
    if (assigned) panel.append(node("strong", assigned.assigned_to_me ?
      "Requested by " + assigned.author + " for your review" : "Waiting for " + assigned.name));
    panel.append(node("small", (assigned ? "" : "Suggested by " + item.proposed_by + " / ") +
      "Expires " + when(item.expires_at)), comparison(draft.previous, draft.proposed, draft.change),
      node("h3", "Why this change"), node("small", draft.entry.title + " / Handbook v" + draft.handbook_revision),
      node("blockquote", draft.entry.guidance), node("small", proof.title + " / " + proof.locator + " / " + proof.source_revision),
      node("blockquote", proof.excerpt), citation(proof.citation_id, panel));
    const decide = publish => link(publish ? "Publish this exact change" : "Dismiss suggestion", async () => {
      if (!ready()) return;
      let result;
      try { result = await send(reviewPath, { digest: item.digest, publish }); }
      catch (error) {
        if (!ready()) return;
        const stale = [401,403,404,409,410].includes(error.status);
        const notice = node("p", stale ? "The suggestion or your access changed. Check the latest version." :
          "The decision was not confirmed. Check the saved status before trying again.");
        notice.tabIndex = -1;
        holder.replaceChildren(notice, link("Check saved status", back));
        notice.focus();
        return;
      }
      if (ready()) await back();
      return publish ? "Published and verified revision " + result.publication.revision + "." : "Suggestion dismissed.";
    });
    if (item.can_publish) panel.append(node("p", "Publishing replaces the current record for every reader of this collection. Earlier citations will no longer resolve."), decide(true));
    else if (!assigned) panel.append(node("p", "A worker manager with publication rights must confirm this change."));
    if (item.can_dismiss) panel.append(decide(false));
    holder.append(panel);
    heading.focus();
  }

  function routine(target, collection, path, holder, ready, back) {
    const panel = node("details"), lookup = input(true, 512), until = input();
    const limit = node("select");
    limit.add(option("1", "Once"));
    for (const n of [2, 3, 4, 5]) limit.add(option(String(n), "Up to " + n + " changes"));
    Object.assign(until, { type: "datetime-local", step: 1, value: new Date(Date.now() + 86400000).toISOString().slice(0, 19) });
    const matches = node("div"), preview = node("section");
    let revision = 0;
    const reset = () => { revision++; preview.replaceChildren(); };
    lookup.oninput = () => { reset(); matches.replaceChildren(); };
    until.oninput = limit.onchange = reset;
    const find = form(async () => {
      reset();
      matches.replaceChildren();
      const query = lookup.value.trim();
      const hits = await send("search", { query, collection_id: collection, limit: 20 });
      if (!ready() || query !== lookup.value.trim()) return;
      for (const h of hits.filter(h => h.authority === "record" && h.locator === target.locator)) {
        const row = node("article");
        row.append(node("strong", h.title), node("small", h.external_id + " / " + h.locator + " / " + h.source_revision),
          node("blockquote", h.excerpt), link("Preview this value", async () => {
            reset();
            if (!ready() || !until.reportValidity()) return;
            const date = until.value, version = revision, count = Number(limit.value);
            const data = await send(path + "/term-preview", { id: crypto.randomUUID(),
              max_publications: count, target: target.citation_id, evidence: h.citation_id,
              expires_at: new Date(date + "Z").toISOString() });
            if (!ready() || version !== revision || !row.isConnected || count !== data.max_publications) return;
            const explanation = count > 1
              ? "This field can switch between these two values up to " + count + " times. Approve each change here in the same session. The first creates a dedicated handbook term. Later changes need the next version of the same record. Other handbook edits end the rule."
              : "The next handbook approval can publish this exact value once. It must include a new, matching Term entry with only the selected record as evidence. Other edits cancel the authorization.";
            preview.append(node("h3", data.term), node("small", target.title + " / Revision " + data.target_revision + " / Source: " + h.title + " / Revision " + data.source_revision),
              comparison(data.before, data.after), node("p", explanation),
              node("small", "Expires " + when(data.rule.expires_at)),
              node("small", "Evidence citation for the handbook: " + h.citation_id),
              link(count === 1 ? "Authorize one term refresh" : "Authorize up to " + count + " changes", async () => {
                if (!ready() || version !== revision || !row.isConnected) return;
                await send(path + "/term-rules", { rule: data.rule, digest: data.digest });
                if (ready()) await back();
                return "Term refresh authorized until " + when(data.rule.expires_at) + ".";
              }));
          }));
        matches.append(row);
      }
      if (!matches.children.length) matches.append(node("p", "No records with this field name. Check the source ID and section name."));
    });
    find.append(field("Find source record", lookup), field("Publication limit", limit),
      field("Authorization expires / UTC", until), button("Find matching values", null, ""));
    panel.append(node("summary", "Set up a term refresh"),
      node("p", "Match one short reference value to a separate record with the same field name. Each change needs a handbook approval. Maximum duration: seven days."),
      find, matches, preview);
    holder.append(panel);
  }
}
