// The statement is read only by this dialog. Never derive an API parameter,
// download name or error message from financial data in the selected file.
const units = ["input_tokens", "cached_tokens", "output_tokens", "reasoning_tokens"];
const columns = ["day", "scope", "profile_id", "requests", ...units,
  "billed_usd", "discount_usd", "fees_usd", "rounding_usd"];
const byRequest = columns.map(name => name === "requests" ? "usage_id" : name);
const usageId = value => typeof value === "string" &&
  /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(value) && /[1-9a-f]/.test(value);
const check = (condition, hint) => { if (!condition) throw new Error(hint); };
const whole = value => typeof value === "string" && /^(0|[1-9][0-9]{0,37})$/.test(value);

function usd(value, line, signed = false) {
  const negative = signed && value.startsWith("-");
  const number = negative ? value.slice(1) : value;
  check(/^(0|[1-9][0-9]{0,19})(\.[0-9]{1,9})?$/.test(number),
    "Row " + line + ": use USD with a dot and up to nine decimal places.");
  const [dollars, fraction = ""] = number.split(".");
  return BigInt(dollars + fraction.padEnd(9, "0")) * (negative ? -1n : 1n);
}

function readStatement(text, days, scope, profile, individual) {
  const fields = individual ? byRequest : columns;
  const rows = text.replace(/^\uFEFF/, "").replace(/\r?\n$/, "").split(/\r?\n/);
  // The normalized format contains only IDs, dates and decimal numbers.
  const cells = row => row.split(",").map(field => field.replace(/^"([^"]*)"$/, "$1"));
  check(cells(rows.shift()).join(",") === fields.join(","), "Use the column names and order from the CSV template.");
  check(rows.length <= (individual ? 5000 : 90),
    individual ? "Use up to 5,000 requests per comparison." : "Only one row per UTC day is allowed.");
  const entries = new Map();
  for (const [index, line] of rows.entries()) {
    const position = index + 2, values = cells(line);
    const fail = hint => "Row " + position + ": " + hint;
    check(values.length === fields.length, fail("check the column count. Use plain numbers without thousands separators."));
    const row = Object.fromEntries(fields.map((column, i) => [column, values[i]]));
    check(row.scope === scope && row.profile_id === profile,
      fail("the billing scope or model differs. Download a template for this selection."));
    let key = row.day;
    if (individual) {
      check(days.includes(row.day), fail("use a date inside the selected period."));
      key = row.usage_id.toLowerCase();
      check(!key || usageId(key), fail("enter a valid usage ID or leave it blank."));
      if (!key) key = position;
      check(!entries.has(key), fail("duplicate usage ID from row " + entries.get(key)?.position + ". Check both entries."));
    } else {
      check(days.includes(row.day) && !entries.has(row.day), fail("use one date in the selected range, once only."));
      check(whole(row.requests), fail("enter a whole request count."));
    }
    check(units.every(key => !row[key] || whole(row[key])), fail("enter whole token counts. Leave unknown counts blank."));
    for (const [subset, total] of [["cached_tokens", "input_tokens"], ["reasoning_tokens", "output_tokens"]]) {
      check(!row[subset] || row[total] && BigInt(row[subset]) <= BigInt(row[total]),
        fail("cached and reasoning tokens must fit within input and output respectively."));
    }
    check(row.requests !== "0" || units.every(key => !row[key] || row[key] === "0"),
      fail("a day without requests cannot have token usage."));
    entries.set(key, {
      ...row, position, billed: individual && !row.billed_usd ? null : usd(row.billed_usd, position),
      discount: usd(row.discount_usd || "0", position),
      fees: usd(row.fees_usd || "0", position), rounding: usd(row.rounding_usd || "0", position, true)
    });
  }
  check(entries.size, individual ? "Add one row for each billed request." : "Add one row for each UTC day in the template.");
  return entries;
}

function reconcile(local, statement, days, scope, money) {
  const invalid = "The usage report is incomplete. Refresh the dashboard and try again.";
  check(local.team === scope.team && local.profile === scope.profile &&
    local.from === scope.from && local.to === scope.to && local.days?.length === days.length, invalid);
  const totals = {reported:0n, estimated:0n, billed:0n, discount:0n, fees:0n, rounding:0n};
  const exceptions = [];
  let calls = 0, missing = 0, unresolved = false, reported = 0, estimated = 0, free = 0;
  for (const [i, row] of local.days.entries()) {
    check(row.day === days[i] && whole(row.reported_nanos) && whole(row.estimated_nanos) &&
      [row.calls, row.pending, row.unpriced, row.estimated_calls, row.reported_calls, row.free_calls]
        .every(n => Number.isSafeInteger(n) && n >= 0 && n <= row.calls) &&
      row.estimated_calls + row.reported_calls + row.free_calls + row.unpriced === row.calls &&
      (row.reported_calls || row.reported_nanos === "0") && (row.estimated_calls || row.estimated_nanos === "0") &&
      units.every(key => row[key] === null || whole(row[key])), invalid);
    const entry = statement.get(row.day);
    calls += row.calls;
    reported += row.reported_calls;
    estimated += row.estimated_calls;
    free += row.free_calls;
    totals.reported += BigInt(row.reported_nanos);
    totals.estimated += BigInt(row.estimated_nanos);
    const notes = [];
    if (row.day === scope.today) notes.push("UTC day still open");
    if (row.pending || row.unpriced) unresolved = true;
    if (row.pending) notes.push(row.pending + " pending");
    if (row.unpriced) notes.push(row.unpriced + " without a price");
    if (row.estimated_calls) notes.push(row.estimated_calls + " estimated");
    if (!entry) {
      missing++;
      notes.push("Missing statement row");
    } else {
      for (const key of ["billed", "discount", "fees", "rounding"]) totals[key] += entry[key];
      const delta = entry.billed - (BigInt(row.reported_nanos) + BigInt(row.estimated_nanos)
        - entry.discount + entry.fees + entry.rounding);
      if (row.calls.toString() !== entry.requests) notes.push("Request count differs");
      if (!row.unpriced && !row.pending && delta) notes.push("Difference " + money(delta));
      if (row.calls || entry.requests !== "0") {
        for (const key of units) {
          const label = key.split("_")[0];
          if (!entry[key] || row[key] == null) notes.push(label + " tokens unknown");
          else if (entry[key] !== row[key]) notes.push(label + " tokens differ");
        }
      }
    }
    if (notes.length) exceptions.push([row.day, notes.join(" \u00b7 ")]);
  }
  return {totals, exceptions, calls, missing, unresolved, reported, estimated, free};
}

function authorizedLines(local, days, scope) {
  const invalid = "Incomplete request ledger";
  check(local.team === scope.team && local.profile === scope.profile &&
    local.from === scope.from && local.to === scope.to && Array.isArray(local.lines) &&
    local.lines.length === local.count && local.count <= 5000, invalid);
  const ledger = new Map();
  for (const row of local.lines) {
    check(usageId(row.usage_id) && !ledger.has(row.usage_id) && days.includes(row.day) &&
      ["pending","success","invalid","unavailable","rejected"].includes(row.status) &&
      (row.cost_source === null ? row.cost_nanos === null :
        ["reported","estimate","free"].includes(row.cost_source) && whole(row.cost_nanos)) &&
      (row.cost_source !== "free" || row.cost_nanos === "0") &&
      units.every(key => row[key] === null || whole(row[key])), invalid);
    ledger.set(row.usage_id, row);
  }
  return ledger;
}

function reconcileLines(ledger, statement, today, money) {
  const totals = {reported:0n, estimated:0n, billed:0n, discount:0n, fees:0n, rounding:0n};
  const exceptions = [];
  let missing = 0, unmatched = 0, unresolved = false, reported = 0, estimated = 0, free = 0, noBill = 0;
  for (const [id, row] of ledger) {
    const entry = statement.get(id), notes = [];
    if (row.day === today) notes.push("UTC day still open");
    if (row.status === "pending") notes.push("Pending");
    if (row.cost_source === "reported") {
      totals.reported += BigInt(row.cost_nanos);
      reported++;
    } else if (row.cost_source === "estimate") {
      totals.estimated += BigInt(row.cost_nanos);
      estimated++;
      notes.push("Estimated locally");
    } else if (row.cost_source === "free") free++;
    else notes.push("No local price");
    if (row.status === "pending" || row.cost_nanos === null) unresolved = true;
    if (!entry) {
      missing++;
      notes.push("Missing statement row");
    } else {
      if (entry.day !== row.day) {
        notes.push("Different dispatch day");
        unresolved = true;
      }
      for (const key of ["discount","fees","rounding"]) totals[key] += entry[key];
      if (entry.billed === null) {
        noBill++;
        notes.push("No billed price");
      } else {
        totals.billed += entry.billed;
        if (row.cost_nanos !== null && row.status !== "pending") {
          const due = BigInt(row.cost_nanos) - entry.discount + entry.fees + entry.rounding;
          const delta = entry.billed - due;
          if (delta) notes.push("Difference " + money(delta) + " (expected " + money(due) + ", billed " + money(entry.billed) + ")");
        }
      }
      for (const key of units) {
        const label = key.split("_")[0] + " tokens";
        if (!entry[key] || row[key] == null) notes.push(label + " unknown");
        else if (entry[key] !== row[key]) notes.push(label + " differ");
      }
    }
    if (notes.length) exceptions.push([entry ? "Row " + entry.position + " \u00b7 " + row.day : row.day,
      notes.join(" \u00b7 "), id]);
  }
  for (const [id, entry] of statement) {
    if (ledger.has(id)) continue;
    unmatched++;
    exceptions.push(["Row " + entry.position, entry.usage_id ? "No matching request in this report" : "Usage ID missing"]);
  }
  return {totals, exceptions, calls:ledger.size, missing, unmatched, noBill,
    unresolved:unresolved || unmatched > 0 || noBill > 0, reported, estimated, free};
}

function showResult(node, output, result, money, length, individual) {
  const {totals, exceptions, calls, missing, unresolved, reported, estimated, free} = result;
  const sum = totals.reported + totals.estimated;
  const adjusted = sum - totals.discount + totals.fees + totals.rounding;
  const gap = totals.billed - adjusted;
  const headline = !calls ? "No local requests" : missing || unresolved ? "Incomplete comparison"
    : exceptions.length ? individual ? "Review request differences" : "Review daily totals"
    : individual ? "Request amounts and counts agree" : "Daily totals agree";
  const heading = node("h3", headline);
  const figures = node("dl");
  function line(name, amount) {
    figures.append(node("dt", name), node("dd", amount));
  }
  if (reported) line("Reported", money(totals.reported));
  if (estimated) line("Estimated", money(totals.estimated));
  if (free) line("Free requests", free.toLocaleString("en-US"));
  if (totals.discount) line("Discount", money(-totals.discount));
  if (totals.fees) line("Fees", money(totals.fees));
  if (totals.rounding) line("Rounding", money(totals.rounding));
  const matched = calls && !missing && !unresolved;
  line("Expected after adjustments", matched ? money(adjusted) : "Incomplete");
  if (individual) {
    line("Billed on matched rows", calls - missing > result.noBill ? money(totals.billed) : "Unknown");
  } else line(missing ? "Billed on supplied days" : "Billed", money(totals.billed));
  line("Net difference", matched ? money(gap) : "Unknown");
  const coverage = individual ? (calls - missing) + " of " + calls + " requests mapped \u00b7 " +
    result.unmatched + " unmatched statement rows" : (length - missing) + " of " + length +
    " days supplied \u00b7 " + calls.toLocaleString("en-US") + " local requests";
  const summary = node("div", "", "usage-row statement-coverage");
  summary.append(node("small", coverage));
  output.replaceChildren(heading, summary, figures);
  if (exceptions.length) {
    const list = node("ul");
    const jump = node("button", "Review " + exceptions.length + (exceptions.length === 1 ? " issue" : " issues"), "usage-link");
    jump.type = "button";
    jump.onclick = () => {
      list.firstElementChild.tabIndex = -1;
      list.firstElementChild.focus();
    };
    summary.append(jump);
    const more = node("button", "Show more issues", "secondary");
    more.type = "button";
    let offset = 0;
    function append() {
      const next = Math.min(offset + 25, exceptions.length);
      const first = offset;
      for (; offset < next; offset++) {
        const [day, reason, id] = exceptions[offset];
        const item = node("li");
        item.append(node("b", day), node("span", reason));
        if (id) item.append(node("small", "Usage ID: " + id));
        list.append(item);
      }
      more.hidden = offset === exceptions.length;
      if (first) {
        list.children[first].tabIndex = -1;
        list.children[first].focus();
      }
    }
    more.onclick = append;
    output.append(list, more);
    append();
  }
  output.append(node("p", individual ? "Check each ID against your provider records. This comparison does not verify the invoice."
    : "Daily totals can agree even when individual charges differ. This comparison does not verify the invoice."));
}

export function compareStatement({api, area, node, button, exactCost, date, shift, trigger,
  data, filters, scope, current, denied}) {
  const dialog = node("dialog", "", "usage-dialog statement-dialog");
  dialog.setAttribute("aria-label", "Compare statement");
  const heading = node("div", "", "usage-row");
  heading.append(node("h2", "Compare statement"), button("Close", () => dialog.close()));
  const body = node("div", "", "statement-body");
  body.append(node("strong", scope + " \u00b7 " + date + " UTC"));
  dialog.append(heading, body);
  dialog.onclose = () => {
    dialog.remove();
    if (current() && trigger.isConnected && document.activeElement === document.body) trigger.focus();
  };
  area.append(dialog);
  dialog.showModal();
  if (["seat","purpose","cost","missing","attribution","failed","over"].some(key => filters[key])) {
    body.append(node("p", (filters.seat ? "Choose All team usage and clear" : "Clear") +
      " request filters before comparing. Keep the model and dates you want to check."));
    return;
  }
  const {team, from, to} = data;
  const days = Array.from({length:1 + (Date.parse(to) - Date.parse(from)) / 86400000}, (_, i) => shift(from, i));
  const billing = team || "company";
  let individual = false;
  const mode = node("div", "", "usage-switch statement-mode");
  mode.setAttribute("role", "group");
  mode.setAttribute("aria-label", "Compare by");
  const instructions = node("p");
  for (const [title, value] of [["Daily totals", false], ["Individual requests", true]]) {
    const option = button(title, () => {
      if (individual === value) return;
      individual = value;
      reset();
    });
    mode.append(option);
  }
  const model = node("select"), label = node("label", "Model profile");
  label.append(model);
  const profiles = data.profiles.filter(item => !filters.profile || filters.profile === item.id);
  if (profiles.length > 1) model.add(new Option("Choose a model", ""));
  const seen = new Set(), repeated = new Set();
  for (const {label} of profiles) {
    if (seen.has(label)) repeated.add(label);
    seen.add(label);
  }
  for (const item of profiles) {
    model.add(new Option(item.label + (repeated.has(item.label) ? " / " + item.id : ""), item.id));
  }
  const info = node("details", "", "usage-info");
  info.append(node("summary", "Fill in the CSV"),
    instructions,
    node("p", "Input includes cached tokens. Output includes reasoning. Use USD after discounts and fees in billed_usd. Enter discounts and fees as positive amounts; rounding may be negative. Blank adjustments count as zero."));
  const actions = node("div", "", "usage-actions");
  const file = node("input");
  file.type = "file";
  file.accept = ".csv,text/csv";
  file.hidden = true;
  const template = button("Get CSV template", async () => {
    reset();
    const {profile, active, fail, read} = selection();
    const fields = individual ? byRequest : columns;
    let rows;
    if (individual) {
      status.textContent = "Checking authorized requests...";
      const result = await read();
      if (!result || !active()) return;
      if (!result.size) return fail("No local requests for this model and period.");
      rows = Array.from(result.values(), row => [row.day, billing, profile, row.usage_id]);
      status.textContent = "Template ready. Fill in only the requests you can match independently.";
    } else {
      rows = days.map(day => [day, billing, profile]);
    }
    const lines = rows.map(values => [...values, ...Array(fields.length - values.length).fill("")].join(","));
    const link = node("a");
    link.href = URL.createObjectURL(new Blob([[fields.join(","), ...lines].join("\r\n") + "\r\n"], {type:"text/csv"}));
    link.download = (individual ? "usage-requests-" : "usage-statement-") + from + ".csv";
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  });
  const choose = button("Choose CSV", () => file.click(), "");
  actions.append(template, choose, file);
  const status = node("p", "", "notice");
  status.setAttribute("role", "status");
  const output = node("section", "", "statement-result");
  body.append(mode, label, node("small", "This file stays in your browser. Use the template to compare one billing scope at a time."),
    info, actions, status, output);
  let revision = 0;
  const reset = () => {
    revision++;
    choose.disabled = template.disabled = !model.value;
    mode.firstElementChild.setAttribute("aria-pressed", String(!individual));
    mode.lastElementChild.setAttribute("aria-pressed", String(individual));
    instructions.textContent = individual
      ? "Match each provider row independently to its usage ID. Never infer a match from time or price. Leave missing IDs or counts blank. Use up to 5,000 requests."
      : "Keep the dates and IDs. Enter one provider total per UTC day, including failed requests. Enter 0 for an unused day. Leave unknown token counts blank.";
    output.replaceChildren();
    status.classList.remove("error");
    status.textContent = "";
  };
  model.onchange = reset;
  reset();
  function selection() {
    const profile = model.value, ticket = revision;
    const active = () => ticket === revision && current() && dialog.isConnected && dialog.open;
    const fail = text => {
      if (!active()) return;
      status.classList.add("error");
      status.textContent = text;
    };
    const read = async () => {
      const query = new URLSearchParams({statement:"true", profile, from, to});
      if (team) query.set("team", team);
      if (individual) query.set("lines", "true");
      try {
        const local = await api("/usage?" + query);
        if (!active()) return;
        return individual ? authorizedLines(local, days, {team, profile, from, to}) : local;
      } catch (error) {
        if (!active()) return;
        if ([401,403,404].includes(error.status)) {
          dialog.close();
          denied();
        } else if (individual && error.status === 422) {
          fail("Choose a shorter period with at most 5,000 requests.");
        } else fail("Could not check the current report. Refresh the dashboard and try again.");
      }
    };
    return {profile, active, fail, read};
  }
  file.onchange = async () => {
    const selected = file.files[0];
    file.value = "";
    if (!selected) return;
    reset();
    const {profile,active,fail,read} = selection();
    status.textContent = individual ? "Comparing individual requests..." : "Comparing daily totals...";
    if (selected.size > (individual ? 4194304 : 65536))
      return fail("Choose a CSV no larger than " + (individual ? "4 MiB." : "64 KiB."));
    let contents, statement;
    try {
      contents = new TextDecoder("utf-8", {fatal:true}).decode(await selected.arrayBuffer());
    } catch { return fail("Choose a readable UTF-8 CSV."); }
    if (!active()) return;
    try { statement = readStatement(contents, days, billing, profile, individual); }
    catch (error) { return fail(error.message); }
    const local = await read();
    if (!local || !active()) return;
    const money = n => n < 0n ? "-" + exactCost(-n) : exactCost(n);
    try {
      const result = individual ? reconcileLines(local, statement, data.today, money)
        : reconcile(local, statement, days, {team, profile, from, to, today:data.today}, money);
      showResult(node, output, result, money, days.length, individual);
      status.textContent = "";
      const title = output.querySelector("h3");
      title.tabIndex = -1;
      title.focus();
    } catch {
      output.replaceChildren();
      fail("The usage report is incomplete. Refresh the dashboard and try again.");
    }
  };
}
