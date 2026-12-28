// A comparison belongs to this open Knowledge view only. Reopen both sources
// before showing the decision; the server rechecks the pinned bytes on save.
export function precedenceDesk({ node, button, read, send, run, open, active, search, results, side, source, collections, question }) {
  const panel = node("section", "", "precedence-panel");
  panel.setAttribute("aria-label", "Governing passages");
  panel.tabIndex = -1;
  panel.hidden = true;
  search.insertBefore(panel, results);
  let first;

  const path = id => "collections/" + id + "/precedence";
  const load = id => read("citations/" + id);
  const pin = ({ citation_id, revision, digest }) => ({ citation_id, revision, digest });
  const owned = hit => collections.some(c => c.id === hit.collection_id && c.owned && c.origin === "published" && !c.paused);
  const close = () => {
    first = undefined;
    panel.replaceChildren();
    panel.hidden = true;
    question.focus();
  };
  const reset = title => {
    panel.hidden = false;
    panel.replaceChildren(node("p", "EVIDENCE / SOURCE ORDER", "eyebrow"), node("h2", title));
  };
  function card(label, hit) {
    const section = node("section");
    section.append(node("small", label), node("h3", hit.title),
      node("small", hit.external_id + " / " + hit.source_revision + " / " + hit.locator),
      node("blockquote", hit.excerpt));
    if (hit.effective_until) section.append(node("small", "Effective until " + new Date(hit.effective_until).toLocaleString()));
    return section;
  }

  function show(a, b, request = crypto.randomUUID()) {
    const saved = a.precedence;
    first = undefined;
    reset(saved ? "Source decision" : "Which passage governs?");
    const pair = node("div", "", "precedence-pair");
    pair.append(card("Governing passage", a), card("Superseded passage", b));
    panel.append(pair);
    if (!saved) {
      panel.append(node("p", "The first passage will take precedence for this collection. Both stay readable. Existing work using earlier evidence must be rechecked."),
        button("Confirm source order", () => run(async () => {
          await send(path(a.collection_id), { id:request, generation:a.generation, governing:pin(a), alternative:pin(b) });
          if (active()) await open(a.collection_id, "Source order confirmed. Search again to see both passages.");
        }), ""),
        button("Swap order", () => show(b, a)));
    } else {
      panel.append(node("small", "Confirmed by the collection owner on " + new Date(saved.confirmed_at).toLocaleString()));
      if (owned(a)) panel.append(button("Withdraw decision", () => run(async () => {
        await send(path(a.collection_id) + "/" + saved.decision_id + "?revision=" + a.generation, null, "DELETE");
        if (active()) await open(a.collection_id, "Decision withdrawn. Both passages are available without a preferred order.");
      })));
    }
    panel.append(button("Close comparison", close));
    panel.focus();
  }

  async function compare(a, b, decision) {
    close();
    const [left, right] = await Promise.all([load(a), load(b)]);
    if (!active()) return;
    if (left.collection_id !== right.collection_id || left.generation !== right.generation ||
        left.citation_id === right.citation_id || left.precedence?.decision_id !== decision ||
        right.precedence?.decision_id !== decision || (decision && (left.precedence.peer !== right.citation_id ||
          right.precedence.peer !== left.citation_id || left.precedence.status !== "governing"))) {
      throw new Error("The comparison changed. Search again and choose two current passages.");
    }
    show(left, right);
  }

  async function choose(hit) {
    if (first) {
      if (first.collection_id !== hit.collection_id || first.citation_id === hit.citation_id)
        throw new Error("Choose a different passage from the same collection.");
      return compare(first.citation_id, hit.citation_id);
    }
    const selected = await load(hit.citation_id);
    if (!active()) return;
    if (selected.precedence) throw new Error("A decision exists for this passage. Search again to review it.");
    first = selected;
    reset("Choose a second passage");
    panel.append(card("First selection", selected), node("p", "Search the same collection and choose Compare passages again. You can swap the order before confirming."),
      button("Cancel comparison", close));
    panel.focus();
  }

  async function history(before) {
    const entries = await read(path(source.id) + (before ? "?before=" + before : ""));
    if (!active()) return;
    first = undefined;
    reset("Source decisions");
    if (!entries.length) panel.append(node("p", "No decisions on this page."));
    for (const d of entries) {
      const row = node("div", "", "precedence-event");
      row.append(node("small", new Date(d.confirmed_at).toLocaleString() + " / " + d.id.slice(0, 8)),
        node("strong", d.end_reason ? d.end_reason.replaceAll("_", " ") : "Active"));
      if (d.ended_at) row.append(node("small", "Ended " + new Date(d.ended_at).toLocaleString()));
      else row.append(button("Review decision", () => run(() => compare(d.governing, d.alternative, d.id))));
      panel.append(row);
    }
    if (entries.length === 25) panel.append(button("Earlier decisions", () => run(() => history(entries.at(-1).id))));
    panel.append(button("Close decisions", close));
    panel.focus();
  }

  if (source?.owned && source.origin === "published" && !source.paused)
    side.append(button("Source decisions", () => run(() => history())));

  return (parent, hit) => {
    const marker = hit.precedence;
    if (marker) {
      const current = marker.status === "governing";
      const [a, b] = current ? [hit.citation_id, marker.peer] : [marker.peer, hit.citation_id];
      const label = node("div", "", "precedence-marker");
      label.dataset.status = marker.status;
      label.append(node("strong", current ? "Governing passage" : "Superseded passage"),
        button("View source decision", () => run(() => compare(a, b, marker.decision_id))));
      parent.append(label);
    } else if (owned(hit)) {
      parent.append(button("Compare passages", () => run(() => choose(hit))));
    }
  };
}
