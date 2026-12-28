const integer = value => value.toLocaleString("en-US");
// Preserve every nanodollar, including totals outside Number's safe range.
export function exactCost(nanos) {
  const value = BigInt(nanos);
  const fraction = (value % 1000000000n).toString().padStart(9, "0").replace(/0+$/, "").padEnd(2, "0");
  return "$" + integer(value / 1000000000n) + "." + fraction;
}

const states = {active:"Active", expired:"Expired", revoked:"Revoked"};
const outcomes = {reserved:"No attempt recorded", pending:"Pending", success:"Provider succeeded",
  invalid:"Invalid response", unavailable:"Unavailable", rejected:"Rejected"};
const price = row => row.known_nanos == null ? row.requests ? "Unknown" : "$0.00" : exactCost(row.known_nanos);
const tokens = row => row.tokens == null ? row.requests ? "Unknown" : "0" : integer(BigInt(row.tokens));
const stamp = time => new Date(time).toISOString().slice(5,19).replace("T", " ") + " UTC";

export function gatewayActivity({api, node, button, parent, trigger, from, to, service = ""}) {
  const modal = node("dialog", "", "usage-dialog gateway-activity");
  modal.setAttribute("aria-label", "Gateway apps");
  const header = node("div", "", "usage-row");
  header.append(node("h2", "Gateway apps"), button("Close", () => modal.close()));
  const body = node("div", "", "gateway-scroll");
  const filters = node("form", "", "gateway-period");
  const field = (name, input) => {
    const label = node("label", name);
    label.append(input);
    filters.append(label);
    return input;
  };
  const day = (label, value) => field(label, Object.assign(node("input"), {type:"date", required:true, value:value || ""}));
  const start = day("From / UTC", from), end = day("Through / UTC", to);
  const status = field("Request status", node("select"));
  for (const [value,name] of [["","All requests"],["failed","Failures"],["unpriced","No price"],
    ["pending","Pending"],["reserved","No attempt"]]) status.add(new Option(name,value));
  filters.append(node("button","Apply"));
  const results = node("div"), notice = node("p", "", "notice");
  notice.setAttribute("role", "status");
  body.append(filters, notice, results);
  modal.append(header, body);
  parent.append(modal);
  modal.onclose = () => {
    modal.remove();
    if (trigger.isConnected && document.activeElement === document.body) trigger.focus();
  };
  modal.showModal();

  let revision = 0, alias = "", report = null;
  function reset() {
    revision++;
    report = null;
    results.replaceChildren();
    results.removeAttribute("aria-busy");
    end.setCustomValidity("");
    notice.classList.remove("error");
    notice.textContent = "Apply to see this selection.";
  }
  filters.oninput = reset;
  filters.onsubmit = event => {
    event.preventDefault();
    if (start.value > end.value || end.valueAsNumber - start.valueAsNumber > 89 * 86400000) {
      end.setCustomValidity("Choose a period of 1 to 90 UTC days.");
      end.reportValidity();
      return;
    }
    load();
  };

  async function load(before, changed = false) {
    const ticket = ++revision;
    const current = () => ticket === revision && modal.open && modal.isConnected;
    const query = new URLSearchParams();
    for (const [key,value] of Object.entries({service, alias, before, status:status.value, from:start.value, to:end.value})) {
      if (value) query.set(key, value);
    }
    if (!before) results.replaceChildren();
    results.setAttribute("aria-busy","true");
    notice.classList.remove("error");
    notice.textContent = "Checking gateway activity...";
    try {
      const next = await api("/gateway/activity?" + query);
      if (!current()) return;
      if ((next.service?.id || "") !== service || (next.alias || "") !== alias ||
          (next.status || "") !== status.value || start.value && next.from !== start.value ||
          end.value && next.to !== end.value) throw new Error();
      start.value = next.from;
      end.value = next.to;
      start.max = end.max = next.today;
      let focus = 0;
      if (before) {
        const [key, id] = service ? ["recent","id"] : ["groups","service_id"];
        const seen = new Set(report[key].map(row => row[id]));
        if (JSON.stringify(report.total) !== JSON.stringify(next.total) ||
            next[key].some(row => seen.has(row[id])) || !next[key].length) return load(null, true);
        focus = report[key].length;
        next[key] = [...report[key], ...next[key]];
      }
      report = next;
      notice.textContent = changed ? "Activity changed. Showing the latest results." : "";
      render(focus);
    } catch (error) {
      if (!current()) return;
      if (before && [400,422].includes(error.status)) return load(null, true);
      report = null;
      results.replaceChildren();
      notice.classList.add("error");
      notice.textContent = [401,403].includes(error.status) ? "Administrator access is required."
        : "Could not check activity. Apply to try again.";
      if ([401,403].includes(error.status)) filters.hidden = true;
    } finally {
      if (current()) results.removeAttribute("aria-busy");
    }
  }

  function render(offset) {
    const {total, groups, recent, next_before:next, service:app} = report;
    const title = node("h3", app ? app.label : "All gateway applications");
    title.tabIndex = -1;
    const head = node("div", "", "gateway-title");
    if (app) head.append(button("All apps", () => { service = alias = ""; load(); }, "quiet"));
    head.append(title);
    if (app) head.append(node("span", states[app.state], "badge"));
    if (app && groups[0]?.reference) head.append(node("small", groups[0].reference));
    const stats = node("dl", "", "gateway-stats");
    function stat(name, value, note) {
      const item = node("div");
      item.append(node("dt", name), node("dd", value));
      if (note) item.append(node("small", note));
      stats.append(item);
    }
    stat("Known spend", price(total), total.estimated_nanos == null ? "" : exactCost(total.estimated_nanos) + " estimated");
    stat("Measured tokens", tokens(total), integer(total.metered) + " of " + integer(total.dispatched) + " attempts");
    stat("Requests", integer(total.requests), integer(total.dispatched) + " attempted");
    stat("Failed", integer(total.failed), integer(total.pending) + " pending");
    results.replaceChildren(head, stats);
    const gaps = [];
    if (total.unpriced) gaps.push(integer(total.unpriced) + " without a price");
    if (total.dispatched < total.requests) gaps.push(integer(total.requests - total.dispatched) + " with no attempt recorded");
    if (gaps.length) results.append(node("p", gaps.join(" \u00b7 "), "gateway-gaps"));
    if (app) {
      const select = node("select");
      select.add(new Option("All aliases", ""));
      for (const key of app.aliases) select.add(new Option(key, key));
      select.value = alias;
      select.onchange = () => { alias = select.value; load(); };
      const label = node("label", "Public alias", "gateway-alias");
      label.append(select);
      results.append(label);
    }
    if (!total.requests) {
      results.append(node("p", "No requests for these dates and filters."));
    } else {
      if (!alias) results.append(groupTable(groups));
      if (app) {
        const list = node("div", "", "gateway-requests");
        for (const record of recent) list.append(requestRow(record));
        results.append(node("h4", "Request history"), list);
      }
      if (next) results.append(button(app ? "Older requests" : "More applications", event => {
        event.currentTarget.disabled = true;
        load(next);
      }));
    }
    if (offset) {
      results.querySelectorAll(app ? ".gateway-requests summary" : ".gateway-group button")[offset]?.focus();
    } else if (document.activeElement === document.body || !filters.contains(document.activeElement)) {
      title.focus();
    }
  }

  function groupTable(groups) {
    const table = node("table", "", "gateway-group");
    const kind = service ? "Public alias" : "Application";
    table.setAttribute("aria-label", service ? "Usage by alias" : "Usage by application");
    const header = table.createTHead().insertRow(), rows = table.createTBody();
    const columns = [kind, "Requests", "Tokens", "Known spend", "Failed"];
    for (const column of columns) header.append(Object.assign(node("th", column), {scope:"col"}));
    for (const row of groups) {
      const tr = rows.insertRow();
      const link = button(service ? row.alias : row.label, () => {
        if (service) alias = row.alias;
        else service = row.service_id;
        load();
      }, "quiet");
      const cell = tr.insertCell();
      cell.append(link);
      if (!service) {
        const note = states[row.state] + (row.reference ? " / " + row.reference : "");
        const caption = node("small", note);
        caption.id = "gateway-app-" + row.service_id;
        link.setAttribute("aria-describedby", caption.id);
        cell.append(caption);
      }
      [integer(row.requests), tokens(row), price(row), integer(row.failed)].forEach((value,i) => {
        const field = tr.insertCell();
        field.dataset.label = columns[i+1];
        field.append(value);
        if (i === 1 && row.metered && row.metered < row.dispatched)
          field.append(node("small", integer(row.dispatched - row.metered) + " unknown"));
        if (i === 2 && row.unpriced) field.append(node("small", integer(row.unpriced) + " unpriced"));
      });
    }
    return table;
  }

  function requestRow(row) {
    const item = node("details"), summary = node("summary");
    const charge = row.cost_nanos === null ? "Unknown" : exactCost(row.cost_nanos);
    const title = node("span", row.alias);
    title.append(node("small", stamp(row.reserved_at)));
    const outcome = node("span", outcomes[row.status]);
    if (!["reserved","pending","success"].includes(row.status)) outcome.className = "gateway-gaps";
    summary.append(title, outcome, node("b", charge));
    const breakdown = node("dl");
    const line = (label,value) => breakdown.append(node("dt", label), node("dd", value));
    line("Price source", {reported:"Reported", estimate:"Estimated", free:"Free profile"}[row.cost_source] || "Unknown");
    line("Reserved", exactCost(BigInt(row.ceiling_micros) * 1000n));
    line("Input / output", row.input_tokens == null ? "Unknown" : integer(row.input_tokens) + " / " + integer(row.output_tokens));
    if (row.call_id) line("Usage ID", row.call_id);
    item.append(summary, breakdown);
    if (row.status === "success") item.append(node("small", "Client delivery is not tracked."));
    return item;
  }
  load();
}
