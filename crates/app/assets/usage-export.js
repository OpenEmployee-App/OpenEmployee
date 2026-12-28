// A CSV is built only from verified typed accounting fields. Profile names,
// provider responses and other free text never become spreadsheet cells.
const uuid = value => typeof value === "string" && /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(value);
const whole = value => typeof value === "string" && /^(0|[1-9][0-9]{0,37})$/.test(value);
const units = ["input_tokens", "cached_tokens", "output_tokens", "reasoning_tokens"];
const check = condition => { if (!condition) throw new Error("Incomplete usage export"); };
const amount = nanos => {
  if (nanos == null) return "";
  const digits = String(nanos).padStart(10, "0");
  return digits.slice(0, -9) + "." + digits.slice(-9).replace(/0+$/, "").padEnd(2, "0");
};

function prepare({selection, lines, totals}, scope) {
  check(Object.keys(scope).every(key => scope[key] === selection[key]));
  check(!scope.team || uuid(scope.team));
  check(Array.isArray(lines) && lines.length <= 5000 && lines.length === totals.calls);
  const seen = new Set();
  const counts = {failed:0, pending:0, finished_unpriced:0, metered:0,
    reported_calls:0, estimated_calls:0, free_calls:0};
  const sums = {reported_nanos:0n, estimated_nanos:0n, reserved_micros:0n,
    pending_reserved_micros:0n, unpriced_reserved_micros:0n};
  const csv = [["day", "scope", ...(scope.team ? ["seat_id"] : []), "usage_id", "profile_id",
    "attribution", "purpose", "status", "price_source", "known_usd", "reserved_usd",
    "pending_reserved_usd", "unpriced_reserved_usd", ...units].join(",")];
  for (const row of lines) {
    check(uuid(row.usage_id) && !seen.has(row.usage_id) && uuid(row.profile_id));
    seen.add(row.usage_id);
    check(typeof row.day === "string" && /^\d{4}-\d\d-\d\d$/.test(row.day) &&
      row.day >= scope.from && row.day <= scope.to);
    check(["worker", "shared"].includes(row.attribution) &&
      (scope.team && row.attribution === "worker" ? uuid(row.seat_id) : row.seat_id === null));
    check(typeof row.purpose === "string" && /^[a-z][a-z_]*$/.test(row.purpose));
    const pending = row.status === "pending", failed = ["rejected", "unavailable", "invalid"].includes(row.status);
    check(pending || failed || row.status === "success");
    const source = row.cost_source, priced = row.cost_nanos !== null;
    check(whole(row.reserved_micros) && (priced
      ? whole(row.cost_nanos) && ["reported","estimate","free"].includes(source)
      : source === null));
    check(source !== "free" || row.cost_nanos === "0");
    check(units.every(key => row[key] === null || whole(row[key])));
    const metered = row.input_tokens !== null, reserved = BigInt(row.reserved_micros);
    check(metered === (row.output_tokens !== null));
    check(row.cached_tokens === null || (metered && BigInt(row.cached_tokens) <= BigInt(row.input_tokens)));
    check(row.reasoning_tokens === null || (metered && BigInt(row.reasoning_tokens) <= BigInt(row.output_tokens)));
    const unpriced = !pending && !priced;

    check((!scope.profile || row.profile_id === scope.profile) && (!scope.seat || row.seat_id === scope.seat));
    check((!scope.purpose || row.purpose === scope.purpose) &&
      (!scope.attribution || row.attribution === scope.attribution));
    check((!scope.cost || (scope.cost === "unknown" ? !priced : source === scope.cost)) &&
      (!scope.failed || failed) && (!scope.over || priced && BigInt(row.cost_nanos) > reserved * 1000n));
    check(!scope.missing || {pending, price:unpriced, tokens:!pending && !metered}[scope.missing]);
    if (failed) counts.failed++;
    if (metered) counts.metered++;
    if (pending) {
      counts.pending++;
      sums.pending_reserved_micros += reserved;
    }
    if (unpriced) {
      counts.finished_unpriced++;
      sums.unpriced_reserved_micros += reserved;
    }
    if (priced) {
      const kind = source === "estimate" ? "estimated" : source;
      counts[kind + "_calls"]++;
      if (kind !== "free") sums[kind + "_nanos"] += BigInt(row.cost_nanos);
    }
    sums.reserved_micros += reserved;
    const held = amount(reserved * 1000n);
    csv.push([row.day, scope.team || "company", ...(scope.team ? [row.seat_id] : []),
      row.usage_id, row.profile_id, row.attribution, row.purpose, row.status,
      source || (pending ? "awaiting" : "unpriced"), amount(row.cost_nanos), held,
      pending ? held : "", unpriced ? held : "", ...units.map(key => row[key])].join(","));
  }
  check(Object.keys(counts).every(key => counts[key] === totals[key]));
  check(Object.keys(sums).every(key => String(sums[key]) === totals[key]));
  return { totals, csv: csv.join("\r\n") + "\r\n" };
}

export function exportUsage({ api, area, node, button, exactCost, scope, date, filters, data,
  trigger, current, refresh, denied }) {
  const dialog = node("dialog", "", "usage-dialog statement-dialog usage-export");
  dialog.setAttribute("aria-label", "Export usage");
  const header = node("div", "", "usage-row"), close = button("Close", () => dialog.close());
  header.append(node("h2", "Export usage"), close);
  const body = node("div", "", "statement-body"), summary = node("div", "", "statement-result");
  body.tabIndex = 0;
  body.setAttribute("role", "region");
  body.setAttribute("aria-label", "Export totals");
  const notice = node("p", "", "notice");
  notice.setAttribute("role", "status");
  const controls = node("div", "", "usage-actions");
  const save = button("Download CSV", () => read(true), "");
  const retry = button("Try again", () => read(false));
  controls.append(retry, save);
  body.append(node("strong", scope + " / " + date + " UTC"), summary, notice);
  dialog.append(header, body, controls);
  area.append(dialog);
  let draft, stale = false;
  const active = () => current() && dialog.open && dialog.isConnected;
  dialog.onclose = () => {
    draft = null;
    dialog.remove();
    if (!current()) return;
    if (stale) refresh();
    else if (trigger.isConnected && document.activeElement === document.body) trigger.focus();
  };
  const query = new URLSearchParams({export:"true"});
  for (const [key, value] of Object.entries(filters)) if (value) query.set(key, value);
  const total = data.series.find(row => row.dimension === "total");
  function show({totals:t}) {
    const known = BigInt(t.reported_nanos) + BigInt(t.estimated_nanos);
    const priced = t.reported_calls + t.estimated_calls + t.free_calls;
    const money = micros => exactCost(BigInt(micros) * 1000n);
    const facts = node("dl");
    const item = (label, value) => facts.append(node("dt", label), node("dd", value));
    const count = value => value.toLocaleString("en-US");

    if (t.reported_calls) item("Reported", exactCost(t.reported_nanos));
    if (t.estimated_calls) item("Estimated", exactCost(t.estimated_nanos));
    item("Reserved", money(t.reserved_micros));
    item("Pending", count(t.pending) + " / " + money(t.pending_reserved_micros) + " reserved");
    item("Finished without a price", count(t.finished_unpriced) + " / " + money(t.unpriced_reserved_micros) + " reserved");
    item("Failed", count(t.failed));
    item("With token counts", count(t.metered));
    item("Known spend", priced ? exactCost(known) : "Unknown");
    summary.replaceChildren(node("h3", count(t.calls) + (t.calls === 1 ? " request" : " requests")), facts,
      node("small", "Includes all pages. Reservations are not charges. Missing prices and counts are blank in the CSV."));
  }

  function download(csv) {
    const link = node("a");
    link.download = "openemployee-usage-" + filters.from + "-" + filters.to + ".csv";
    link.href = URL.createObjectURL(new Blob([csv], {type:"text/csv;charset=utf-8"}));
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  }

  async function read(confirm) {
    const before = draft;
    if (confirm && !before) return;
    draft = null;
    retry.hidden = true;
    save.hidden = !confirm;
    save.disabled = true;
    notice.classList.remove("error");
    notice.textContent = confirm ? "Checking for changes..." : "Checking all matching requests...";
    try {
      const response = await api("/usage?" + query);
      if (!active()) return;
      const next = prepare(response, filters);
      const t = next.totals;
      const revised = before && next.csv !== before.csv;
      const sinceLoad = ["calls","failed","pending","metered","finished_unpriced","reported_calls",
        "estimated_calls","free_calls","reported_nanos","estimated_nanos"].some(k => Number(t[k]) !== total[k]) ||
        ["reserved_micros","pending_reserved_micros","unpriced_reserved_micros"].some(k => t[k] !== data.coverage?.[k]);
      if (revised || sinceLoad) stale = true;
      if (!t.calls) {
        summary.replaceChildren();
        save.hidden = true;
        notice.textContent = "No requests match this selection.";
        return;
      }
      show(next);
      draft = next;
      save.hidden = save.disabled = false;
      if (confirm && !revised) {
        download(next.csv);
        notice.textContent = "CSV prepared for download.";
      } else if (revised || sinceLoad) {
        notice.textContent = "Usage changed. Review the updated figures before downloading.";
      } else notice.textContent = "";
      if (confirm && (document.activeElement === document.body || document.activeElement === dialog)) save.focus();
    } catch (error) {
      if (!active()) return;
      draft = null;
      summary.replaceChildren();
      save.hidden = true;
      if ([401,403,404].includes(error.status)) {
        dialog.close();
        denied();
        return;
      }
      notice.classList.add("error");
      notice.textContent = error.status === 422 ? "Narrow the selection to 5,000 requests or fewer."
        : "The complete report could not be verified. No file was created.";
      retry.hidden = error.status === 422;
    }
  }
  dialog.showModal();
  read(false);
}
