import { companyPolicy } from "./company-policy.js";
import { roleReleases } from "./role-releases.js";
import { appearance } from "./appearance.js";
import { reports } from "./reports.js";
import { retention } from "./retention.js";
import { accessReviews } from "./access-reviews.js";
import { workloadBindings } from "./workload-bindings.js";
import { blockedRequests } from "./quarantine.js";

function date(value) {
  return new Intl.DateTimeFormat("en", {
    dateStyle: "medium", timeStyle: "short", timeZone: "UTC"
  }).format(new Date(value)) + " UTC";
}

function count(value, label) {
  return value + " " + label + (value === 1 ? "" : "s");
}

function problem(error) {
  switch (error.status) {
    case 401: return "Reconnect to the Work Desk to continue.";
    case 403: return "This action requires a company administrator.";
    case 402: return "Enterprise is inactive. Check the license period.";
    case 409: return "Another change may be in progress. Refresh and try again.";
    case 422: return "The file is invalid, expired or issued for another organization.";
    default: return error.message;
  }
}

function snapshot(value, organization) {
  if (!organization || value?.organization_id !== organization) return false;
  const seats = value.seat_coverage;
  if (seats != null && (seats.organization_id !== organization || !Number.isFinite(Date.parse(seats.observed_at)) ||
      ["configured_production", "paused_production", "supervised", "autonomous",
        "excluded_replay", "excluded_shadow", "excluded_retired"]
        .some(field => !Number.isSafeInteger(seats[field]) || seats[field] < 0))) return false;
  const valid = term => term?.organization_id === organization && Number.isSafeInteger(term.revision)
    && term.revision > 0 && Date.parse(term.valid_from) < Date.parse(term.valid_until);
  if (value.pending !== null && !valid(value.pending)) return false;
  if (value.state === "active" || value.state === "expired") return valid(value.effective);
  return value.effective === null &&
    (value.state === "unlicensed" && !value.pending || value.state === "pending" && !!value.pending);
}

export function mount({ panel, node, request, status, current: connected = () => true }) {
  if (!document.getElementById("enterprise-style")) {
    const sheet = node("link");
    sheet.id = "enterprise-style";
    sheet.rel = "stylesheet";
    sheet.href = "/assets/enterprise.css";
    document.head.append(sheet);
  }
  const header = node("div", "", "package-heading"), title = node("div");
  const heading = node("h2", "Enterprise");
  heading.id = "enterprise-heading";
  panel.setAttribute("aria-labelledby", heading.id);
  title.append(heading);
  const state = node("span", "", "badge"), refresh = node("button", "Refresh license", "secondary");
  header.append(title, state, refresh);
  const notice = node("p", "", "notice"), periods = node("div", "", "periods");
  notice.setAttribute("role", "status");
  const form = node("form"), select = node("label", "Signed license file"), file = node("input");
  file.type = "file";
  file.required = true;
  select.append(file);
  const submit = node("button", "Import license");
  form.append(select, submit);
  const supervision = node("div"), coverage = node("section", "", "seat-coverage");
  coverage.setAttribute("aria-label", "Enterprise seat coverage");
  panel.append(header, coverage, periods, form, notice, supervision);
  let timer, updating = false, ready = false, version = 0;
  const live = () => panel.isConnected && connected();

  function show(status) {
    clearTimeout(timer);
    const current = ++version;
    ready = true;
    state.textContent = status.state;
    coverage.replaceChildren();
    const seats = status.seat_coverage;
    if (seats) {
      const tally = node("div", "", "seat-tally");
      const total = node("div");
      total.append(node("span", "Production AI employees"), node("strong", seats.configured_production.toLocaleString()),
        node("small", seats.paused_production.toLocaleString() + " paused, included in total"));
      const breakdown = node("dl");
      for (const [label, n] of [["Supervised",seats.supervised],["Autonomous",seats.autonomous]]) {
        breakdown.append(node("dt",label),node("dd",n.toLocaleString()));
      }
      tally.append(total,breakdown);
      const excluded = node("details");
      excluded.append(node("summary","What counts as a seat?"),
        node("p","Every configured production AI employee counts, even when paused or awaiting release approval. Human operators are unlimited. Drafts, personal assistants and tests are excluded."),
        node("p","Excluded here: " + seats.excluded_replay + " replay, " + seats.excluded_shadow + " shadow and " + seats.excluded_retired + " retired."),
        node("small","Counted " + date(seats.observed_at)));
      coverage.append(tally, excluded, node("p","The five-seat contract minimum does not change the count shown here."));
    } else {
      coverage.append(node("p","Seat coverage is unavailable. Refresh to check the current count."));
    }
    const identity = node("div");
    identity.append(node("span", "Organization ID", "eyebrow"), node("code", status.organization_id));
    periods.replaceChildren(identity);
    for (const [name, grant] of [
      [status.state === "expired" ? "Ended" : "Current period", status.effective],
      ["Pending renewal", status.pending]
    ]) {
      if (!grant) continue;
      const block = node("div");
      block.append(node("span", name + " / Rev " + grant.revision, "eyebrow"),
        node("strong", date(grant.valid_from)), node("span", "to " + date(grant.valid_until)));
      periods.append(block);
    }
    supervision.replaceChildren();
    const controls = { node, request, supervision, current: () => live() && version === current,
      expired: () => recheck(current), date };
    if (status.state === "active") {
      dashboard(controls);
      reports(controls);
      auditDelivery(controls);
      retention(controls);
      accessReviews(controls);
      blockedRequests(controls);
      workloadBindings(controls, true);
      companyPolicy(controls);
      roleReleases(controls);
      appearance(controls);
    } else {
      supervision.append(node("p", "Community remains available. Existing restrictions stay in effect."));
      workloadBindings(controls, false);
    }
    const boundaries = [status.pending?.valid_from, status.state === "active" && status.effective?.valid_until]
      .filter(Boolean).map(value => Date.parse(value) - Date.now() + 500);
    if (boundaries.length) {
      const delay = Math.max(5000, Math.min(...boundaries, 2147483647));
      timer = setTimeout(() => recheck(current), delay);
    }
  }

  function clearLicense(label) {
    clearTimeout(timer);
    ++version;
    coverage.replaceChildren();
    periods.replaceChildren();
    supervision.replaceChildren();
    state.textContent = label;
    ready = false;
  }

  function recheck(view) {
    if (!live() || version !== view) return;
    // A timer or a paid control can cross a term boundary mid-upload.
    // Retire that view now; the in-flight operation owns the one status read.
    if (updating) clearLicense("checking");
    else update();
  }

  function warn(text) {
    notice.classList.add("error");
    notice.textContent = text;
  }

  async function license(options = {}) {
    const result = await request("/enterprise/license", {
      ...options, redirect: "error", signal: AbortSignal.timeout?.(30000)
    });
    // An empty or partial success is not a receipt. Do not display error
    // bodies, parser details or other arbitrary fields returned by a proxy.
    if (!snapshot(result, status.organization_id) || (options.body && result.state === "unlicensed")) {
      throw new Error();
    }
    return result;
  }

  async function postFile(upload) {
    if (upload.size > 8194) return { warning: "Choose a signed license file up to 8 KiB." };
    let key;
    try {
      key = (await upload.text()).trim();
    } catch {
      return { warning: "Could not read the file. Choose it again." };
    }
    if (!key || key.length > 8192) return { warning: "Choose a valid signed license file." };
    if (!live()) return;
    try {
      const result = await license({ method: "POST", body: JSON.stringify({ key }) });
      if (!live()) return;
      if (ready) show(result);
      return { success: "Signed license accepted." };
    } catch (error) {
      if ([401, 403].includes(error.status)) throw error;
      if ([400, 413, 415, 422].includes(error.status)) {
        return { warning: "The file is invalid, expired or issued for another organization." };
      }
      clearLicense("checking");
      return { warning: error.status === 409 ? "Import refused." : "Import not confirmed.", compare: true };
    }
  }

  async function update(upload) {
    if (updating || !live() || (upload && !ready)) return;
    updating = true;
    refresh.disabled = submit.disabled = file.disabled = true;
    notice.classList.remove("error");
    notice.textContent = upload ? "Checking signature and organization..." : "Refreshing...";
    let outcome;
    try {
      if (upload) {
        file.value = "";
        outcome = await postFile(upload);
        if (!live()) return;
      }
      if (!upload || !ready) {
        // A status read proves the current state, never which file produced it.
        if (ready) clearLicense("checking");
        notice.textContent = "Checking the current license...";
        const result = await license();
        if (!live()) return;
        show(result);
      }
      if (outcome?.warning) {
        warn(outcome.warning + (outcome.compare ? " Check the current period and revision before trying again." : ""));
      } else {
        notice.textContent = outcome?.success || "License refreshed.";
      }
    } catch (error) {
      if (!live()) return;
      clearLicense("unavailable");
      const reason = [401, 403].includes(error.status) ? problem(error)
        : "Status unavailable. Choose Refresh license to check again.";
      warn(outcome ? (outcome.warning || outcome.success) + " " + reason : reason);
    } finally {
      file.value = "";
      refresh.disabled = updating = false;
      submit.disabled = file.disabled = !ready;
    }
  }
  refresh.onclick = () => update();
  form.onsubmit = event => {
    event.preventDefault();
    if (file.files.length === 1) update(file.files[0]);
  };
  show(status);
}

function auditDelivery({ node, request, supervision, current, expired }) {
  const panel = node("details", "", "audit-delivery");
  const controls = node("div", "", "actions"), choose = node("select");
  choose.setAttribute("aria-label", "Audit destination");
  const refresh = node("button", "Check delivery", "secondary");
  const more = node("button", "More destinations", "secondary");
  const retry = node("button", "Reload destinations", "secondary");
  const identity = node("code");
  const notice = node("p", "", "notice"), report = node("div");
  notice.setAttribute("role", "status");
  controls.append(choose, refresh, more, retry);
  panel.append(node("summary", "Audit delivery"), controls, identity, notice, report);
  supervision.append(panel);
  let version = 0, after = null;
  const base = "/enterprise/audit/destinations";
  const sequence = value => value == null ? "None" : "#" + value;
  function clear() {
    ++version;
    after = null;
    choose.replaceChildren();
    identity.textContent = "";
    report.replaceChildren();
    notice.textContent = "";
    choose.hidden = refresh.hidden = more.hidden = retry.hidden = true;
  }
  function show(health) {
    const totals = node("div", "", "totals");
    for (const [key, title] of [["delivered", "Accepted"], ["backlog", "Pending"],
      ["delayed", "Waiting to retry"], ["gaps", "Earlier gaps"], ["unavailable","Expired before delivery"]]) {
      const block = node("div", "", key === "gaps" && health.gaps ? "attention" : "");
      block.append(node("span", title, "eyebrow"), node("strong", health[key].toLocaleString()));
      totals.append(block);
    }
    const status = health.enabled ? "Enabled" : "Disabled";
    notice.textContent = status + " / Snapshot " + date(health.as_of);
    const lead = health.unavailable
      ? "Some earlier audit copies expired before this receiver was configured. The first unavailable event is " + sequence(health.first_unavailable) + "."
      : health.gaps
      ? "Delivery is incomplete. " + sequence(health.first_pending) + " is still pending even though later records were accepted."
      : health.backlog ? "The next pending record is " + sequence(health.first_pending) + "."
      : "No pending records in this snapshot.";
    report.append(totals, node("p", lead, health.gaps || health.unavailable ? "release-warning" : ""),
      node("p", "Complete through: " + sequence(health.complete_through) +
        ". Highest accepted: " + sequence(health.cursor) + ". Starts at " + sequence(health.first_seq) + "."));
    if (health.last_attempt_at) {
      const outcomes = {
        sending: "Sending",
        accepted: "Accepted by receiver",
        unconfirmed: "No confirmed receipt",
        access_denied: "Receiver denied access",
        throttled: "Receiver requested a slower rate",
        unavailable: "Receiver unavailable",
        invalid_receipt: "Receipt could not be verified",
        rejected: "Receiver rejected the event"
      };
      const outcome = outcomes[health.last_result] || "Unknown result";
      report.append(node("p", "Last attempt: " + sequence(health.last_attempt_seq) +
        " / " + outcome + " / " + date(health.last_attempt_at)));
    }
    for (const [label, stamp] of [["Oldest pending event", health.oldest_pending_at],
      ["Next scheduled retry", health.enabled && health.next_retry_at], ["Last acceptance", health.last_accepted_at]]) {
      if (stamp) report.append(node("p", label + ": " + date(stamp)));
    }
    report.append(node("small", "Based on retained records visible now. Late records can change coverage. Acceptance confirms intake only."));
  }
  async function load(mode) {
    const ticket = ++version;
    const valid = () => current() && panel.open && ticket === version;
    const selected = choose.value;
    report.replaceChildren();
    refresh.disabled = true;
    more.hidden = retry.hidden = true;
    notice.classList.remove("error");
    notice.textContent = mode === "inspect" ? "Checking delivery..." : "Loading destinations...";
    try {
      if (mode === "inspect") {
        const response = await request(base + "?destination=" + encodeURIComponent(selected));
        if (valid() && response.health.id === selected) show(response.health);
      } else {
        const page = await request(base + (after ? "?after=" + encodeURIComponent(after) : ""));
        if (!valid()) return;
        for (const item of page.items) {
          const label = (item.format === "splunk_hec" ? "Splunk HEC" : "HTTPS") +
            " / " + item.id + (item.enabled ? "" : " / Disabled");
          const option = node("option", label);
          option.value = item.id;
          choose.append(option);
        }
        after = page.next_after;
        identity.textContent = choose.value;
        choose.hidden = refresh.hidden = !choose.value;
        notice.textContent = choose.value ? "Select a destination and check delivery." :
          "No destinations yet. Use openemployee audit configure to add a receiver.";
      }
    } catch (error) {
      if (!valid()) return;
      clear();
      notice.classList.add("error");
      notice.textContent = error.status === 404 ? "This destination is no longer available." : problem(error);
      retry.hidden = false;
      if ([401, 402, 403].includes(error.status)) expired();
    } finally {
      if (valid()) {
        refresh.disabled = false;
        more.hidden = !after;
      }
    }
  }
  panel.ontoggle = () => { clear(); if (panel.open) load("list"); };
  choose.onchange = () => {
    ++version;
    identity.textContent = choose.value;
    report.replaceChildren();
    notice.textContent = "Check delivery for the selected destination.";
    refresh.disabled = false;
    more.hidden = !after;
  };
  refresh.onclick = () => load("inspect");
  retry.onclick = more.onclick = () => load("list");
}

function dashboard({ node, request, supervision, current, expired }) {
  const details = node("details");
  const filters = node("div", "", "actions"), label = node("label", "Needs attention");
  const attention = node("input"), refresh = node("button", "Refresh snapshot", "secondary");
  attention.type = "checkbox";
  label.prepend(attention);
  filters.append(label, refresh);
  const totals = node("div", "", "totals"), list = node("ul", "", "workforce");
  const notice = node("p", "", "notice"), more = node("button", "Show more seats", "secondary");
  notice.setAttribute("role", "status");
  more.hidden = true;
  details.append(node("summary", "Workforce supervision"), totals, filters, notice, list, more);
  supervision.append(details);
  let cursor = null, generation = 0;

  function entry(seat) {
    const row = node("li"), identity = node("div"), work = node("div"), promises = node("div");
    const state = !seat.enabled ? "Disabled" : seat.release_pending ? "Release pending"
      : seat.paused ? "Paused" : seat.mode;
    identity.append(node("strong", seat.name), node("span", seat.team + " / " + state));
    work.append(node("strong", count(seat.open_tasks, "open task")),
      node("span", seat.approvals + " awaiting approval"),
      node("span", seat.uncertain + " to reconcile"));
    promises.append(node("strong", count(seat.commitments, "open commitment")),
      node("span", seat.overdue + " overdue"));
    if (seat.next_due) promises.append(node("span", "Next due " + date(seat.next_due)));
    row.append(identity, work, promises);
    return row;
  }

  async function load(before) {
    const version = ++generation;
    if (!before) {
      list.replaceChildren();
      totals.replaceChildren();
      cursor = null;
    }
    more.hidden = true;
    const query = new URLSearchParams({ limit: "25", attention: String(attention.checked) });
    if (before) query.set("before", before);
    notice.classList.remove("error");
    notice.textContent = "Checking current work...";
    try {
      const page = await request("/enterprise/supervision?" + query);
      if (!current() || version !== generation) return;
      const metrics = [
        ["seats", "Seats"], ["open_tasks", "Open tasks"], ["approvals", "Approvals"],
        ["uncertain", "To reconcile"], ["overdue", "Overdue promises"], ["release_pending", "Signoffs"]
      ];
      totals.replaceChildren(...metrics.map(([key, text]) => {
        const count = page.totals[key];
        const block = node("div", "", count && ["overdue", "uncertain"].includes(key) ? "attention" : "");
        block.append(node("span", text, "eyebrow"), node("strong", String(count)));
        return block;
      }));
      list.append(...page.items.map(entry));
      cursor = page.next_before;
      more.hidden = !cursor;
      notice.textContent = "Company totals as of " + date(page.as_of) + ". " +
        (list.childElementCount ? count(list.childElementCount, "seat") + " shown."
          : attention.checked ? "No seats need attention." : "No seats yet.");
    } catch (error) {
      if (!current() || version !== generation) return;
      list.replaceChildren();
      totals.replaceChildren();
      notice.classList.add("error");
      notice.textContent = problem(error);
      if ([401, 402, 403].includes(error.status)) expired();
    }
  }
  details.ontoggle = () => {
    if (details.open) load(null);
    else {
      ++generation;
      list.replaceChildren();
      totals.replaceChildren();
    }
  };
  attention.onchange = refresh.onclick = () => load(null);
  more.onclick = () => { if (cursor) load(cursor); };
}
