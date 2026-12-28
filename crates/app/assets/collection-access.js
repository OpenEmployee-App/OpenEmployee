import { labelRoster } from "./employee-labels.js";

// The server scopes every page to the owner and rechecks the selection on save.
export function collectionAccess({ source, side, active, read, send, field, button, input, node, open }) {
  const root = "collections/" + source.id;
  const ownership = root + "/ownership";
  const dialog = node("dialog", "", "collection-access");
  const title = node("h2", source.owned ? "Collection access" : "Collection ownership");
  title.id = "collection-access-heading";
  dialog.setAttribute("aria-labelledby", title.id);
  const top = node("header"), label = node("div");
  const collection = node("small", source.label);
  collection.id = "collection-access-name";
  dialog.setAttribute("aria-describedby", collection.id);
  label.append(title, collection);
  top.append(label, button("Close", () => dialog.close()));
  const message = node("p", "", "access-status"), content = node("div", "", "access-body");
  message.id = "collection-access-status";
  message.setAttribute("role", "status");
  dialog.append(top, message, content);
  const launch = button(title.textContent, () => {
    dialog.showModal();
    if (source.owned) list();
    else handoff();
  });
  launch.classList.add("collection-access-launch");
  side.append(launch, dialog);
  // Keep a namesake's reference on read-back even when they are the only
  // member. Never cache names or any directory permissions across responses.
  const references = new Map();
  let ticket = 0;
  const valid = id => active() && dialog.isConnected && dialog.open && ticket === id;
  dialog.onclose = () => {
    if (dialog.open) return;
    ticket++;
    references.clear();
    content.replaceChildren();
    message.textContent = "";
    const focused = document.activeElement;
    if (active() && launch.isConnected && (focused === launch || focused === document.body)) {
      // The browser can restore focus without scrolling a zoomed page back.
      launch.focus({preventScroll:true});
      launch.scrollIntoView({block:"nearest",inline:"nearest"});
    }
  };

  function refreshAccess(notice) {
    if (!active()) return;
    dialog.close();
    open(source.id, notice);
  }

  function handoffError(error) {
    content.replaceChildren();
    message.textContent = [401, 403, 404, 409].includes(error.status)
      ? "The offer or your access has changed. Check the current owner and permissions."
      : "We couldn't confirm the current handoff. Check its status before taking another action.";
    const refresh = button("Check handoff status", () => handoff());
    content.append(refresh, button("Refresh collection", () => refreshAccess("Collection refreshed.")));
    refresh.focus();
  }

  async function handoff(candidate, generation, notice = "") {
    const id = ++ticket;
    content.replaceChildren();
    message.textContent = "Checking ownership...";
    try {
      const current = await read(ownership);
      if (!valid(id)) return;
      if (current.owned !== source.owned) {
        refreshAccess("Collection ownership changed.");
        return;
      }
      if (candidate && generation !== current.generation) {
        return list("The collection changed. Choose a publisher again.");
      }
      const offer = current.offer;
      const back = button(current.owned ? "Back to access" : "Close review",
        () => current.owned ? list() : dialog.close());
      const controls = node("div", "", "access-actions");
      controls.append(back);
      const review = node("section", "", "access-handoff");
      message.textContent = notice;
      if (!current.verified) {
        review.append(node("h3", "Verify your sign-in"),
          node("p", "Sign in with a verified company account or a passkey to review ownership. A temporary sign-in cannot change ownership."));
      } else if (offer || candidate) {
        const recipient = offer?.recipient.name ?? candidate.name;
        const yourOffer = current.owned;
        review.append(node("h3", offer ? "Ownership offer" : "Offer ownership?"));
        const owners = node("div", "", "access-transfer");
        const from = node("div"), to = node("div");
        from.append(node("small", "Current owner"), node("strong", offer?.owner.name ?? "You"));
        to.append(node("small", "Proposed owner"), node("strong", recipient));
        if (!offer && candidate.context) to.append(node("small", candidate.context));
        owners.append(from, to);
        const account = node("details");
        account.append(node("summary", "Check account ID"), node("code",
          offer?.recipient.id ?? candidate.principal_id));
        review.append(owners, account,
          node("p", yourOffer
            ? "If the publisher accepts, they will manage this collection. You will lose access, and your publishing keys for this collection will stop working."
            : "Accepting makes you responsible for this collection and who can access it. The previous owner will lose access and their publishing keys will stop working."),
          node("small", offer ? "Offer expires " + new Date(offer.expires_at).toLocaleString() + "."
            : "This publisher has 15 minutes to accept. You can cancel before they do."));
      } else {
        review.append(node("h3", "No pending offer"),
          node("p", current.owned ? "Choose an existing publisher with no access end date to offer ownership."
            : "The collection owner can offer you ownership. Check again after they send an offer."));
        controls.append(button("Refresh", () => handoff()));
      }
      if (current.verified && (offer || candidate)) {
        review.append(node("p", "Automatic term updates and decisions about which passage governs will end. Pending corrections need a new review. Other readers keep their access."));
        const commit = async action => {
          if (!valid(id)) return;
          const attempt = ++ticket;
          content.replaceChildren();
          message.textContent = "Updating ownership...";
          const body = {action, id:offer?.id ?? crypto.randomUUID(), generation:current.generation};
          if (action === "offer") Object.assign(body, {recipient:candidate.principal_id, selection:candidate.selection});
          try {
            const result = await send(ownership, body);
            if (!valid(attempt)) return;
            if (result.state === "accepted") return refreshAccess("You now own this collection.");
            if (result.state === "declined") return handoff(null, null, "Offer declined.");
            list(result.state === "canceled" ? "Offer canceled." : "Offer made. The publisher can review it in Collection ownership.");
          } catch (error) { if (valid(attempt)) handoffError(error); }
        };
        if (!offer) controls.append(button("Offer ownership", () => commit("offer"), ""));
        else if (current.owned) controls.append(button("Cancel offer", () => commit("cancel")));
        else controls.append(button("Decline", () => commit("decline")),
          button("Accept ownership", () => commit("accept"), ""));
      }
      review.append(controls);
      content.append(review);
      back.focus();
    } catch (error) { if (valid(id)) handoffError(error); }
  }

  function fail(error, edited) {
    content.replaceChildren();
    if ([401, 403, 404].includes(error.status)) {
      message.textContent = "Access has changed. Refresh to check your current permissions.";
      const refresh = button("Refresh collection", () => refreshAccess("Collection refreshed."));
      refresh.setAttribute("aria-describedby", message.id);
      content.append(refresh);
      refresh.focus();
      return;
    }
    message.textContent = error.status === 409
      ? "The collection or directory changed. Check current access and select again."
      : edited ? "We couldn't confirm the change. Check current access before trying again."
      : "We couldn't load the directory. Try again.";
    const back = button("Check current access", () => list());
    back.setAttribute("aria-describedby", message.id);
    content.append(back);
    back.focus();
  }

  function person(row) {
    const kind = {agent:"AI employee", employee:"Employee", admin:"Administrator"}[row.kind];
    const line = node("div", "", "access-identity");
    const name = node("strong", row.name || "Private profile");
    name.dir = "auto";
    line.append(name);
    if (kind) line.append(node("small", [kind, row.context].filter(Boolean).join(" / ")));
    if (row.member) {
      const role = row.can_publish ? "Publisher" : row.can_delegate ? "Reader with delegation" : "Reader";
      const until = row.expires_at ? new Date(row.expires_at) : null;
      const when = until ? (until <= new Date() ? "Expired " : "Until ") + until.toLocaleString() : "";
      line.append(node("small", [role, when].filter(Boolean).join(" / "), "access-rights"));
    }
    return line;
  }

  async function change(id, operation, notice) {
    if (!valid(id)) return;
    const revision = ++ticket;
    content.replaceChildren();
    message.textContent = "Saving access...";
    try {
      await operation();
      if (valid(revision)) list(notice);
    } catch (error) { if (valid(revision)) fail(error, true); }
  }

  function edit(row, generation, remove = false) {
    const id = ++ticket, form = node("form", "", "access-edit");
    message.textContent = "";
    const back = button("Cancel", () => list());
    const account = input(), elevated = input(false), until = input(false);
    const worker = row?.kind === "agent", connected = Boolean(source.connection_id);
    account.pattern = "[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}";
    account.autocomplete = "off";
    elevated.type = "checkbox";
    elevated.checked = Boolean(connected ? row?.can_delegate : row?.can_publish);
    until.type = "datetime-local";
    if (row?.expires_at) {
      const date = new Date(row.expires_at);
      until.value = new Date(date.getTime() - date.getTimezoneOffset()*60000).toISOString().slice(0,16);
    }
    const heading = node("h3", remove ? "Remove access?" : row?.member ? "Edit access" : "Grant access");
    form.append(heading);
    if (row) {
      const identity = person(row);
      identity.id = "access-recipient";
      heading.tabIndex = -1;
      heading.setAttribute("aria-describedby", identity.id);
      form.append(identity);
      const accountInfo = node("details");
      accountInfo.append(node("summary", "Check account ID"), node("code", row.principal_id));
      form.append(accountInfo);
    } else {
      form.append(field("Account ID", account), node("small", "Use the ID supplied by the intended recipient. Check it before saving."));
    }
    if (remove) {
      form.append(node("p", "This removes the grant for this collection. Any separate access in the source app stays in place."));
    } else {
      form.append(node("p", connected
        ? "Reading also requires current access in the source app. This does not connect a personal account."
        : "Readers can open the documents in this collection."));
      if (!worker) form.append(field(connected
        ? "Allow this person to delegate reads after they give consent"
        : "Also allow publishing to this collection", elevated));
      form.append(field("Access ends (optional)", until));
    }
    const actions = node("div", "", "access-actions");
    const submit = button(remove ? "Confirm removal" : "Save access", null, "");
    actions.append(back, submit);
    form.append(actions);
    form.onsubmit = event => {
      event.preventDefault();
      const principal = row?.principal_id || account.value.trim();
      const endpoint = root + "/members/" + encodeURIComponent(principal) + "?revision=" + generation;
      if (remove) {
        change(id, () => send(endpoint, null, "DELETE"), "Access removed.");
        return;
      }
      if (until.value && new Date(until.value) <= new Date()) {
        message.textContent = "Choose a future end time or leave the field blank.";
        until.focus();
        return;
      }
      const grant = {principal_id:principal, can_publish:!connected && elevated.checked,
        can_delegate:connected && elevated.checked, expires_at:until.value ? new Date(until.value).toISOString() : null};
      change(id, () => row ? send(root + "/directory", {generation, selection:row.selection, grant}, "PUT")
        : send(endpoint, grant, "PUT"), "Access saved.");
    };
    content.replaceChildren(form);
    // At high zoom, focusing the first field skips the entire recipient.
    (row ? heading : account).focus();
  }

  function list(notice = "", searching = false) {
    const bar = node("div", "", "access-tools"), rows = node("div");
    const handoffStatus = node("div", "", "access-offer");
    const published = !searching && source.origin === "published";
    let ownershipView;
    const query = input(false);
    query.type = "search";
    query.autocomplete = "off";
    query.placeholder = "Search by name";
    const find = node("form", "", "access-find");
    find.append(field("Employee or AI employee", query), button("Search", null, ""));
    const more = button("Show more", () => load(more.dataset.cursor));
    const manual = button("Add by account ID", () => edit(null, generation), "quiet");
    let generation;
    const entries = [];
    async function load(after) {
      const id = ++ticket;
      const search = searching ? query.value.trim() : null;
      if (!after) {
        entries.length = 0;
        rows.replaceChildren();
      }
      more.hidden = manual.hidden = true;
      message.textContent = "Loading...";
      try {
        const [page, view] = await Promise.all([
          send(root + "/directory", {query: search, after}),
          published && !after ? read(ownership) : null
        ]);
        if (!valid(id)) return;
        if (view && (!view.owned || view.generation !== page.generation)) {
          return fail({status:409}, false);
        }
        if (view) {
          ownershipView = view;
          if (view.offer) {
            handoffStatus.append(node("strong", "Ownership offered to " + view.offer.recipient.name),
              node("small", "Expires " + new Date(view.offer.expires_at).toLocaleString()),
              button("Review offer", () => handoff()));
          }
        }
        if (after && page.generation !== generation) return list("Access changed. Check the latest entries.");
        generation = page.generation;
        message.textContent = notice;
        notice = "";
        let first;
        // A namesake can appear on a later page. Disambiguate the visible
        // identities together, without changing the server's selection.
        const start = entries.length;
        entries.push(...page.items);
        const names = labelRoster(entries.map(entry => ({
          id:entry.principal_id, name:[entry.name || "Private profile", entry.context].filter(Boolean).join(" / ")
        })));
        rows.replaceChildren();
        for (const [index, original] of entries.entries()) {
          const ref = names[index].reference || references.get(original.principal_id);
          if (ref) references.set(original.principal_id, ref);
          const entry = ref ? {...original, name:(original.name || "Private profile") + " \u00b7 " + ref} : original;
          const item = node("article", "", "access-row");
          item.append(person(entry));
          const choices = node("div", "", "access-actions");
          const label = entry.name ? [entry.name, entry.context].filter(Boolean).join(" / ") : "private profile";
          const control = (text, remove = false) => {
            const revision = page.generation;
            const action = button(text, () => edit(entry, revision, remove));
            action.setAttribute("aria-label", text + ": " + label);
            choices.append(action);
            if (index >= start) first ??= action;
          };
          if (entry.selection) control(entry.member ? "Edit" : "Select");
          if (entry.member && !searching) control("Remove", true);
          if (ownershipView?.owned && !ownershipView.offer && entry.selection && entry.member &&
              !entry.expires_at && entry.can_publish && ["admin","employee"].includes(entry.kind)) {
            const offer = button("Offer ownership", () => handoff(entry, page.generation), "quiet");
            offer.setAttribute("aria-label", "Offer ownership: " + label);
            choices.append(offer);
          }
          item.append(choices);
          rows.append(item);
        }
        if (!rows.children.length) rows.append(node("p", searching
          ? "No matching profiles. Try a different name or enter an account ID."
          : "Only you have access."));
        more.dataset.cursor = page.next_after || "";
        more.hidden = !page.next_after;
        manual.hidden = !searching;
        if (after && first) first.focus();
      } catch (error) { if (valid(id)) fail(error, false); }
    }
    find.onsubmit = event => { event.preventDefault(); load(); };
    query.onkeydown = event => {
      // Search fields otherwise consume Escape just to clear the query.
      if (event.key === "Escape" && !event.isComposing) {
        event.preventDefault();
        dialog.close();
      }
    };
    query.oninput = () => {
      ++ticket;
      rows.replaceChildren();
      more.hidden = true;
      message.textContent = "Search to see matching profiles.";
    };
    bar.append(node("h3", searching ? "Find someone" : "Who has access"),
      button(searching ? "Back" : "Add people", () => list("", !searching)));
    content.replaceChildren(bar);
    if (searching) content.append(find);
    content.append(handoffStatus, rows, more, manual);
    load();
    (searching ? query : bar.querySelector("button")).focus();
  }
}
