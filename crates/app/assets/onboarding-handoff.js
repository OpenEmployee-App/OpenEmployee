import { labelRoster } from "./employee-labels.js";

const offers = "/onboarding/handoffs";
const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const available = value => Number.isFinite(Date.parse(value)) && Date.parse(value) > Date.now();

export function handbookOffers({ api, node, button, field, picker, post, run }) {
  let expiry;
  const clear = () => clearTimeout(expiry);
  const primary = (label, action) => {
    const control = button(label, action);
    control.className = "";
    return control;
  };
  const actions = (...controls) => {
    const row = node("div", "", "delivery-actions");
    row.append(...controls);
    return row;
  };
  const title = text => Object.assign(node("h4", text), {tabIndex:-1});
  function show(panel, heading, ...content) {
    clear();
    const focus = title(heading);
    panel.replaceChildren(focus, ...content);
    return focus;
  }
  function deadline(value) {
    const time = node("time", available(value) ? "Expires " + date.format(new Date(value)) : "Expired");
    time.dateTime = value;
    return time;
  }
  function until(panel, value, reload) {
    const expired = () => {
      if (!panel.isConnected) return;
      const hadFocus = panel.contains(document.activeElement);
      const heading = show(panel, "Offer expired", button("Check current offers", reload));
      if (hadFocus) heading.focus();
    };
    if (!available(value)) return expired();
    expiry = setTimeout(expired, Date.parse(value) - Date.now());
  }
  function message(error, writing) {
    if (error.status === 401 || error.status === 403)
      return "Use a verified sign-in and check your team and source access.";
    if (error.status === 404) return "This offer is no longer available. Check your current offers.";
    if (error.status === 409) return "The interview, offer or handbook changed. Check the current version before continuing.";
    if (error.status === 400) return "Check the selected owner and employee before continuing.";
    return writing ? "No confirmation came back. Check the current status before taking another action."
      : "Could not load this handoff. Check your connection and try again.";
  }
  // A mutation may have committed even if the reply was lost. Only a fresh
  // read can restore actions. Detached panels belong to a different session.
  function request(panel, load, display, reload, writing = false) {
    if (!panel.isConnected) return;
    return run(async () => {
      try {
        const value = await load();
        if (panel.isConnected) return display(value);
      } catch (error) {
        if (!panel.isConnected) return;
        const notice = node("p", message(error, writing), "delivery-notice");
        notice.setAttribute("role", "alert");
        notice.tabIndex = -1;
        clear();
        panel.replaceChildren(notice, button("Check current status", reload));
        return notice;
      }
    }, writing ? "Checking and saving..." : "Checking current access...");
  }
  function guidance(entries) {
    const content = node("div", "", "delivery-guidance");
    for (const entry of entries) {
      const item = node("div");
      item.append(node("strong", entry.title), node("p", entry.guidance));
      content.append(item);
    }
    content.tabIndex = 0;
    content.setAttribute("role", "region");
    content.setAttribute("aria-label", "Proposed handbook entries");
    return content;
  }
  function confirm(label, submit) {
    const check = Object.assign(node("input"), {type:"checkbox"});
    const line = field(label, check);
    line.prepend(check);
    line.className = "interview-check";
    submit.disabled = true;
    check.onchange = () => { submit.disabled = !check.checked; };
    return line;
  }

  function sender(session) {
    const panel = node("section", "", "interview-delivery");
    panel.setAttribute("aria-label", "Handbook handoff");
    const path = "/onboarding/" + session.id + "/handoff";
    const pin = { revision:session.revision, role_digest:session.readiness.draft_digest };
    const refresh = () => request(panel, () => api(path), compose, refresh);
    function pending(offer, person, employee) {
      const withdraw = button("Withdraw offer", () => request(panel,
        () => api(offers + "/" + offer.id, {method:"DELETE"}),
        () => show(panel, "Offer withdrawn", node("p", "The handbook has not changed."), button("Check handoff options", refresh)),
        refresh, true));
      const result = show(panel, "Awaiting " + person,
        node("p", "Proposed handbook for " + employee + "."), deadline(offer.expires_at), withdraw);
      until(panel, offer.expires_at, refresh);
      return result;
    }
    function compose(data) {
      if (data.revision !== pin.revision || data.role_digest !== pin.role_digest) {
        return show(panel, "Reopen this interview", node("p", "The draft changed. Check the latest version in All interviews."));
      }
      const people = labelRoster(data.owners), employees = labelRoster(data.seats);
      const label = item => item.label || item.name;
      const find = (items, id) => items.find(item => item.id === id);
      if (data.pending) {
        const person = find(people, data.pending.recipient_id);
        const employee = find(employees, data.pending.seat_id);
        return pending(data.pending, person ? label(person) : "the selected owner", employee ? label(employee) : "the selected employee");
      }
      const blocked = session.readiness.gaps?.length ? "Resolve the open questions in the operating handbook, then review the practice cases again."
        : !data.practice_complete ? "Complete and review the practice cases before offering this handbook."
        : !employees.length ? "Publish this exact role and assign it to an AI employee on this team first."
        : !people.length ? "Another owner on this team needs to receive the offer." : "";
      if (blocked) return show(panel, "Handbook handoff", node("p", blocked), button("Check again", refresh));
      const choose = (items, text) => picker([["", text], ...items.map(item => [item.id, label(item)])]);
      const employee = choose(employees, "Choose an AI employee");
      const owner = choose(people, "Choose a team owner");
      const fields = node("div", "", "delivery-fields");
      fields.append(field("AI employee", employee), field("Receiving owner", owner));
      const review = primary("Review offer", () => {
        const person = find(people, owner.value), seat = find(employees, employee.value);
        if (!person || !seat) return;
        const send = primary("Send offer", () => request(panel,
          () => post(path, {...pin, request_id:crypto.randomUUID(), seat_id:seat.id,
            recipient_id:person.id, expected_handbook_revision:seat.handbook_revision, confirm_share:true}),
          offer => pending(offer, label(person), label(seat)), refresh, true));
        show(panel, "Offer " + label(seat) + "'s handbook to " + label(person),
          node("p", "Only this owner can review the guidance below. The offer expires in one hour."),
          guidance(data.entries),
          confirm("I checked these entries for private details and approve sharing them with " + label(person) + ".", send),
          actions(send, button("Back", refresh))).focus();
      });
      review.disabled = true;
      owner.onchange = employee.onchange = () => { review.disabled = !owner.value || !employee.value; };
      show(panel, "Offer a handbook", fields, review);
      return employee;
    }
    show(panel, "Handbook handoff", node("p", "Send the proposed guidance to one team owner. Your interview and practice cases stay private."),
      button("Choose an owner", refresh));
    return panel;
  }

  function inbox(toolbar) {
    const panel = node("section", "", "interview-delivery");
    panel.setAttribute("aria-label", "Incoming handbook offers");
    panel.hidden = true;
    const open = button("Handbook offers", reload);
    toolbar.append(open);
    function reload() {
      panel.hidden = false;
      return request(panel, () => api(offers), list, reload);
    }
    function close() {
      clear();
      panel.replaceChildren();
      panel.hidden = true;
      open.focus();
    }
    function list(data) {
      const rows = node("ul", "", "delivery-list");
      for (const offer of data.items) {
        const row = node("li"), note = node("div");
        const review = button("Review offer", () => request(panel,
          () => api(offers + "/" + offer.id), value => preview(value, offer), reload));
        review.setAttribute("aria-label", "Review handbook for " + offer.seat_name);
        note.append(node("strong", offer.seat_name), node("span", "From " + offer.sender_name), deadline(offer.expires_at));
        row.append(note, review);
        rows.append(row);
      }
      return show(panel, "Handbook offers", rows.children.length ? rows : node("p", "No offers waiting for you."),
        actions(button("Refresh offers", reload), button("Close", close)));
    }
    function preview(value, original) {
      if (value.id !== original.id || value.seat_id !== original.seat_id || !value.review ||
          value.seat_name !== original.seat_name || value.sender_name !== original.sender_name ||
          Date.parse(value.expires_at) !== Date.parse(original.expires_at) || !available(value.expires_at)) {
        return show(panel, "Offer unavailable", button("Check current offers", reload));
      }
      const path = offers + "/" + value.id;
      const outcome = (heading, explanation) => show(panel, heading, node("p", explanation),
        actions(button("All offers", reload), button("Close", close)));
      const accept = primary("Accept handbook", () => request(panel,
        () => post(path + "/accept", {review:value.review, confirm_responsibilities:true}),
        result => outcome("Handbook accepted", value.seat_name + " now uses handbook version " + result.revision + "."),
        reload, true));
      const decline = button("Decline offer", () => {
        show(panel, "Decline the offer for " + value.seat_name + "?",
          node("p", "This closes the offer. The current handbook stays in place."),
          actions(button("Keep for later", reload),
            button("Confirm decline", () => request(panel, () => api(path, {method:"DELETE"}),
              () => outcome("Offer declined", "The handbook has not changed."), reload, true)))).focus();
        until(panel, value.expires_at, reload);
      });
      const byline = node("div", "", "delivery-byline");
      byline.append(node("span", "From " + value.sender_name), deadline(value.expires_at));
      const consequence = value.handbook_revision === 0 ? "Accepting creates the first handbook."
        : "Accepting replaces handbook version " + value.handbook_revision + ".";
      const focus = show(panel, "Handbook for " + value.seat_name, byline,
        node("p", consequence + " The employee's role, permissions and work mode stay the same."),
        guidance(value.entries),
        confirm("I approve these responsibilities for " + value.seat_name + ".", accept),
        actions(accept, decline, button("All offers", reload)));
      until(panel, value.expires_at, reload);
      return focus;
    }
    return panel;
  }

  return { sender, inbox, clear };
}
