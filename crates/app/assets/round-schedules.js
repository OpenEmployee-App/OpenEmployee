import { icon } from "./workspace.js";
import { localTime, roundDates, roundFacts, roundState } from "./rounds.js";

const reasons = {
  owner_unavailable: "The escalation owner no longer has access.",
  seat_unavailable: "An approved seat is unavailable.",
  seat_paused: "A seat is paused.",
  manager_changed: "The manager changed. Review the roster before scheduling again.",
  roster_changed: "An approved seat or role changed. A new schedule may be needed.",
  request_access_changed: "Permission to assign work changed.",
  prior_incomplete: "Check earlier results and your access to their evidence.",
  restore: "Restored schedules require fresh authorization."
};

export function scheduleDesk({ api, byId, node, openRound }) {
  const root = byId("round-schedules");
  let version = 0, items = [], next;
  const button = (text, action, style = "secondary") => {
    const b = node("button", text, style);
    b.type = "button";
    b.onclick = action;
    return b;
  };
  function clear() {
    version++;
    items = [];
    next = null;
    root.hidden = true;
    root.replaceChildren();
  }
  function render(text = "", isError = false, schedule) {
    root.hidden = false;
    const bar = node("div", "", "round-header");
    const title = node("h2", schedule?.outcome || "Round schedules");
    title.tabIndex = -1;
    const refresh = button(schedule ? "Refresh schedule" : "Refresh schedules",
      () => schedule ? show(schedule.id) : load(null, true));
    refresh.prepend(icon("rounds"));
    bar.append(title);
    if (schedule) bar.append(roundState(node, schedule.state), button("All schedules", () => load(null, true)));
    bar.append(refresh);
    const note = node("p", text, isError ? "notice error" : "notice");
    note.setAttribute("role", "status");
    root.replaceChildren(bar, note);
    return title;
  }
  function failure(error, ticket) {
    if (version !== ticket) return;
    clear();
    if ([401, 403, 404].includes(error.status)) return;
    render(error.status === 409 ? "Review the current schedule and permissions before trying again."
      : "Schedule status could not be confirmed. Refresh to see what was saved.", true);
  }
  async function load(before, focus) {
    const ticket = ++version;
    if (!root.hidden) render("Checking the schedule list...");
    try {
      const result = await api("/round-schedules" + (before ? "?before=" + encodeURIComponent(before) : ""));
      if (ticket !== version) return;
      const byKey = new Map((before ? items : []).map(s => [s.id, s]));
      for (const s of result.items) byKey.set(s.id, s);
      items = Array.from(byKey.values());
      next = result.next;
      if (!items.length) { clear(); return; }
      const title = render();
      for (const s of items) {
        const line = button("", () => show(s.id), "round-row");
        const summary = node("span", "", "round-description");
        summary.append(node("strong", s.outcome), node("small", "Managed by " + s.manager_name));
        if (s.reason) summary.append(node("small", reasons[s.reason] || "Review needed", "round-reasons"));
        const counts = node("span", "", "round-description");
        counts.append(node("span", s.issued + " of " + s.count + " issued"),
          node("small", s.missed + " missed", s.missed ? "round-reasons" : ""));
        const upcoming = node("span", "", "round-due");
        upcoming.append(node("span", s.next_at ? "Next: " + localTime(s.next_at, s.zone) : "No upcoming dates"),
          node("small", (s.cadence === "daily" ? "Daily" : "Weekly") + " in " + s.zone));
        line.append(summary, roundState(node, s.state), counts, upcoming, icon("next"));
        root.append(line);
      }
      if (next) root.append(button("More schedules", () => load(next, true)));
      if (focus) title.focus();
    } catch (error) { failure(error, ticket); }
  }
  async function show(id) {
    const ticket = ++version;
    const path = "/round-schedules/" + encodeURIComponent(id);
    render("Checking the approved roster and calendar...");
    try {
      const { schedule: s, occurrences } = await api(path);
      if (ticket !== version) return;
      const title = render("", false, s);
      const panel = node("div", "", "round-details");
      const controls = node("div", "", "round-filters");
      panel.append(roundFacts(node, [
        ["Manager", s.manager_name], ["Escalate to", s.owner_name],
        ["Issued", s.issued + " of " + s.count], ["Missed", String(s.missed)]
      ]));
      if (s.reason) panel.append(node("p", reasons[s.reason] || "Review needed", "round-warning"));
      const roster = node("details");
      const cards = node("div", "", "round-roster");
      roster.append(node("summary", "Approved roster (" + s.expected + ")"),
        node("p", "Project: " + s.project + " / Duty: " + s.duty + " / Work item: " + s.work_item), cards);
      for (const person of s.reports) {
        const card = node("article");
        card.append(node("strong", person.name), node("p", person.question),
          node("small", "Evidence: " + person.evidence), node("small", "Employee ID: " + person.seat_id));
        cards.append(card);
      }
      const calendar = node("div", "", "round-review-calendar"), intro = node("div", "", "round-header");
      intro.append(node("strong", s.count + " " + s.cadence + " rounds"), node("small", s.zone));
      calendar.append(intro, roundDates(node, occurrences, s.zone, openRound));
      panel.append(roster, calendar, controls);
      root.append(panel);
      for (const [action, label] of [["pause","Pause"],["resume","Resume"],["revoke","Revoke"]]) {
        if (!s["can_" + action]) continue;
        controls.append(button(label + " schedule", async () => {
          if (ticket !== version) return;
          if (action === "revoke" && !window.confirm("Cancel the remaining dates? Existing tasks and commitments will stay open.")) return;
          const attempt = ++version;
          render("Checking the current schedule...");
          try {
            await api(path + "/" + action, { method:"POST", body:JSON.stringify({revision:s.revision}) });
            if (version === attempt) await show(s.id);
          } catch (error) { failure(error, attempt); }
        }, action === "revoke" ? "secondary revoke" : "secondary"));
      }
      title.focus();
    } catch (error) { failure(error, ticket); }
  }
  return { clear, load, show };
}
