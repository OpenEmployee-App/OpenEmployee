// Provider evidence is read-only. Never reuse the previous viewer's results.
import { icon } from "./workspace.js";
import { exactCost } from "./usage-apps.js";

const states = {
  queued: "Queued", reading: "Checking GitHub", pending: "Waiting for evidence",
  blocked: "Review needed", passed: "Checks & approvals met", unsupported: "Manual review",
  fork: "Manual review", closed: "Closed", unavailable: "Evidence unavailable"
};
const securityStates = {
  pending: "Security review queued", complete: "Security review ready",
  manual: "Manual security review", unavailable: "Security review unavailable"
};
const localTime = value => value ? new Date(value).toLocaleString() : "Not yet";
const readable = value => String(value).replaceAll("_", " ");
const shortTime = new Intl.DateTimeFormat(undefined, {
  month:"short", day:"numeric", hour:"numeric", minute:"2-digit"
});

const reasons = {
  approvals:"Missing approvals", waiting_for_independent_approval:"Independent approval needed",
  open_threads:"Unresolved conversations", review_decision:"Review decision needed",
  ci_run:"Check run failed or missing", ci_configuration:"Workflow changed",
  ci_head:"Checks cover another commit", review_head:"Approvals cover another commit",
  required_checks:"Required checks not met", unbound_checks:"Check source unconfirmed",
  checks_pending:"Required checks pending", target_mismatch:"Target does not match",
  head_changed:"New commit to check", target_changed:"Target branch changed",
  incomplete_evidence:"Incomplete evidence", different_head_repository:"Head is in a fork",
  provider_mismatch:"Repository unconfirmed", merge_mismatch:"Merge state unconfirmed",
  watch_inactive:"Watch inactive", revoked:"Watch revoked",
  provider_throttled:"Rate limited", provider_refused:"Access refused"
};

const reportGaps = {
  source_policy:["Source policy","The model or company rules do not allow this source. Ask the owner to review the data policy."],
  budget:["Budget limit","No model budget was available for this report. Check the employee and company limits."],
  input_incomplete:["Incomplete input","A complete report was not possible. Review this change manually."],
  response_incomplete:["Incomplete response","The report was incomplete or too large. Review this change manually."]
};
const bytes = new TextEncoder();
const bounded = (text, max) => typeof text === "string" && text.length <= max && bytes.encode(text).length <= max;
const plain = (text, max) => bounded(text,max) && !/[\x00-\x08\x0b-\x1f\x7f-\x9f]/.test(text);
function completeReport(report) {
  if (!report || Object.keys(report).length !== 2 || !bounded(report.summary,1200) ||
      !report.summary.trim() || /[\x00-\x1f\x7f-\x9f]/.test(report.summary) ||
      !Array.isArray(report.findings) || report.findings.length > 20) return false;
  return report.findings.every(entry => entry && Object.keys(entry).length === 6 &&
    Number.isInteger(entry.line) && entry.line > 0 && entry.line <= 4294967295 &&
    ["critical","high","medium","low","info"].includes(entry.severity) &&
    plain(entry.title,160) && entry.title === entry.title.trim() && bytes.encode(entry.title).length >= 3 &&
    bounded(entry.file,500) && !/[\x00-\x1f\x7f-\x9f]/.test(entry.file) &&
    entry.file.split("/").every(part => part && part !== "." && part !== "..") &&
    plain(entry.detail,1600) && entry.detail.trim() && plain(entry.recommendation,1200));
}

function missingApprovals(item, minimum) {
  // The provider can still be running checks when approvals are missing.
  const proof = item.evidence;
  if (!["approvals","checks_pending"].includes(item.reason) || !/^[0-9a-f]{40}$/.test(item.head) ||
      proof?.head !== item.head || proof.review?.head !== item.head) return;
  const approved = proof.review.approvals;
  const required = Math.max(minimum, proof.github?.required_approvals || 0);
  if (Number.isInteger(approved) && approved >= 0 && Number.isInteger(required) && required > approved) {
    return approved + " of " + required + " approvals";
  }
}

function reviewStatus(item, now) {
  if (item.reason === "provider_refused") return {label:"Unavailable", problem:"Access refused"};
  const review = item.security;
  if (!review) return {label:"Unavailable", problem:"No report"};
  const sameHead = /^[0-9a-f]{40}$/.test(item.head) && review.head === item.head;
  const report = sameHead && review.report;
  if (review.state !== "complete") {
    const gap = sameHead && reportGaps[review.reason];
    return {
      label: {manual:"Manual review", pending:"Queued"}[review.state] || "Unavailable",
      title: securityStates[review.state] || "Security review needed",
      problem: gap?.[0],
      note: gap?.[1] || (review.state === "manual" && plain(report?.summary,1200) ? report.summary : null)
    };
  }
  const recheck = problem => ({label:"Recheck required", title:"Review needed for this commit", problem});
  if (!sameHead) return recheck(item.head && review.head ? "Different commit" : "Commit unconfirmed");
  const reviewedAt = Date.parse(review.checked_at);
  if (!Number.isFinite(reviewedAt) || reviewedAt > now) return recheck("Review time unconfirmed");
  // An omitted result list is not the same as an explicitly empty list.
  if (!completeReport(report)) {
    return recheck("Incomplete report");
  }
  const count = report.findings.length;
  const closed = item.state === "closed";
  const lastKnown = closed || ["unavailable","queued","reading"].includes(item.state) ||
    ["refresh_due","head_changed"].includes(item.reason);
  return {
    label: lastKnown ? "Last known report" : count === 0 ? "No findings" : count === 1 ? "1 finding" : count + " findings",
    title: closed ? "Closed pull request" : lastKnown ? "Latest commit unconfirmed" : securityStates.complete,
    report, reviewedAt, lastKnown
  };
}

export function pullDesk({ api, node, byId }) {
  const root = byId("pull-reviews");
  let generation = 0;
  const expiries = new Set();
  const button = (text, fn, cls = "secondary") => {
    const element = node("button", text, cls);
    element.type = "button";
    element.onclick = fn;
    return element;
  };
  function clear() {
    generation++;
    for (const timer of expiries) clearTimeout(timer);
    expiries.clear();
    root.hidden = true;
    root.replaceChildren();
  }
  function facts(box, pairs) {
    const dl = node("dl");
    for (const [k,v] of pairs) if (v != null) dl.append(node("dt", k),node("dd", String(v)));
    box.append(dl);
  }
  function field(box, name, settings = {}, choices) {
    const label = node("label", name);
    const input = node(choices ? "select" : "input");
    Object.assign(input, { required:true, autocomplete:"off", spellcheck:false },settings);
    if (choices) {
      input.append(new Option("Choose one", ""));
      for (const [id, text] of choices) input.append(new Option(text, id));
    }
    label.append(input);
    box.append(label);
    return input;
  }

  function empty(title, message) {
    const area = node("div", "", "empty-state pull-empty");
    area.append(icon("pulls"), node("strong", title), node("span", message));
    return area;
  }

  function report(item, serverNow, requestedAt, watch, updateQueue) {
    const panel = node("details", "", "pull-record");
    const summary = node("summary", "", "pull-summary");
    const identity = node("span", "", "pull-reference");
    identity.append(icon("pulls"), node("strong", "#" + item.number));
    if (item.head) identity.append(node("code", item.head.slice(0, 8)));
    const expired = item.reason === "refresh_due";
    const gap = missingApprovals(item, watch.minimum_approvals);
    const checkState = expired ? "Refresh required" : item.reason === "draft" ? "Draft" : item.reason === "checks_pending" && gap
      ? "Checks pending" : states[item.state] || "Recheck required";
    const badge = node("span", checkState, "pull-state");
    const checks = node("span", "", "pull-check-result");
    checks.append(badge);
    const reason = item.reason === "provider_unavailable"
      ? item.next_check_at ? "Retry scheduled" : "Retries stopped"
      : gap || reasons[item.reason];
    if (reason) checks.append(node("small", reason));
    const receivedAt = serverNow + (performance.now() - requestedAt);
    const result = reviewStatus(item, receivedAt);
    const review = node("span", "", "pull-verdict");
    const verdict = document.createTextNode(result.label);
    const label = node("span");
    label.append(node("span","Security review: ","visually-hidden"),verdict);
    review.append(label);
    if (result.problem) review.append(node("small", result.problem));
    if (result.report) {
      const stamp = node("time", shortTime.format(result.reviewedAt), "pull-reviewed");
      stamp.dateTime = item.security.checked_at;
      stamp.title = localTime(item.security.checked_at);
      const when = node("small","Reviewed ");
      when.append(stamp);
      review.append(when);
    }
    const checkedAt = Date.parse(item.checked_at);
    const checked = node("time", Number.isFinite(checkedAt) ? shortTime.format(checkedAt) : "Not yet checked", "pull-checked");
    if (Number.isFinite(checkedAt)) {
      checked.dateTime = item.checked_at;
      checked.title = localTime(item.checked_at);
    }
    checked.prepend(node("span","GitHub check: ","visually-hidden"));
    summary.append(identity,checks,review,checked,icon("next"));
    panel.dataset.state = item.state;
    const open = watch.state === "active" && item.state !== "closed";
    const reviewNeeded = result.problem || result.lastKnown || result.report?.findings.length ||
      !["pending","complete"].includes(item.security?.state);
    const action = open && (reviewNeeded || gap || expired || item.reason === "head_changed" ||
      ["blocked","unsupported","fork","unavailable"].includes(item.state));
    panel.classList.toggle("pull-attention", Boolean(action));
    review.classList.toggle("pull-issue", Boolean(open && reviewNeeded));
    const body = node("div", "", "pull-body");
    panel.append(summary,body);
    if (item.reason === "provider_refused") {
      body.append(node("p","GitHub refused access. Ask the administrator to check access and import open pull requests again."));
    } else if (item.reason === "provider_throttled") {
      body.append(node("p",item.next_check_at ? "GitHub rate limit reached. The next check will wait for the retry window."
        : "Automatic retries stopped. Import open pull requests after the rate limit resets."));
    } else if (item.reason === "draft") {
      body.append(node("p","This pull request is still a draft. Required checks and approvals are pending."));
    } else if (item.reason === "provider_unavailable") {
      body.append(node("p", item.next_check_at
        ? "GitHub could not be reached. Another check is scheduled."
        : "Automatic retries stopped. Ask an administrator to check the connection and import open pull requests again."));
    } else if (item.reason && !expired && !reason) body.append(node("p", readable(item.reason)));
    facts(body, [["Commit", item.head || "Unconfirmed"], ["Checked", Number.isFinite(checkedAt) ? localTime(item.checked_at) : "Unconfirmed"],
      ["Next check", item.next_check_at ? localTime(item.next_check_at) : null]]);
    const proof = item.reason === "provider_refused" ? null : item.evidence;
    let detail;
    if (!expired && item.head && proof?.head === item.head && proof.github && proof.review && proof.ci) {
      detail = node("details");
      detail.append(node("summary", "Inspect evidence"));
      const gh = proof.github;
      facts(detail, [["Target tip", gh.target_tip], ["Workflow SHA-256", proof.ci.config_sha256],
        ["Check run", proof.ci.run], ["Approval decision", readable(gh.review_decision)],
        ["Approvals on this commit", proof.review.approvals + " of " + gh.required_approvals],
        ["Unresolved threads", proof.review.open_threads], ["Unbound checks", gh.unbound_checks]]);
      for (const test of gh.checks || []) {
        const line = node("div", "", "pull-line");
        line.append(node("strong", test.name), node("span", readable(test.state)));
        detail.append(line);
      }
      body.append(detail);
    }
    let reportBadge;
    if (item.security && item.reason !== "provider_refused") {
      const security = node("section", "", "pull-security");
      const heading = node("div", "", "pull-line");
      reportBadge = node("span", result.title, "badge");
      heading.append(node("h4", "Security review"), reportBadge);
      security.append(heading);
      if (result.note) security.append(node("p", result.note));
      const usage = item.usage;
      if (usage && usage.reservations > 0 && usage.head === item.head) {
        const count = usage.calls + (usage.calls === 1 ? " call" : " calls");
        const spend = usage.known_nanos == null ? "Unknown" : exactCost(usage.known_nanos);
        const details = [count];
        if (usage.unpriced) details.push(usage.unpriced + " unpriced");
        if (usage.estimates) details.push(usage.estimates + (usage.estimates === 1 ? " estimate" : " estimates"));
        facts(security, [["Model calls",details.join(" / ")],
          ["Known cost",usage.calls ? spend : "No calls"],
          ["Reserved",exactCost(BigInt(usage.reserved_micros)*1000n)]]);
      }
      const review = result.report;
      if (review) {
        const reviewed = node("time", localTime(item.security.checked_at));
        reviewed.dateTime = item.security.checked_at;
        const when = node("small", "Reviewed ");
        when.append(reviewed);
        security.append(when, node("p", review.summary));
        if (review.findings?.length) {
          const list = node("ol", "", "security-findings");
          for (const finding of review.findings.slice(0, 20)) {
            const entry = node("li", "", "security-finding");
            const title = node("strong", String(finding.severity || "review").toUpperCase() + " · " + finding.title);
            title.dataset.severity = String(finding.severity || "").toLowerCase();
            entry.append(title);
            entry.append(node("p", finding.file + ":" + finding.line + " — " + finding.detail));
            if (finding.recommendation) entry.append(node("p", "Recommendation: " + finding.recommendation));
            list.append(entry);
          }
          security.append(list);
        }
      }
      body.append(security);
    }
    if (item.state === "passed") {
      // Count transport time against the server's five-minute freshness limit.
      const remaining = detail && checkedAt <= receivedAt && checkedAt + 300000 - receivedAt;
      const expire = () => {
        panel.dataset.state = "pending";
        panel.classList.toggle("pull-attention", open);
        badge.textContent = "Refresh required";
        if (result.report) {
          verdict.textContent = "Last known report";
          review.classList.add("pull-issue");
          reportBadge.textContent = "Latest commit unconfirmed";
        }
        if (detail?.contains(document.activeElement)) summary.focus();
        detail?.remove();
        if (panel.isConnected) updateQueue();
      };
      if (!(remaining > 0)) expire();
      else {
        const timer = setTimeout(() => { expiries.delete(timer); expire(); }, Math.min(remaining,300000));
        expiries.add(timer);
      }
    }
    return panel;
  }

  function backfill(watch, current, invalidate) {
    const row = node("div", "", "pull-import");
    const result = node("p", "", "notice");
    result.setAttribute("role", "status");
    let page = 1, key = crypto.randomUUID(), total = 0;
    const start = button("Import open PRs", async () => {
      if (!current() || start.disabled) return;
      start.disabled = true;
      result.textContent = "Checking open pull requests...";
      try {
        const response = await api("/pull-watches/" + watch.id + "/backfill", {
          method:"POST", headers:{"Idempotency-Key":key}, body:JSON.stringify({revision:watch.revision, page})
        });
        if (!current()) return;
        total += response.queued;
        key = crypto.randomUUID();
        if (response.next != null) {
          page = response.next;
          result.textContent = total + " queued. More open pull requests are available.";
          start.textContent = "Import next page";
          start.disabled = false;
        } else {
          result.textContent = total + " queued for review. Refresh reviews to inspect progress.";
          start.hidden = true;
        }
      } catch (error) {
        if (!current()) return;
        if ([401,403,404,409].includes(error.status)) { invalidate(error); return; }
        result.textContent = "Import not confirmed. Retry this page to check the same request.";
        start.textContent = "Retry page";
        start.disabled = false;
      }
    });
    row.append(start,result);
    return row;
  }

  function setup(config, parent, current, created) {
    const box = node("details", "", "pull-form");
    box.append(node("summary","Watch a repository"));
    parent.append(box);
    const available = config.seats.filter(s => !s.paused);
    if (!available.length || !config.connections.length) {
      box.append(node("p", !config.connections.length
        ? "Connect a GitHub repository before adding a watch."
        : "Choose a live AI employee with permission to review pull requests. None is available yet."));
      return;
    }
    const form = node("form");
    const names = new Map();
    for (const employee of available) names.set(employee.name,(names.get(employee.name) || 0) + 1);
    const seat = field(form, "AI employee", {}, available.map(s =>
      [s.id, names.get(s.name) > 1 ? s.name + " / " + s.id.slice(0,8) : s.name]));
    const repo = field(form, "GitHub connection", {}, []);
    seat.onchange = () => {
      const selected = available.find(s => s.id === seat.value);
      repo.replaceChildren(new Option("Choose a repository", ""));
      for (const c of config.connections) {
        if (selected && (!c.team_id || c.team_id === selected.team_id)) {
          repo.append(new Option(c.repository + " / " + c.label, c.id));
        }
      }
    };
    const identity = field(form, "Repository node ID", { maxLength:160, placeholder:"GitHub node_id" });
    const target = field(form, "Target branch", { value:"main", maxLength:160 });
    const workflow = field(form, "Workflow path", { placeholder:".github/workflows/ci.yml", maxLength:128 });
    const digest = field(form, "Approved workflow SHA-256", { pattern:"[a-f0-9]{64}",minLength:64,maxLength:64 });
    const approvals = field(form,"Minimum independent approvals",{type:"number",min:1,max:100,value:"1"});
    const checks = node("div", "", "pull-checks");
    const rows = new Map();
    const add = button("Add required check", () => addRow(true));
    function addRow(focus) {
      const row = node("fieldset");
      row.append(node("legend", "Required check"));
      const kind = field(row, "Type", {}, [["workflow","Actions job"],["status","Commit status"]]);
      kind.value = "workflow";
      const name = field(row, "Exact check name", {maxLength:128});
      const owner = field(row, "Trusted App ID", { type:"number", min:1,max:2147483647 });
      kind.onchange = () => {
        owner.value = "";
        owner.type = kind.value === "workflow" ? "number" : "text";
        owner.parentElement.firstChild.textContent = kind.value === "workflow" ? "Trusted App ID" : "Creator node ID";
      };
      const remove = button("Remove check", () => {
        rows.delete(row); row.remove(); add.disabled = false; add.focus();
      });
      row.append(remove);
      rows.set(row, {kind,name,owner});
      checks.append(row);
      add.disabled = rows.size >= 32;
      if (focus) name.focus();
    }
    addRow(false);
    form.append(checks,add);
    const secret = field(form,"Webhook secret",{type:"password",autocomplete:"new-password",minLength:32,maxLength:256});
    const status = node("p", "", "notice");
    status.setAttribute("role","status");
    const submit = node("button", "Enable read-only review");
    submit.type = "submit";
    form.append(node("p","Checks incoming pull requests against this policy. It cannot approve or merge changes."),submit,status);
    box.append(form);
    let requestId = crypto.randomUUID();
    form.oninput = () => { requestId = crypto.randomUUID(); };
    form.onsubmit = async event => {
      event.preventDefault();
      if (!current() || submit.disabled) return;
      const required = [...rows.values()].map(({kind,name,owner}) => kind.value === "workflow"
        ? {kind:"workflow",name:name.value.trim(),app_id:Number(owner.value)}
        : {kind:"status",name:name.value.trim(),creator_id:owner.value.trim()});
      if (!required.some(check => check.kind === "workflow")) {
        status.textContent = "Add at least one required Actions job.";
        return;
      }
      const data = {seat_id:seat.value,connection:repo.value,repository_id:identity.value.trim(),
        target:target.value.trim(),ci_config_sha256:digest.value,minimum_approvals:Number(approvals.value),
        github:{workflow:workflow.value.trim(),checks:required},webhook_secret:secret.value};
      form.inert = submit.disabled = true;
      status.textContent = "Saving...";
      try {
        const watch = await api("/pull-watches",{method:"POST",headers:{"Idempotency-Key":requestId},body:JSON.stringify(data)});
        secret.value = "";
        if (current()) created(watch.id);
      } catch (error) {
        if (!current()) return;
        if ([401,403,404].includes(error.status)) { clear(); return; }
        form.inert = submit.disabled = false;
        status.textContent = error.status && error.status < 500 ? error.message : "Response lost. Retry unchanged to recover this watch.";
      }
    };
  }

  async function open(selected, needsReviewOnly = false) {
    clear();
    const turn = generation;
    const current = () => generation === turn;
    root.hidden = false;
    const title = node("div", "", "view-heading");
    const heading = node("h1", "Pull requests");
    heading.tabIndex = -1;
    const reload = button("", () => open(selected, needsReviewOnly), "icon-button");
    reload.setAttribute("aria-label","Refresh reviews");
    reload.title = "Refresh reviews";
    reload.append(icon("rounds"));
    title.append(heading,reload);
    const status = node("p", "Checking repository access...", "notice");
    status.setAttribute("role", "status");
    root.append(title,status);
    heading.focus({preventScroll:true});
    let config;
    try {
      config = await api("/pull-watches");
    } catch (error) {
      if (current()) status.textContent = error.message;
      return;
    }
    if (!current()) return;
    status.textContent = "";
    if (!config.items.length) {
      root.append(empty("No repository watches available", config.admin
        ? "Watch a GitHub repository to follow checks and reviews here."
        : "Ask a team owner which repositories you can review."));
      if (config.admin) setup(config,root,current,open);
      return;
    }
    selected = config.items.some(w => w.id === selected) ? selected : config.items[0].id;
    if (config.items.length > 1) {
      const choice = field(root,"Repository watch",{},config.items.map(w =>
        [w.id,w.repository + " / " + w.target + " / " + w.seat_name + " (" + w.state + ")"]));
      choice.value = selected;
      choice.onchange = () => open(choice.value);
    }
    const info = node("section", "", "pull-info");
    const feed = node("div","","pull-records");
    const filters = node("div", "", "pull-filters");
    filters.setAttribute("role", "group");
    filters.setAttribute("aria-label", "Filter loaded pull requests");
    const all = button("All loaded", () => { needsReviewOnly = false; updateQueue(); });
    const attention = button("Needs review", () => { needsReviewOnly = true; updateQueue(); });
    const shown = node("span"), needed = node("span");
    all.append(shown);
    attention.append(needed);
    filters.append(all,attention);
    filters.hidden = true;
    const count = node("p","","visually-hidden");
    count.setAttribute("role","status");
    const noMatches = node("p","","pull-no-matches");
    noMatches.hidden = true;
    root.append(info,filters,count,feed,noMatches);
    const path = "/pull-watches/" + encodeURIComponent(selected);
    const earlier = button("More pull requests", () => load(earlier.dataset.cursor));
    earlier.hidden = true;
    root.append(earlier);
    if (config.admin) setup(config,root,current,open);
    let version, watchState;
    function updateQueue() {
      const rows = feed.querySelectorAll(".pull-record");
      filters.hidden = !rows.length || watchState !== "active";
      if (filters.hidden) needsReviewOnly = false;
      let total = 0;
      for (const row of rows) {
        const needsReview = row.classList.contains("pull-attention");
        if (needsReview) total++;
        row.hidden = needsReviewOnly && !needsReview;
      }
      shown.textContent = rows.length;
      needed.textContent = total;
      all.setAttribute("aria-pressed", String(!needsReviewOnly));
      attention.setAttribute("aria-pressed", String(needsReviewOnly));
      noMatches.hidden = !needsReviewOnly || total > 0;
      feed.hidden = !noMatches.hidden;
      noMatches.textContent = "No loaded pull requests need review." +
        (earlier.hidden ? "" : " Load more to check earlier pull requests.");
      count.textContent = filters.hidden ? "" : total + " of " + rows.length +
        " loaded pull requests need review. " + (needsReviewOnly ? "Showing those only." : "Showing all loaded.");
    }
    const invalidate = error => {
      if (!current()) return;
      info.replaceChildren();
      feed.replaceChildren();
      updateQueue();
      if ([401,403,404].includes(error.status)) root.replaceChildren(title,status);
      status.textContent = error.message;
      status.classList.add("error");
      earlier.hidden = true;
    };
    async function load(before) {
      if (!current() || earlier.getAttribute("aria-disabled") === "true") return;
      // Keep focus on the paging control until the first new row exists.
      earlier.setAttribute("aria-disabled","true");
      feed.setAttribute("aria-busy","true");
      if (!before) status.textContent = "Loading pull requests...";
      try {
        const requestedAt = performance.now();
        let serverNow = Date.now();
        const page = await api(path + (before ? "?before=" + encodeURIComponent(before) : ""), {}, headers => {
          // HTTP Date only has second precision. Round up to avoid overstating freshness.
          if (headers.has("date")) serverNow = Date.parse(headers.get("date")) + 1000;
        });
        if (!current()) return;
        const w = page.watch;
        if (w.id !== selected || (version != null && (version !== w.revision || watchState !== w.state))) {
          throw new Error("The watch changed. Refresh reviews.");
        }
        version = w.revision;
        watchState = w.state;
        status.textContent = "";
        if (!before) {
          const line = node("div", "", "pull-line");
          const repo = node("h2",w.repository);
          repo.append(node("code",w.target));
          line.append(repo,node("span",w.state,"badge"));
          info.append(line);
          info.append(node("p",w.seat_name + " reviews pull requests here. " +
            w.minimum_approvals + (w.minimum_approvals === 1 ? " approval required." : " approvals required.")));
          const settings = node("details", "", "pull-policy");
          settings.append(node("summary",config.admin ? "Connection and review policy" : "Review policy"));
          facts(settings,[["Target branch",w.target],["Workflow",w.github.workflow]]);
          if (config.admin) {
            facts(settings,[["Repository node ID",w.repository_id],["Approved SHA-256",w.ci_config_sha256],
              ["Webhook path",w.state === "active" ? "/api/v1/ingress/github/pulls/" + w.id : null]]);
            for (const c of w.github.checks) {
              settings.append(node("p", c.name + (c.kind === "workflow" ? " / App " + c.app_id : " / Creator " + c.creator_id)));
            }
            if (w.state !== "revoked") {
              const revoke = button("Revoke watch", async () => {
                if (!current() || revoke.disabled || !window.confirm("Stop checking " + w.repository + " for " + w.seat_name + "?")) return;
                revoke.disabled = true;
                try {
                  await api(path + "?revision=" + w.revision, {method:"DELETE"});
                  if (current()) open();
                } catch (error) { invalidate(error); }
              });
              settings.append(revoke);
            }
            if (w.state === "active") settings.append(backfill(w,current,invalidate));
          }
          info.append(settings);
          if (w.state !== "active") info.append(node("p","Inactive watch. Prior evidence is historical, not a current decision.","notice error"));
          feed.replaceChildren();
          if (!page.items.length) feed.append(empty("No pull requests yet",
            config.admin && w.state === "active" ? "Import open pull requests from the review policy, or wait for a new one."
              : "Pull requests for this repository will appear here."));
          else {
            const labels = node("div", "", "pull-columns");
            labels.setAttribute("aria-hidden", "true");
            for (const label of ["Pull request", "Checks & approvals", "Security review", "GitHub check"]) {
              labels.append(node("span", label));
            }
            feed.append(labels);
          }
        }
        const entries = page.items.map(item => report(item,serverNow,requestedAt,w,updateQueue));
        feed.append(...entries);
        const paging = before && document.activeElement === earlier;
        earlier.hidden = page.next == null;
        earlier.dataset.cursor = page.next ?? "";
        updateQueue();
        if (paging) {
          const next = entries.find(entry => !entry.hidden)?.querySelector("summary");
          (next || (!earlier.hidden ? earlier : needsReviewOnly ? attention : heading)).focus();
        }
      } catch (error) { invalidate(error); }
      finally {
        if (current()) {
          feed.removeAttribute("aria-busy");
          earlier.removeAttribute("aria-disabled");
        }
      }
    }
    await load();
  }
  return { clear, open };
}
