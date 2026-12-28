// Keep graph selections local to the current Knowledge view and identity.
export function organizationDesk({ heading, results, collections, source, node, button, input, api,
  field, option, form, run, active, read, send, citation }) {
  const kinds = ["employee", "worker", "department", "customer", "vendor", "project",
    "application", "document", "agreement", "responsibility", "dependency", "term"];
  const collection = claim => collections.find(c => c.id === claim.collection_id);
  const editable = claim => {
    const c = collection(claim);
    return c?.can_publish && !c.paused && (!claim.verified || c.owned);
  };
  const claimPath = id => "collections/" + id + "/organization/";
  const title = value => value[0].toUpperCase() + value.slice(1);
  const action = (text, fn) => button(text, () => run(fn));
  const label = record => record.verified ? "Verified by owner" : "Inferred";
  function reason(record) {
    const match = record.matched_by;
    if (match?.field === "identifier") return "Stable identifier";
    if (match?.field === "name") return "Current name";
    const alias = match?.alias;
    if (!alias) return "";
    const kind = alias.kind === "historical" ? "Former name" : title(alias.kind);
    return kind + (alias.language ? " (" + alias.language + ")" : "") + ": " + alias.name;
  }
  const choices = values => {
    const select = node("select");
    for (const v of values) select.append(option(v, title(v)));
    return select;
  };
  const note = node("p", "Follow the cited records to check people, terms and responsibilities. A relationship never grants permission.");
  const nav = button("People & relationships", () => find());
  heading.append(nav);
  const canReview = (source ? [source] : collections).some(c =>
    c.owned && c.can_publish && !c.paused && c.origin === "published");
  const openReviews = () => action("Review relationships", () => reviews());

  function find() {
    const head = node("div","","org-heading");
    head.append(node("h2","People & relationships"),node("small",source?.label || "All readable collections"));
    if (canReview) head.append(openReviews());
    results.replaceChildren(head);
    finder(results);
  }

  async function reviews(cursors = [null]) {
    const list = node("div", "", "org-reviews");
    const head = node("div", "", "org-heading");
    const heading = node("h2", "Review relationships");
    head.append(heading, button("Back to search", find));
    list.append(head);
    results.replaceChildren(list);
    const query = new URLSearchParams();
    if (source) query.set("collection_id", source.id);
    if (cursors.at(-1)) query.set("before", cursors.at(-1));
    const path = "/knowledge/organization/reviews?" + query;
    const visible = () => active() && list.isConnected;
    let tag;
    const page = await api(path, {}, headers => { tag = headers.get("ETag"); });
    async function current() {
      if (!visible()) return false;
      try {
        if (tag) {
          await api(path, {method:"HEAD", headers:{"If-Match":tag}});
          return visible();
        }
      } catch (error) {
        if (!visible()) return false;
      }
      const reload = action("Reload relationships", () => reviews(cursors));
      list.replaceChildren(head, node("p", "The records could not be confirmed. Reload to see current relationships."), reload);
      reload.focus();
      return false;
    }
    if (!await current()) return;
    list.append(node("small", source?.label || "Collections you own"));
    if (page.next_before || cursors.length > 1) {
      const pages = node("div", "", "org-pages");
      pages.append(node("small", "Page " + cursors.length));
      if (cursors.length > 1) pages.append(action("Previous", () => reviews(cursors.slice(0, -1))));
      if (page.next_before) pages.append(action("Next", () => reviews([...cursors, page.next_before])));
      list.append(pages);
    }
    if (!page.items.length) list.append(node("p", "No relationships to review here."));
    for (const row of page.items) {
      const item = node("article", "", "org-review");
      const changed = row.from.changed || row.to.changed;
      const status = node("span", changed ? "Record changed" : "Inferred", "org-inferred");
      const summary = node("header");
      summary.append(status, node("small", collection(row)?.label || "Relationship evidence"));
      const records = node("div", "", "org-pair");
      for (const record of [row.from, row.to]) {
        const identity = node("div");
        const name = node("bdi", record.name);
        const key = node("small");
        key.append(node("bdi", record.external_key), node("span", title(record.kind)));
        identity.append(name, key);
        if (record.changed) identity.append(node("small", "Updated", "org-updated"));
        records.append(identity);
        if (record === row.from) records.append(node("bdi", row.kind, "org-direction"));
      }
      const open = action("Review", async () => {
        if (await current()) inspect(row, cursors);
      });
      open.setAttribute("aria-label", "Review " + row.from.external_key + " to " + row.to.external_key);
      item.append(summary, records, open);
      list.append(item);
    }
    heading.tabIndex = -1;
    heading.focus();
  }

  function inspect(row, cursors) {
    const page = node("div", "", "org-reviews");
    const head = node("div", "", "org-heading");
    const titleEl = node("h2", "Review relationship");
    head.append(titleEl, action("Back to reviews", () => reviews(cursors)));
    page.append(head);
    const changed = row.from.changed || row.to.changed;
    page.append(node("p", changed
      ? "A record changed. This relationship is hidden until you verify it again."
      : "This relationship is an inference. Check the evidence before verifying it."));
    function section(label, name, detail, id, updated) {
      const block = node("section", "", "org-review-source");
      const category = node("small", label);
      if (updated) category.append(node("span", "Updated", "org-updated"));
      const heading = node("h3", name);
      heading.dir = "auto";
      block.append(category, heading, detail, citation(id, block));
      page.append(block);
    }
    function endpoint(label, record) {
      const detail = node("small", "", "org-origin");
      detail.append(node("bdi", record.external_key), node("span", title(record.kind)),
        node("bdi", collection(record)?.label || "Source"), node("span", record.verified ? "Verified" : "Inferred"));
      section(label, record.name, detail, record.citation_id, record.changed);
    }
    endpoint("From", row.from);
    section("Relationship", row.kind, node("small", collection(row)?.label || "Source"), row.citation_id);
    endpoint("To", row.to);
    async function decide(action) {
      try {
        await send(claimPath(row.collection_id) + "relations/" + row.id + "/review", {
          action, expected_revision:row.revision, from_revision:row.from.revision, to_revision:row.to.revision
        });
      } catch (error) {
        if (!active() || !page.isConnected) return;
        if (![403,404,409].includes(error.status)) throw error;
        await reviews();
        return "Decision not saved. Check the current records and evidence again.";
      }
      if (!active() || !page.isConnected) return;
      await reviews();
      return action === "verify" ? "Relationship verified." : "Relationship retired. Both records are still available.";
    }
    const controls = node("div", "", "org-decide");
    if (row.from.verified && row.to.verified) {
      controls.append(button("Verify relationship", () => run(() => decide("verify")), ""));
    } else {
      controls.append(node("p", "Verify both records first."));
    }
    const retire = node("details");
    retire.append(node("summary", "Retire relationship"),
      node("p", "Remove this relationship and keep both records."),
      action("Confirm retirement", () => decide("retire")));
    controls.append(retire);
    page.append(controls);
    results.replaceChildren(page);
    titleEl.tabIndex = -1;
    titleEl.focus();
  }

  function finder(host, from, choose) {
    const query = input(true, 512), kind = choices(kinds), list = node("div");
    let version = 0;
    query.type = "search";
    query.oninput = kind.onchange = () => { version++; list.replaceChildren(); };
    kind.prepend(option("", "All types"));
    kind.value = "";
    const search = form(() => page(),"org-search");
    search.append(field(choose ? "Related name or identifier" : "Name, alias or identifier", query),
      field("Type of record", kind), button(choose ? "Find related record" : "Find records",null,""));
    host.append(search, list);
    query.focus();
    async function page(cursors = [undefined]) {
      const term = query.value.trim(), filter = kind.value, ticket = ++version;
      list.replaceChildren();
      const rows = await send("organization/resolve", {
        query:term, before:cursors.at(-1), kind:filter || null, collection_id:choose ? null : source?.id || null
      });
      if (!active() || !list.isConnected || ticket !== version) return;
      const entries = rows.filter(e => e.id !== from?.id);
      if (!entries.length) list.append(node("p", choose ? "No other matching records." : "No matching records in this scope."));
      if (entries[0]?.ambiguous) list.append(node("p",
        "More than one record matches. Compare identifiers and sources.", "notice"));
      const next = rows.at(-1)?.next_before;
      if (next || cursors.length > 1) {
        // Keep page boundaries only. Going back must recheck the reader.
        const pages = node("div","","org-pages");
        const turn = (label, history) => {
          const b = action(label, () => page(history));
          b.setAttribute("aria-label", label + (choose ? " related records" : " records"));
          return b;
        };
        pages.append(node("small","Page " + cursors.length));
        if (cursors.length > 1) pages.append(turn("Previous", cursors.slice(0, -1)));
        if (next) pages.append(turn("Next", [...cursors, next]));
        list.append(pages);
      }
      for (const e of entries) list.append(card(e, false, choose));
      const target = list.querySelector("p, h3");
      target.tabIndex = -1;
      target.focus();
    }
  }

  function card(e, root = false, choose) {
    const art = node("article", "", "org-card");
    const why = reason(e);
    const origin = collection(e)?.label || "Source";
    if (why) {
      art.classList.add("org-match");
      const head = node("header");
      const name = node("h3",e.name);
      name.dir = "auto";
      head.append(name,node("span",label(e),e.verified ? "org-verified" : "org-inferred"));
      const source = node("small","","org-origin");
      source.append(node("bdi",e.external_key),node("span",title(e.kind)),node("bdi",origin));
      art.append(head,source,node("p",why));
    } else {
      art.append(node("small",title(e.kind) + " / " + label(e) + " / " + origin),
        node("h3",e.name),node("small",e.external_key + " / revision " + e.revision));
    }
    if (e.aliases.length && !(e.aliases.length === 1 && e.matched_by?.alias)) {
      const aliases = node("dl");
      for (const alias of e.aliases) {
        aliases.append(node("dt", title(alias.kind) + (alias.language ? " / " + alias.language : "")), node("dd", alias.name));
      }
      if (why) {
        const names = node("details");
        names.append(node("summary","All aliases (" + e.aliases.length + ")"),aliases);
        art.append(names);
      } else art.append(aliases);
    }
    art.append(citation(e.citation_id, art));
    if (choose) {
      art.classList.add("org-pick");
      art.append(button("Choose record", () => choose(e)));
      return art;
    }
    if (!root) art.append(action("View relationships", () => detail(e.id)));
    if (editable(e)) {
      art.append(button("Edit record", () => editEntity(e)), retire(e, "entity", e.id));
    }
    return art;
  }

  function retire(record, kind, origin) {
    const block = node("details");
    block.append(node("summary", "Retire " + (kind === "entity" ? "record" : "relationship")),
      node("p", kind === "entity" ? "This will also hide all its relationships." : "The two records will remain available."),
      action("Confirm retirement", async () => {
        await send(claimPath(record.collection_id) + kind + "/" + record.id + "?revision=" + record.revision, null, "DELETE");
        if (!active()) return;
        if (kind === "entity") find();
        else await detail(origin);
        return "Retired.";
      }));
    return block;
  }

  async function detail(id, before) {
    results.replaceChildren();
    const page = await read("organization/entities/" + id + (before ? "?before=" + before : ""));
    if (!active()) return;
    const e = page.entity;
    results.replaceChildren(node("h2", "People & relationships"), note, card(e, true));
    if (collections.some(c => c.can_publish && !c.paused)) {
      results.append(button("Add relationship", () => editRelation(e)));
    }
    if (canReview) results.append(openReviews());
    if (!page.relations.length) results.append(node("p", "No further relationships visible."));
    for (const r of page.relations) {
      const line = node("section", "", "org-link");
      const from = r.outgoing ? e : r.other, to = r.outgoing ? r.other : e;
      line.append(node("small", label(r) + " relationship"),
        node("h3", from.name + " / " + r.kind + " / " + to.name), citation(r.citation_id, line));
      if (editable(r)) {
        line.append(button("Edit relationship", () => editRelation(from, to, r)), retire(r, "relation", id));
      }
      line.append(card(r.other));
      results.append(line);
    }
    if (page.relations.length === 50) {
      results.append(action("Next relationships", () => detail(id, page.relations.at(-1).id)));
    }
    results.focus();
  }

  function evidence(c, claim, after, discard) {
    const panel = node("section"), q = input(true, 512), list = node("div");
    let version = 0;
    q.type = "search";
    q.oninput = () => { version++; list.replaceChildren(); discard?.(); };
    const search = form(async () => {
      const ticket = ++version;
      list.replaceChildren();
      discard?.();
      const matches = await send("search", { query:q.value.trim(), collection_id:c.id });
      if (!active() || !list.isConnected || ticket !== version) return;
      if (!matches.length) list.append(node("p", "No matching evidence."));
      for (const hit of matches) {
        const art = node("article");
        art.append(node("h3", hit.title), node("small", hit.external_id + " / " + hit.locator),
          node("p", hit.excerpt), button("Use this passage", () => after(c, hit.citation_id)));
        list.append(art);
      }
    });
    search.append(field("Search for evidence in " + c.label, q), button("Find evidence"));
    panel.append(search, list);
    if (claim) panel.prepend(button("Keep current evidence", () => after(c, claim.citation_id)));
    return panel;
  }

  function attest(c, claim) {
    const checkbox = input(false);
    checkbox.type = "checkbox";
    checkbox.checked = !!claim?.verified;
    const control = field("Verify against this source as collection owner", checkbox);
    if (!c.owned) control.hidden = true;
    return { checkbox, control };
  }

  function editEntity(e, hit) {
    const c = collection(e || hit), key = input(true, 256), name = input(true, 256);
    const kind = choices(kinds), aliases = node("div"), rows = [], proof = node("div");
    const verified = attest(c, e);
    let citationId = e?.citation_id || hit.citation_id;
    key.value = e?.external_key || "";
    name.value = e?.name || "";
    kind.value = e?.kind || "project";
    key.disabled = kind.disabled = !!e;
    function add(alias = {}) {
      const row = node("fieldset"), text = input(true, 256), language = input(false, 35);
      const type = choices(["alternate", "historical", "translation", "abbreviation"]);
      type.value = alias.kind || "alternate";
      text.value = alias.name || "";
      language.value = alias.language || "";
      type.onchange = () => { language.required = type.value === "translation"; };
      type.onchange();
      row.append(field("Alias", text), field("Alias type", type), field("Language code", language),
        button("Remove alias", () => row.remove()));
      rows.push({ row, text, type, language });
      aliases.append(row);
      if (row.isConnected) text.focus();
    }
    for (const alias of e?.aliases || []) add(alias);
    const id = e?.id || crypto.randomUUID();
    let replacement = null;
    const submit = button("Save record", null, "");
    const save = form(async () => {
      const record = replacement || e;
      const updated = await send(claimPath(c.id) + "entities", { id:record?.id || id, expected_revision:record?.revision || 0,
        name:name.value.trim(), external_key:key.value.trim(), kind:kind.value,
        aliases:rows.filter(r => r.row.isConnected).map(r => ({ name:r.text.value.trim(), kind:r.type.value,
          language:r.language.value.trim() || null })), verified:verified.checkbox.checked, citation_id:citationId }, "PUT");
      if (active()) await detail(updated.id);
      return "Record saved.";
    }, "org-editor");
    proof.replaceChildren(citation(citationId, proof));
    const change = button("Choose a different source", () => {
      proof.replaceChildren(evidence(c, e, (_, id) => {
        citationId = id;
        verified.checkbox.checked = false;
        proof.replaceChildren(citation(id, proof));
      }));
    });
    const identity = node("div", "", "org-identity");
    identity.append(field("Record type", kind), field("Stable identifier", key));
    save.append(identity);
    if (!e && c.owned) {
      const earlier = node("details"), status = node("p", "", "notice");
      status.setAttribute("role", "status");
      const cancel = button("Cancel update", () => {
        replacement = null;
        key.disabled = kind.disabled = change.disabled = verified.checkbox.required = false;
        verified.checkbox.checked = false;
        submit.textContent = "Save record";
        cancel.hidden = true;
        earlier.hidden = false;
        status.textContent = "";
        key.focus();
      });
      cancel.hidden = true;
      const lookup = action("Check earlier record", async () => {
        if (!key.reportValidity()) return;
        const selected = {kind:kind.value, external_key:key.value.trim(), citation_id:citationId};
        const current = () => active() && earlier.isConnected && selected.external_key === key.value.trim() &&
          selected.kind === kind.value && selected.citation_id === citationId;
        status.textContent = "";
        let target;
        try {
          target = await send(claimPath(c.id) + "replacement", selected);
        } catch (error) {
          if (!current()) return;
          if (error.status !== 404) throw error;
          status.textContent = "No earlier verified record matches this document, type and exact identifier.";
          return;
        }
        if (!current()) return;
        replacement = target;
        key.disabled = kind.disabled = change.disabled = true;
        proof.replaceChildren(citation(selected.citation_id, proof));
        verified.checkbox.checked = false;
        verified.checkbox.required = true;
        cancel.hidden = false;
        earlier.hidden = true;
        status.textContent = "Updating " + selected.external_key + ". Include only names supported by this source. Earlier relationships stay hidden.";
        submit.textContent = "Update verified record";
        name.focus();
      });
      earlier.append(node("summary", "Has this document changed?"),
        node("p", "Check for a verified record with this type and identifier on a previous version."), lookup);
      key.addEventListener("input", () => { status.textContent = ""; });
      kind.addEventListener("change", () => { status.textContent = ""; });
      const updated = node("div", "", "org-repair");
      updated.append(status, cancel);
      save.append(earlier, updated);
    }
    save.append(field("Display name", name), aliases, button("Add alias", () => add()), verified.control, submit);
    results.replaceChildren(node("h2", e ? "Edit record" : "Describe a record"), node("p", "Evidence / " + c.label),
      proof, change, save);
    if (e) results.insertBefore(node("p", "Editing this record hides existing relationships until reviewed."), save);
    (e ? name : key).focus();
  }

  function editRelation(from, to, edge) {
    const panel = node("section", "", "org-relation"), head = node("div", "", "org-heading");
    head.append(node("h2", "Relationship from " + from.name), action("Cancel", () => detail(from.id)));
    results.replaceChildren(head, node("small", from.external_key + " / " + (collection(from)?.label || "Source")), panel);
    function selectRecord() {
      panel.replaceChildren(node("p", "Search all readable collections by name, alias or identifier. Check the source before selecting a record."));
      finder(panel, from, target);
    }
    function target(other) {
      const allowed = collections.filter(c => c.can_publish && !c.paused && (!edge || edge.collection_id === c.id));
      const pick = node("select"), sourcePanel = node("div"), edit = node("div");
      for (const c of allowed) pick.append(option(c.id,c.label));
      if (allowed.some(c => c.id === from.collection_id)) pick.value = from.collection_id;
      panel.replaceChildren(node("h3", "To " + other.name + " / " + other.external_key),
        node("small", title(other.kind) + " / " + label(other) + " / " + (collection(other)?.label || "Source")));
      if (!edge) panel.append(button("Change related record", selectRecord));
      panel.append(field("Relationship evidence", pick), sourcePanel, edit);
      pick.onchange = () => {
        edit.replaceChildren();
        sourcePanel.replaceChildren(evidence(allowed.find(c => c.id === pick.value), edge, (c, citationId) => {
          const kind = input(true,96), verified = attest(c,edge), id = edge?.id || crypto.randomUUID();
          kind.value = edge?.kind || "";
          kind.placeholder = "For example, reports to";
          const save = form(async () => {
            try {
              await send(claimPath(c.id) + "relations", { id, expected_revision:edge?.revision || 0,
                from:from.id, from_revision:from.revision, to:other.id, to_revision:other.revision,
                kind:kind.value.trim(), verified:verified.checkbox.checked, citation_id:citationId }, "PUT");
            } catch (error) {
              if (!active()) return;
              if (![403,404,409].includes(error.status)) throw error;
              // A removed endpoint or changed proof must not leave an old
              // attestation on screen, ready for another submission.
              await detail(from.id);
              return "Relationship not saved. Check the current records and evidence again.";
            }
            if (active()) await detail(from.id);
            return "Relationship saved.";
          });
          if (!from.verified || !other.verified) {
            verified.control.hidden = true;
            verified.checkbox.checked = false;
            save.append(node("p", "Both records must be verified before this relationship can be verified."));
          }
          save.append(field("Relationship", kind), verified.control, button("Save relationship"));
          edit.replaceChildren(citation(citationId, edit), save);
          kind.focus();
        }, () => edit.replaceChildren()));
      };
      pick.onchange();
      pick.focus();
    }
    if (to) return target(to);
    selectRecord();
  }

  return hit => button("Describe a record", () => editEntity(null, hit));
}
