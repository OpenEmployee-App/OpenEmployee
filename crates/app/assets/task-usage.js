const number = n => n == null ? "Unknown" : n.toLocaleString("en-US");
const purposes = {
  task:"Worker call", document:"Document review", vision:"Image review",
  worker_embedding:"Search embedding", worker_rerank:"Search ranking"
};
const states = {
  reserved:"Reserved", pending:"Pending", success:"Completed",
  invalid:"Invalid reply", unavailable:"Unavailable", rejected:"Rejected"
};

// Keep exact billed nanodollars, even below one cent.
function price(nanos) {
  const whole = nanos / 1000000000n;
  const cents = (nanos % 1000000000n).toString().padStart(9,"0").replace(/0+$/,"").padEnd(2,"0");
  return "$" + number(whole) + "." + cents;
}

const reserved = micros => price(BigInt(micros) * 1000n);
const tokens = row => row.input_tokens == null || row.output_tokens == null
  ? "Unknown" : number(BigInt(row.input_tokens) + BigInt(row.output_tokens));

function charge(row) {
  if (row.cost_source === "free") return "Free";
  if (row.status === "pending") return "Awaiting price";
  if (row.status === "reserved") return "Not sent";
  return row.cost_nanos == null ? "Unpriced" : price(BigInt(row.cost_nanos));
}

export function taskUsage({api, node, task, owner, current, usage}) {
  const panel = node("details", "", "task-usage");
  const title = node("summary", "Usage and cost");
  const body = node("div");
  const status = node("p", "", "notice");
  status.setAttribute("role","status");
  panel.hidden = true;
  panel.append(title,status,body);
  let turn = 0;
  Promise.resolve(usage.permissions()).then(access => {
    if (access?.company_usage || access?.teams.some(team => team.id === owner?.budget_team)) {
      panel.hidden = false;
    }
  }).catch(() => {});

  function facts(pairs, style) {
    const list = node("dl","",style);
    for (const [label,value] of pairs) {
      const fact = node("div");
      fact.append(node("dt", label), node("dd", value));
      list.append(fact);
    }
    return list;
  }

  function attempt(row, index) {
    const item = node("details","","task-call");
    const summary = node("summary");
    const name = node("span", purposes[row.purpose] || "Reservation");
    const at = new Date(row.started_at || row.reserved_at);
    const time = node("time",at.toLocaleString(undefined,{month:"short",day:"numeric",hour:"numeric",minute:"2-digit"}));
    time.dateTime = at.toISOString();
    name.append(time);
    const state = node("span", states[row.status] || "Unknown","task-call-state");
    if (["invalid","unavailable","rejected"].includes(row.status)) state.classList.add("error");
    const cost = node("strong",charge(row));
    if (row.cost_source === "estimate") cost.append(node("small","Estimated"));
    summary.append(node("span",String(index+1),"call-index"),name,state,cost);
    const fields = [["Reserved",reserved(row.reserved_micros)]];
    if (row.cost_source) fields.push(["Price",({free:"Free",estimate:"Estimated",reported:"Reported"})[row.cost_source]]);
    if (!["reserved","pending"].includes(row.status)) {
      fields.push(["Input tokens",number(row.input_tokens)],["Output tokens",number(row.output_tokens)],
        ["Cached input",number(row.cached_tokens)],["Reasoning",number(row.reasoning_tokens)],
        ["Response time",row.latency_ms == null ? "Unknown" : number(row.latency_ms) + " ms"]);
    }
    item.append(summary,facts(fields,"call-facts"));
    return item;
  }

  function display({totals:t, attempts}) {
    if (!attempts.length) {
      body.append(node("p","No model use recorded for this task."));
      return;
    }
    const known = t.reported + t.estimated + t.free;
    const spend = known ? price(BigInt(t.reported_nanos) + BigInt(t.estimated_nanos))
      : t.unpriced ? "Unknown" : t.pending ? "Pending" : "No calls";
    const totals = facts([["Known spend",spend],["Reserved",reserved(t.reserved_micros)],
      ["Measured tokens",tokens(t)]],"task-call-totals");
    body.append(totals);
    const items = node("ul","","task-cost-detail");
    if (t.reported) items.append(node("li",price(BigInt(t.reported_nanos)) + " reported"));
    if (t.estimated) items.append(node("li",price(BigInt(t.estimated_nanos)) + " estimated"));
    if (t.unpriced) items.append(node("li",number(t.unpriced) + " unpriced"));
    if (t.pending) items.append(node("li",number(t.pending) + " pending"));
    if (items.childElementCount) body.append(items);
    const note = t.metered < t.calls ? "Tokens recorded for " + t.metered + " of " + t.calls + " calls." : "";
    if (note) body.append(node("p",note,"task-cost-coverage"));
    if (t.over_ceiling) body.append(node("p", t.over_ceiling === 1 ? "1 charge exceeded its reservation."
      : number(t.over_ceiling) + " charges exceeded their reservations.", "task-cost-coverage"));
    const events = node("div","","task-call-list");
    events.append(node("h5",attempts.length === 1 ? "1 attempt" : number(attempts.length) + " attempts"));
    for (const [index, row] of attempts.entries()) events.append(attempt(row,index));
    body.append(events);
  }

  async function load() {
    const ticket = ++turn;
    const active = () => ticket === turn && panel.isConnected && panel.open && current();
    body.replaceChildren();
    if (!active()) return;
    status.classList.remove("error");
    status.textContent = "Loading usage...";
    try {
      const report = await api("/tasks/" + encodeURIComponent(task.id) + "/usage");
      if (!active()) return;
      if (report.task_id !== task.id || report.seat_id !== task.seat_id || report.revision !== task.revision ||
          report.attempts.length !== report.totals.reservations) throw new Error("Stale usage");
      display(report);
      status.textContent = "";
    } catch (error) {
      if (!active()) return;
      body.replaceChildren();
      if ([401,403,404].includes(error.status)) {
        const focused = panel.contains(document.activeElement);
        panel.remove();
        if (focused) document.getElementById("refresh-detail")?.focus();
        return;
      }
      status.classList.add("error");
      status.textContent = "Usage could not be confirmed. Refresh the task to check again.";
    }
  }
  panel.ontoggle = load;
  return panel;
}
