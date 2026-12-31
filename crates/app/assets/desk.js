import { packageDesk } from "./packages.js";
import { roleStudio } from "./teaching.js";
import { onboardingDesk } from "./onboarding.js";
import { qualificationDesk } from "./qualification.js";
import { roundDesk } from "./rounds.js";
import { handoffDesk } from "./peer-desk.js";
import { roundPlanner } from "./round-plan.js";
import { scheduleDesk } from "./round-schedules.js";
import { taskFiles, resultPicker, sharedFile } from "./files.js";
import { browserSignIn, taskActivity, taskDiagnostics } from "./task-activity.js";
import { taskUsage } from "./task-usage.js";
import { issuePublication, postingReferences } from "./issue-publication.js";
import { issueImport } from "./issue-import.js";
import { taskMeeting } from "./task-meeting.js";
import { modelRecovery } from "./model-recovery.js";
import { requestActions } from "./request-actions.js";
import { learningHistory } from "./learning.js";
import { linkedCommitments } from "./commitments.js";
import { engineeringDesk } from "./engineering.js";
import { modelDesk } from "./models.js";
import { mcpSetup } from "./mcp-setup.js";
import { searchProviders } from "./search-providers.js";
import { mailDesk, mailEvidence } from "./mail.js";
import { supportReview, verifiedZendeskReply, zendeskReply } from "./support-review.js";
import { usageDesk } from "./usage.js";
import { briefMath, describeOperation } from "./brief-math.js";
import { employeeHelp, icon, workspace } from "./workspace.js";
import { workspaceEvidence } from "./computer.js";
import { employeeSetup } from "./employee-setup.js";
import { labelRoster } from "./employee-labels.js";
import { setupPasskeys } from "./passkeys.js";
import { swarmDesk } from "./swarms.js";
import { mobilePairing } from "./mobile-pairing.js";

const byId = id => document.getElementById(id);
let session = "";
let selected = null;
let profileList = [];
let submissionKey;
let assignmentVisit = 0;
let briefCitation;
let briefCalculation;
let sourceDraft;
let connectionGeneration = 0;
let dismissPairing;
let sharedInterviews;
let inspectionGeneration = 0;
// An approval can outlive its drawer. Reopening must wait for that exact request.
const pendingApprovals = new Map();
const pendingRequests = new Map();
const pendingMeetings = new Map();
const pendingLearning = new Map();
const packages = packageDesk({ api, byId, node });
const models = modelDesk({ api, byId, node, openUsage: () => usage.open("company") });
const mcp = mcpSetup({ api, byId, node });
const swarms = swarmDesk({ api, byId, node, inspect, roster: () => profileList });
const webSearch = searchProviders({ api, byId, node });
const mail = mailDesk({ api, byId, node });
const imports = issueImport({ api, byId, node, completed: async (task, provider) => {
  const generation = connectionGeneration, visit = assignmentVisit;
  byId("assignment-dialog").close();
  clearBrief();
  byId("title").value = "";
  if (!await refreshAssignment(generation, visit)) return;
  const inspection = inspectionGeneration + 1;
  try {
    await inspect(task, "tracker", null, provider + " issue assigned.");
  } catch (error) {
    if (generation === connectionGeneration && inspectionGeneration === inspection &&
        selected === task && byId("task-dialog").open) report(error);
  }
} });
const setup = employeeSetup({ api, byId, node, refresh, refreshAccess: () => usage.connect(true),
  employee: id => board.owner(id), revealEmployee: id => board.revealEmployee(id),
  navigate: (key, employee) => usage.open(key, employee) });
const handoffs = handoffDesk({ api, byId, node, refresh, navigate: key => usage.open(key),
  inspect: id => inspect(id).catch(report) });
const board = workspace({ api, byId, node, inspect, report, message, refresh, setup, discovery: discoveryPanel, onSpace: handoffs.show,
  loadAccess: () => usage.connect(),
  showHandoffs: handoffs.review,
  showRound: id => { usage.open("rounds"); rounds.openRound(id, true); },
  navigate: (key, employee) => usage.open(key, employee), assign: newTask, disconnect: () => connect(""),
  dismiss: () => {
    if (!byId("round-plan").hidden) return;
    selected = null;
    inspectionGeneration++;
    byId("detail").replaceChildren();
  }
});
const usage = usageDesk({ api, byId, node, board, connect, updateBudget: () => models.refresh().catch(report), inspect: id => inspect(id)
  .then(() => byId("detail").scrollIntoView()).catch(report) });
const studio = roleStudio({ byId, node, api, teach: pack => onboarding.startWith(pack) });
const onboarding = onboardingDesk({ api, byId, node, studio });
const qualifications = qualificationDesk({ api, byId, node, inspect: id => inspect(id)
  .then(() => byId("detail").scrollIntoView()).catch(report) });
const planner = roundPlanner({ api, byId, node, reveal: () => {
  byId("task-dialog").close();
  usage.open("rounds");
}, back: id => inspect(id).catch(report), scheduled: schedule => schedules.show(schedule.id), saved: round => {
  rounds.saved(round);
  refresh(true).catch(report);
} });
const rounds = roundDesk({ api, byId, node, forgetPlan: planner.clear, openTasks: () => {
  usage.open("desk");
  byId("task-search").focus();
}, inspect: id => inspect(id)
  .then(() => byId("detail").scrollIntoView()).catch(report) });
const schedules = scheduleDesk({ api, byId, node, openRound: rounds.openRound });

function message(text, error = false) {
  const box = byId("task-dialog").open ? byId("detail-notice") || byId("detail") : byId("notice");
  box.textContent = text;
  box.classList.toggle("error", error);
}

function node(tag, text, className) {
  const item = document.createElement(tag);
  if (text) item.textContent = text;
  if (className) item.className = className;
  return item;
}

async function api(path, options = {}, receiveHeaders) {
  const identity = session;
  const generation = connectionGeneration;
  const current = () => identity === session && generation === connectionGeneration;
  const headers = new Headers(options.headers);
  if (session?.desk) headers.set("X-OpenEmployee-Desk", session.desk);
  else headers.set("Authorization", "Bearer " + session);
  if (options.body) headers.set("Content-Type", options.body instanceof File ? "application/octet-stream" : "application/json");
  const install = /^\/chat-setup\/slack\/[a-f0-9-]{36}\/install$/.test(path) && options.method === "POST";
  const sourceSignIn = /^\/knowledge\/sources\/[a-f0-9-]{36}\/oauth\/start$/.test(path) && options.method === "POST";
  let result;
  try {
    result = await fetch("/api/v1" + path, { ...options, headers, cache: "no-store",
      credentials: install || sourceSignIn || session?.desk ? "same-origin" : "omit" });
  } catch (error) {
    if (!current()) throw new Error("Session changed.");
    if (!(error instanceof TypeError)) throw error;
    throw new Error(navigator.onLine ? "Could not reach OpenEmployee. Check your connection."
      : "You’re offline. Reconnect to continue.", {cause:error});
  }
  if (!current()) throw new Error("Session changed.");
  if (!result.ok) {
    const data = await result.json().catch(() => ({}));
    if (!current()) throw new Error("Session changed.");
    const error = new Error(data.error?.message || "The request could not be completed.");
    error.status = result.status;
    error.code = data.error?.code;
    // A permission denial concerns one operation. An ended desk sign-in
    // invalidates the entire view, including any open review or editor.
    if (result.status === 401 && identity && !document.body.classList.contains("signed-out") &&
        path !== "/local/passkeys/logout") {
      await connect("", { ended:true });
    }
    throw error;
  }
  receiveHeaders?.(result.headers);
  if (result.status === 204) return;
  const type = result.headers.get("content-type");
  if (type === "application/octet-stream" || type?.startsWith("text/plain")) {
    const output = type === "application/octet-stream" ? await result.arrayBuffer() : await result.text();
    if (!current()) throw new Error("Session changed.");
    return output;
  }
  const data = await result.json();
  if (!current()) throw new Error("Session changed.");
  if (path !== "/seats" || options.method || !data.next_after) return data;
  // All pickers must see the same authorized roster, including older teams
  // whose only eligible employee sorts beyond the first page.
  const rows = new Map(data.items.map(s => [s.id,s])), seen = new Set();
  let cursor = data.next_after;
  while (cursor) {
    if (seen.has(cursor)) throw new Error("The directory changed. Refresh to load the current employees.");
    seen.add(cursor);
    const next = await api("/seats?after=" + encodeURIComponent(cursor));
    if (!current()) throw new Error("Session changed.");
    if (!next.items.length) throw new Error("The directory changed. Refresh to load the current employees.");
    for (const employee of next.items) rows.set(employee.id,employee);
    cursor = next.next_after;
  }
  return {items:Array.from(rows.values())};
}

function showList(target, rows, empty, display) {
  target.replaceChildren(...(rows.length ? rows.map(display) : [node("li", empty)]));
}

function newTask(seat, fromKnowledge = false) {
  if (!session) return;
  assignmentVisit++;
  byId("assignment-status").textContent = "";
  if (!fromKnowledge) {
    discardSourceDraft();
    if (document.querySelector(".work-grid").hidden) usage.open("desk");
  }
  if (seat && byId("seat").value !== seat) {
    byId("seat").value = seat;
    submissionKey = undefined;
  }
  byId("assignment-error").textContent = "";
  showExample();
  const dialog = byId("assignment-dialog");
  // Knowledge and Tasks share this editor. Its old parent is hidden in Knowledge.
  if (fromKnowledge) byId("main").append(dialog);
  if (!dialog.open) dialog.showModal();
  loadIssues();
  checkTaskTitle();
  byId("title").focus();
}

function loadIssues() {
  const current = profileList.find(seat => seat.id === byId("seat").value);
  imports.load(current && current.mode !== "replay" && !briefCitation && !briefCalculation &&
    !current.paused && !current.release_pending ? current.id : "");
}

let exampleInput = "";
function selectedQueue() {
  const value = byId("seat").value;
  return value.startsWith("queue:") ? value.slice(6) : "";
}

let referenceQueue = "", referenceKind = "";
function queueFields() {
  const queue = selectedQueue(), reference = byId("queue-reference");
  // A customer or project code identifies a relationship in just one
  // queue. Rebuilding the same picker after a refresh is not a switch.
  if (queue !== referenceQueue) reference.value = "";
  const kind = reference.value;
  if (queue !== referenceQueue || kind !== referenceKind) byId("queue-code").value = "";
  referenceQueue = queue;
  referenceKind = kind;
  const queued = Boolean(queue);
  byId("queue-details").hidden = byId("queue-reference").disabled = !queued;
  byId("queue-code").hidden = byId("queue-code").disabled =
    byId("queue-code-label").hidden = !(queued && kind);
  byId("queue-code-label").textContent = kind === "project" ? "Project code" : "Customer code";
  byId("queue-code").placeholder = kind === "project" ? "Example: WEB-24" : "Example: ACME-17";
  byId("queue-advice").textContent = kind
    ? "Use the same code each time. We’ll try the usual employee first. The code is for routing only."
    : "This goes to an available employee with the fewest open tasks. Choose a customer or project to prefer the same employee next time.";
  if (queued) {
    const selected = byId("seat").selectedOptions[0];
    byId("seat-hint").textContent = selected.dataset.summary;
    byId("seat-hint").hidden = false;
  }
  byId("assignment-kind").hidden = byId("assignment-kind").disabled = queued;
  document.querySelector('label[for="assignment-kind"]').hidden = queued;
  byId("structured-input").hidden = byId("assignment-kind").value === "issue" || (queued && !byId("input").value.trim());
  const group = byId("seat").querySelector("optgroup");
  if (group) group.disabled = Boolean(briefCitation || briefCalculation || byId("assignment-kind").value !== "standard");
}

function showExample() {
  loadIssues();
  const current = profileList.find(seat => seat.id === byId("seat").value);
  const hint = byId("seat-hint"), input = byId("input");
  hint.textContent = !current && byId("seat").options.length === 1
    ? "You don’t have an AI employee you can assign work to yet. Ask your team owner for access."
    : !current ? "" : current.release_pending ? "New work will wait for release approval."
    : current.paused ? "This employee is paused. New work will wait."
    : current.mode === "replay" ? "Practice mode uses a sample record and makes no live changes."
      : current.mode === "shadow" ? "Shadow mode can review information but cannot make changes." : "";
  hint.hidden = !hint.textContent;
  if (exampleInput && input.value === exampleInput) {
    if (current?.mode === "replay" && input.dataset.exampleSeat === current.id) return;
    input.value = "";
  }
  exampleInput = "";
  queueFields();
  if (!current || current.mode !== "replay" || input.value || byId("assignment-kind").value !== "standard") return;
  input.dataset.exampleSeat = current.id;
  input.value = exampleInput = JSON.stringify({
    resource: "demo/" + current.role + "/" + crypto.randomUUID(),
    field: "status", value: "complete", expected_revision: 0
  }, null, 2);
}

function assignmentMode() {
  const research = byId("assignment-kind").value === "research";
  const issue = imports.mode();
  byId("brief-source").hidden = !briefCitation && !(research && briefCalculation);
  byId("brief-editor").hidden = !research;
  byId("standard-fields").hidden = byId("task-instructions").disabled = research;
  byId("input-label").hidden = research;
  byId("input").hidden = byId("input").disabled = research;
  for (const id of ["brief-fields", "brief-question", "brief-purpose"]) byId(id).disabled = !research;
  for (const row of byId("brief-specs").children) row.disabled = !research;
  calculations.refresh();
  refreshBriefPurpose();
  byId("send").textContent = research ? "Request research" : issue ? "Review assignment" : "Assign task";
  showExample();
  submissionKey = undefined;
}

function clearBrief() {
  imports.reset();
  exampleInput = "";
  if (selectedQueue()) byId("seat").value = "";
  byId("queue-reference").value = byId("queue-code").value = "";
  byId("input").value = byId("task-instructions").value = "";
  byId("structured-input").open = false;
  briefCitation = briefCalculation = undefined;
  byId("brief-source").replaceChildren();
  byId("brief-source").hidden = true;
  byId("brief-fields").value = byId("brief-question").value = "";
  byId("brief-purpose").value = "draft";
  byId("brief-fields").setCustomValidity("");
  byId("brief-question").setCustomValidity("");
  byId("brief-formats").open = false;
  byId("brief-formats").hidden = true;
  byId("brief-specs").replaceChildren();
  calculations.clear();
  byId("assignment-kind").value = "standard";
  assignmentMode();
}

function requestedFields() {
  return byId("brief-fields").value.split(",").map(value => value.trim().replace(/\s+/g, "_"));
}

const briefField = /^[a-z0-9][a-z0-9._-]{0,95}$/i;
const calculations = briefMath({ byId, node, briefField, edited: () => { submissionKey = undefined; } });

function refreshBriefPurpose() {
  const goal = byId("brief-purpose");
  const reconcile = goal.value === "reconcile";
  const assess = goal.value === "assess";
  const attached = Boolean(briefCitation || briefCalculation);
  byId("brief-assess").disabled = attached;
  byId("brief-packet-option").hidden = attached || assess;
  byId("brief-packet").disabled = goal.disabled || attached || assess;
  if (goal.disabled || attached) byId("brief-packet").checked = false;
  byId("brief-hint").textContent = assess
    ? "Separate up to eight field names with commas. Use standard checks."
    : "Separate up to 24 field names with commas.";
  byId("brief-purpose-hint").textContent = assess
    ? "The employee can propose a plan, flag a decision for you or report what happened. If the owner enables a second reading, the same model checks a complete file again. This does not approve any action."
    : reconcile ? "Choose a business record that shows what happened." : "Use a draft for facts, estimates and plans.";
  const field = byId("brief-outcome-field");
  const selected = field.value;
  field.replaceChildren(new Option("Choose a field", ""));
  byId("brief-outcome").hidden = !reconcile;
  field.disabled = !reconcile || byId("assignment-kind").value !== "research";
  if (!reconcile) return refreshStatusRule();
  for (const row of byId("brief-specs").children) {
    if (row.querySelector(".brief-check").value !== "verbatim") continue;
    const name = row.dataset.field;
    field.add(new Option(name.replaceAll("_", " "), name));
  }
  if (selected && [...field.options].some(item => item.value === selected)) field.value = selected;
  byId("brief-outcome-hint").textContent = field.options.length === 1
    ? "Under Field types and instructions, choose Exact source text for a record ID, date, time or text field."
    : "Use a field like the signed receipt ID.";
  refreshStatusRule();
}

function refreshStatusRule() {
  const field = byId("brief-outcome-field");
  const toggle = byId("brief-status-check");
  const label = byId("brief-status-label");
  const value = byId("brief-status-value");
  const selected = field.disabled ? "" : field.value;
  byId("brief-outcome-hint").hidden = Boolean(selected);
  if (toggle.dataset.field !== selected) toggle.checked = false;
  toggle.dataset.field = selected;
  byId("brief-status-option").hidden = toggle.disabled = !selected;
  byId("brief-status-rule").hidden = label.disabled = value.disabled = !toggle.checked;
  label.setCustomValidity("");
  value.setCustomValidity("");
  if (!toggle.checked) label.value = value.value = "";
  for (const row of byId("brief-specs").children) {
    const source = row.querySelector(".brief-source-label");
    source.required = toggle.checked && row.dataset.field === selected;
    source.setAttribute("aria-label", "Source label for " + row.dataset.field.replaceAll("_", " ") +
      (source.required ? " (required)" : " (optional)"));
    source.parentElement.firstChild.textContent = source.required ? "Source label (required)" : "Source label (optional)";
    if (source.required && !source.value) byId("brief-formats").open = true;
  }
}

function readStatusRule(sourceLabel) {
  if (!byId("brief-status-check").checked) return;
  const label = byId("brief-status-label");
  const value = byId("brief-status-value");
  for (const field of [label, value]) {
    const text = field.value;
    if (text !== text.trim() || /[\p{Cc}\u2028\u2029]/u.test(text) || new TextEncoder().encode(text).length > 120) {
      field.setCustomValidity("Use one line of up to 120 bytes, without spaces at either end.");
    }
  }
  if (label.value.includes(":")) label.setCustomValidity("Enter just the label, without the colon.");
  if (label.value === sourceLabel) label.setCustomValidity("The status needs a different label from the evidence field.");
  return {label:label.value, equals:value.value};
}

function resetFieldCheck(row) {
  const kind = row.querySelector(".brief-kind").value;
  const check = row.querySelector(".brief-check");
  check.replaceChildren(new Option("Standard checks", ""));
  if (["text", "date", "time", "record_id"].includes(kind)) {
    check.append(new Option("Exact source text", "verbatim"));
  }
  if (["integer", "number"].includes(kind)) {
    check.append(new Option("Number in a source", "source_number"));
  }
  if (briefCalculation && (briefCalculation.percentage
      ? kind === "text" : ["text", "boolean", "integer", "number"].includes(kind))) {
    check.append(new Option("Reviewed calculation", "calculation"));
  }
  check.disabled = check.options.length === 1;
  check.parentElement.hidden = check.disabled;
  check.onchange();
}

function updateBriefFields() {
  const panel = byId("brief-specs");
  const existing = new Map([...panel.children].map(row => [row.dataset.field, row]));
  const names = new Set(requestedFields().slice(0,24).filter(name => briefField.test(name)));
  const rows = [];
  for (const name of names) {
    if (existing.has(name)) {
      rows.push(existing.get(name));
      continue;
    }
    const row = node("fieldset");
    row.dataset.field = name;
    const title = name.replaceAll("_", " ");
    const type = node("select", "", "brief-kind");
    const meaning = node("input", "", "brief-meaning");
    const checkLabel = node("label", "Evidence check");
    const check = node("select", "", "brief-check");
    const hint = node("small");
    hint.id = "brief-evidence-" + name;
    const source = node("label", "Source label (optional)");
    // Keep pasted line breaks visible to validation instead of silently joining them.
    const label = node("textarea", "", "brief-source-label");
    Object.assign(label, {rows:1, autocomplete:"off", autocapitalize:"off", spellcheck:false});
    label.setAttribute("aria-label", "Source label for " + title + " (optional)");
    label.setAttribute("aria-describedby", hint.id);
    label.oninvalid = () => { byId("brief-formats").open = true; };
    label.onfocus = () => label.scrollIntoView({block:"nearest"});
    source.append(label);
    const printed = node("label", "Printed unit (optional)");
    const unit = node("textarea", "", "brief-source-unit");
    Object.assign(unit, {rows:1, autocomplete:"off", autocapitalize:"off", spellcheck:false, placeholder:"For example, kg"});
    unit.setAttribute("aria-label", "Printed unit for " + title + " (optional)");
    unit.setAttribute("aria-describedby", hint.id);
    printed.append(unit);
    const updateUnit = () => {
      printed.hidden = unit.disabled = check.value !== "source_number" || !label.value;
      if (unit.disabled) {
        unit.value = "";
        unit.setCustomValidity("");
      }
    };
    label.oninput = () => { updateUnit(); calculations.refresh(); };
    unit.oninput = () => calculations.refresh();
    type.setAttribute("aria-label", "Type for " + title);
    meaning.setAttribute("aria-label", "Instructions for " + title);
    check.setAttribute("aria-label", "Evidence check for " + title);
    checkLabel.append(check);
    check.onchange = () => {
      source.hidden = label.disabled = !["verbatim", "source_number"].includes(check.value);
      if (label.disabled) {
        label.value = "";
        label.setCustomValidity("");
      }
      updateUnit();
      hint.hidden = !check.value;
      const help = {
        verbatim: 'For "Approved arrival: 2026-05-22", enter "Approved arrival". Match capitalization.',
        source_number: 'The amount must appear once. For "Weight: 42 kg", enter "Weight" and "kg". Leave the unit blank for a bare number or a percentage.',
        calculation: {
          boolean: "Use this for a calculation that ends in a yes or no comparison.",
          text: briefCalculation?.outputUnit === "percentage_points"
            ? "Keep the difference exactly as reviewed, including trailing zeros and pp."
            : briefCalculation?.percentage
            ? "Keep the percentage exactly as reviewed, including trailing zeros and the % sign."
            : "The value must match the final decimal display, including trailing zeros."
        }[type.value] || "The number must match the exact result and its display. For rounded amounts, choose Text."
      };
      hint.textContent = help[check.value] || "";
    };
    meaning.placeholder = "Describe the value to report";
    meaning.maxLength = 512;
    meaning.disabled = true;
    for (const [kind, label] of [["","Any format"],["text","Text"],["record_id","Record ID"],
      ["date","Date"],["time","Time (HH:MM)"],["integer","Whole number"],["number","Number"],["boolean","Yes or no"]]) {
      type.append(new Option(label, kind));
    }
    type.onchange = () => {
      meaning.disabled = !type.value;
      resetFieldCheck(row);
    };
    row.append(node("legend", title), type, meaning, checkLabel, hint, source, printed);
    resetFieldCheck(row);
    rows.push(row);
  }
  panel.replaceChildren(...rows);
  byId("brief-formats").hidden = !rows.length;
  calculations.refresh();
  refreshBriefPurpose();
}

function assignmentInput(title) {
  if (selectedQueue()) {
    if (briefCitation || briefCalculation || byId("assignment-kind").value !== "standard" || byId("input").value.trim()) {
      throw new Error("Choose a specific employee for research, attached evidence or advanced input.");
    }
    const kind = byId("queue-reference").value, code = byId("queue-code").value.trim();
    if (kind && !briefField.test(code)) {
      byId("queue-code").focus();
      throw new Error("Start the code with a letter or number. Use only letters A–Z, numbers, dots, hyphens or underscores.");
    }
    const instructions = byId("task-instructions").value.trim() || title;
    if (new TextEncoder().encode(instructions).length > 16384) {
      byId("task-instructions").focus();
      throw new Error("Shorten these instructions to fit 16,384 bytes.");
    }
    return {queue_id:selectedQueue(), title, instructions, reference:kind ? {kind, code} : undefined};
  }
  if (byId("assignment-kind").value !== "research") {
    const raw = byId("input").value.trim(), instructions = byId("task-instructions").value.trim();
    let data;
    try { data = raw ? JSON.parse(raw) : {}; } catch { data = null; }
    if (!data || Array.isArray(data) || typeof data !== "object" || (instructions && "request" in data)) {
      byId("structured-input").open = true;
      byId("input").focus();
      throw new Error(instructions && data && typeof data === "object" && "request" in data
        ? "Use either Instructions or the advanced request field." : "Enter a JSON object in Advanced input or leave it empty.");
    }
    if (instructions || !raw) data.request = instructions || title;
    if (briefCitation) {
      if ("knowledge_citations" in data || "reviewed_calculation" in data) {
        byId("structured-input").open = true;
        byId("input").focus();
        throw new Error("Remove the attached source before adding another source in Advanced input.");
      }
      data.knowledge_citations = [briefCitation];
    }
    return data;
  }
  const question = byId("brief-question").value.trim();
  const fields = requestedFields();
  if (profileList.find(s => s.id === byId("seat").value)?.mode === "replay") {
    byId("seat").focus();
    throw new Error("Choose a worker with an active research duty. Replay seats only use fixtures.");
  }
  if (!question || new TextEncoder().encode(question).length > 4096) {
    byId("brief-question").setCustomValidity("Enter a question of up to 4,096 bytes.");
  }
  if (fields.length > 24 || fields.some(field => !briefField.test(field))
      || new Set(fields.map(f => f.toLowerCase())).size !== fields.length) {
    byId("brief-fields").setCustomValidity("Use 1 to 24 distinct field names, such as Owner, Due date. Start with a letter or number and use up to 96 English letters, numbers, spaces, periods, hyphens or underscores.");
  }
  const specs = new Map();
  for (const row of byId("brief-specs").children) {
    const kind = row.querySelector(".brief-kind").value;
    if (!kind) continue;
    const meaning = row.querySelector(".brief-meaning");
    const description = meaning.value.trim();
    if (new TextEncoder().encode(description).length > 512) {
      byId("brief-formats").open = true;
      meaning.setCustomValidity("Shorten these instructions to 512 bytes or fewer.");
    }
    const support = row.querySelector(".brief-check").value;
    const spec = {kind, description: description || undefined, support: support || undefined};
    const label = row.querySelector(".brief-source-label");
    if (!label.disabled && label.value) {
      const value = label.value;
      if (value !== value.trim() || /[:\p{Cc}\u2028\u2029]/u.test(value)) {
        label.setCustomValidity("Enter just the label, without a colon, line breaks or spaces at either end.");
      } else if (new TextEncoder().encode(value).length > 120) {
        label.setCustomValidity("Shorten the source label to 120 bytes or fewer.");
      } else {
        spec.source_label = value;
      }
    }
    const unit = row.querySelector(".brief-source-unit");
    if (!unit.disabled && unit.value) {
      if (/[^\p{Alphabetic}]/u.test(unit.value) || new TextEncoder().encode(unit.value).length > 32) {
        byId("brief-formats").open = true;
        unit.setCustomValidity("Use letters only, matching the printed unit, up to 32 bytes.");
      } else spec.source_unit = unit.value;
    }
    specs.set(row.dataset.field, spec);
  }
  const derived = calculations.read(fields);
  const purpose = {kind: byId("brief-purpose").value};
  if (purpose.kind === "reconcile") {
    purpose.outcome_field = byId("brief-outcome-field").value;
    purpose.completion = readStatusRule(specs.get(purpose.outcome_field)?.source_label);
  }
  if (!byId("assign").reportValidity()) return;
  const input = {research_brief: {question, fields}};
  if (purpose.kind === "assess") {
    if (briefCitation || briefCalculation) {
      byId("brief-purpose").focus();
      throw new Error("Remove the attached source or calculation before assessing a case file.");
    }
    if (fields.length > 8) {
      byId("brief-fields").focus();
      throw new Error("Use up to eight fields for a case assessment, or choose Prepare a draft.");
    }
    if (derived.size || [...specs.values()].some(spec => spec.support)) {
      byId("brief-purpose").focus();
      throw new Error("To keep evidence checks or calculations, choose Prepare a draft or Reconcile a completed event.");
    }
    // An open assessment uses the existing packet request without a prescribed outcome.
    input.research_brief.review_packet = true;
  } else {
    input.research_brief.purpose = purpose;
  }
  if (specs.size) input.research_brief.field_specs = Object.fromEntries(specs);
  if (derived.size) input.research_brief.derived = Object.fromEntries(derived);
  if (!briefCitation && !briefCalculation && byId("brief-packet").checked) {
    input.research_brief.review_packet = true;
  }
  if (briefCitation) input.knowledge_citations = [briefCitation];
  if (briefCalculation) {
    const {id, digest} = briefCalculation;
    input.reviewed_calculation = {id, digest, seat_id:byId("seat").value};
  }
  return input;
}

function discoveryPanel(seat) {
  const box = node("details", "", "discovery");
  const heading = node("summary", "When idle");
  const notice = node("p", "", "notice");
  const path = "/seats/" + seat.id + "/discovery";
  notice.setAttribute("role", "status");
  notice.tabIndex = -1;
  box.append(heading, notice);
  let busy = false;
  function duration(minutes) {
    if (minutes % 1440 === 0) return minutes === 1440 ? "1 day" : (minutes / 1440) + " days";
    if (minutes % 60 === 0) return minutes === 60 ? "1 hour" : (minutes / 60) + " hours";
    return minutes === 1 ? "1 minute" : minutes + " minutes";
  }
  async function load(update) {
    if (busy || !box.isConnected || !box.open) return;
    busy = true;
    box.replaceChildren(heading,notice);
    notice.textContent = update ? "Saving..." : "Checking the role...";
    notice.classList.remove("error");
    try {
      const state = await api(path, update ? {method: "PUT", body: JSON.stringify(update)} : {});
      if (!box.isConnected || !box.open) return;
      const { duty, rule, enabled, role_digest } = state;
      if (!rule || !duty || role_digest !== seat.role_digest ||
          !["open_commitments","procedure_changes"].includes(rule.source)) {
        box.replaceChildren(heading, node("p", "The role changed. Refresh the directory."));
        return;
      }
      const procedures = rule.source === "procedure_changes";
      const action = node("button", procedures
        ? (enabled ? "Stop procedure reviews" : "Enable procedure reviews")
        : (enabled ? "Stop new follow-ups" : "Enable follow-ups"));
      action.type = "button";
      const proof = node("ul");
      for (const text of duty.evidence) proof.append(node("li", text));
      const check = "Every " + duration(rule.cadence_minutes) + (procedures
        ? ", review procedures published in the past " + duration(rule.horizon_minutes) + "."
        : ", check promises overdue or due within " + duration(rule.horizon_minutes) + ".");
      const used = state.started_today + " of " + rule.daily_limit + " started today (UTC)";
      const body = node("div","","idle-rule");
      body.append(node("strong", duty.description), node("p", check), node("span", used, "badge"));
      const evidence = node("details");
      evidence.append(node("summary","Evidence required"),proof);
      body.append(evidence);
      const collection = node("fieldset","","idle-collections");
      if (procedures) {
        const choices = state.collections || [];
        const label = choice => {
          const same = choices.filter(c => c.name.trim().toLowerCase() === choice.name.trim().toLowerCase());
          if (same.length < 2) return choice.name;
          let size = 6;
          while (size < 36 && same.some(c => c.id !== choice.id && c.id.slice(-size) === choice.id.slice(-size))) size += 2;
          return choice.name + " · " + choice.id.slice(-size);
        };
        const bound = choices.find(c => c.id === state.collection_id);
        if (enabled) {
          if (state.binding_current && bound) body.append(node("p", "Collection: " + label(bound)));
          else body.append(node("p","The selected collection is unavailable. Check access or stop reviews.", "notice error"));
        } else if (choices.length) {
          collection.append(node("legend","Procedure collection"));
          const options = node("div");
          for (const choice of choices) {
            const row = node("label"), radio = node("input");
            Object.assign(radio, {type:"radio",name:"procedure-" + seat.id,value:choice.id});
            row.append(radio, node("span", label(choice)));
            options.append(row);
          }
          collection.append(options);
          body.append(collection, node("small","The employee drafts a private review. Nothing is published."));
          action.disabled = true;
          collection.onchange = () => { action.disabled = !collection.querySelector(":checked"); };
        } else {
          body.append(node("p","Enable research for this duty and give both you and the employee access to a published collection."));
          action.hidden = true;
        }
      }
      action.onclick = () => {
        if (!action.isConnected || action.disabled || action.hidden) return;
        const change = { role_digest, enabled: !enabled };
        if (procedures && !enabled) {
          const choice = collection.querySelector(":checked");
          if (!choice) return;
          change.collection_id = choice.value;
        }
        load(change);
      };
      if (enabled && (!procedures || state.binding_current)) {
        const scan = new Date(state.next_scan);
        body.append(node("small", seat.paused ? "Paused with this employee." :
          scan <= new Date() ? "Ready to check when idle." : "Next check after " + scan.toLocaleString() + "."));
      }
      notice.textContent = update ? (enabled ? "Enabled." : "Stopped.") : "";
      body.append(action,notice);
      box.replaceChildren(heading,body);
      if (update) (action.disabled || action.hidden ? notice : action).focus();
    } catch (error) {
      if (!box.isConnected || !box.open) return;
      notice.textContent = [401,403,404].includes(error.status) ? "Review access to this employee and collection."
        : update ? "The change could not be confirmed. Check the current setting." : "Unable to load this setting.";
      notice.classList.add("error");
      const retry = node("button", "Check setting", "secondary");
      retry.type = "button";
      retry.onclick = () => load();
      box.replaceChildren(heading,notice,retry);
      notice.focus();
    } finally { busy = false; }
  }
  box.ontoggle = () => {
    if (box.open) load();
    else box.replaceChildren(heading);
  };
  return box;
}

async function refreshAssignment(generation, visit) {
  const place = window.history.state?.desk, inspection = inspectionGeneration;
  if (!await board.refreshTasks()) return false;
  return generation === connectionGeneration && assignmentVisit === visit &&
    inspectionGeneration === inspection && window.history.state?.desk === place &&
    !document.querySelector("dialog[open]");
}

async function refresh(keepRound = false) {
  const identity = connectionGeneration;
  const [seats, tasks, commitments] = await Promise.all([api("/seats"), api("/task-board?snapshot=true"), api("/commitment-board?filter=open")]);
  if (identity !== connectionGeneration) return;
  if (!keepRound) {
    rounds.load();
    schedules.load();
  }
  profileList = labelRoster(seats.items);
  qualifications.connect(profileList);
  const choices = profileList.filter(s => s.can_assign);
  // The requester may have selected another employee while the roster loaded.
  const existing = byId("seat").value;
  byId("seat").replaceChildren(new Option("Choose an AI employee", ""), ...choices.map(seat => new Option(seat.label || seat.name, seat.id)));
  byId("new-task").hidden = choices.length === 0;
  const queues = new Map();
  for (const seat of choices) {
    if (!seat.assignment_queue) continue;
    const item = queues.get(seat.assignment_queue) || {seat, names:[]};
    item.names.push(seat.label || seat.name);
    queues.set(seat.assignment_queue,item);
  }
  if (queues.size) {
    const group = node("optgroup");
    group.label = "Team queues";
    for (const [id,{seat,names}] of queues) {
      const role = seat.role.replace(/[-_]+/g, " ").replace(/^./, letter => letter.toUpperCase());
      const people = names.length > 2 ? names[0] + " and " + (names.length - 1) + " others" : names.join(", ");
      const mode = {shadow:"Shadow",supervised:"Supervised",autonomous:"Autonomous"}[seat.mode];
      const option = new Option(role + " · " + mode + " — " + seat.queue_team + " (" + people + ")", "queue:" + id);
      option.dataset.summary = seat.queue_team + " · " + role + " · " + mode + " mode. " + people + ".";
      group.append(option);
    }
    byId("seat").insertBefore(group, byId("seat").options[1]);
  }
  if (existing && Array.from(byId("seat").options).some(option => option.value === existing)) byId("seat").value = existing;
  showExample();
  board.update(profileList, tasks, commitments);

}

function collaboration({ task, review }) {
  const section = node("details", "", "collaboration"), panel = node("div");
  const heading = node("summary", "Employee requests");
  const prominent = Boolean(task.employee_help);
  if (prominent) {
    section.classList.add("task-help");
    progress(task.employee_help);
  }
  const status = node("p", "", "notice");
  status.setAttribute("role","status");
  status.tabIndex = -1;
  section.append(heading,status,panel);
  const path = "/tasks/" + encodeURIComponent(task.id), cards = path + "/cards";
  const inspection = inspectionGeneration, account = connectionGeneration;
  const active = () => section.open && section.isConnected && byId("task-dialog").open &&
    account === connectionGeneration && inspection === inspectionGeneration && selected === task.id;
  const allowed = review ? task.state === "waiting_approval" : task.state === "waiting";
  const effect = review && JSON.stringify(review.effect,null,2);
  const size = value => new TextEncoder().encode(value).length;
  let version = 0, timer;

  function progress(help) {
    if (!prominent) return;
    heading.replaceChildren();
    if (!help) {
      heading.textContent = "Employee requests";
      return;
    }
    const label = help.replies ? help.replies === 1 ? "Review reply" : "Review replies" :
      help.pending === 1 ? "View request" : "View requests";
    heading.append(employeeHelp(node,help),node("span",label,"help-action"));
  }
  async function latestRequests(valid) {
    const entries = await api(cards);
    if (task.state !== "waiting" || !valid()) return entries;
    // The task may have moved or the reviewer may have lost access while
    // history was loading. Never infer the current blocker from older cards.
    const latest = await api(path);
    if (!valid()) return entries;
    if (!latest.can_review || latest.task.id !== task.id || latest.task.seat_id !== task.seat_id ||
        latest.task.revision !== task.revision || latest.task.state !== task.state) {
      throw new Error("Task changed");
    }
    board.syncHelp(latest.task);
    progress(latest.task.employee_help);
    return entries;
  }

  function action(label,run,style = "secondary") {
    const button = node("button",label,style);
    button.type = "button";
    button.onclick = () => { if (active() && button.isConnected && !pendingRequests.has(task.id)) run(); };
    return button;
  }
  function notice(message,error = false,focus = false) {
    status.textContent = message;
    status.classList.toggle("error",error);
    if (focus) status.focus();
  }
  function reset() {
    clearTimeout(timer);
    panel.replaceChildren();
    return ++version;
  }
  function recipient(person) {
    const who = node("span","","card-recipient");
    const name = node("strong",person.name);
    name.dir = "auto";
    const route = node("small");
    route.append(node("bdi",person.channel)," / ",node("bdi",person.external_actor));
    who.append(name,route);
    return who;
  }
  function preview() {
    const details = node("details");
    const raw = node("pre",effect);
    raw.tabIndex = 0;
    details.append(node("summary","Exact action to share"),raw);
    return details;
  }
  function compose() {
    if (review && size(effect) > 2000) {
      panel.append(node("p","This action is too long to share in chat. Review it on the task page."));
      return;
    }
    const form = node("form"), search = node("input"), choices = node("div","","recipient-options");
    const instructions = node("textarea"), validation = node("small","","card-validation");
    const send = node("button",review ? "Request approval" : "Request help");
    const info = node("small",review
      ? "The reviewer can approve this action in chat for 15 minutes."
      : "Only your instructions are shared. A reply adds evidence to this task.");
    const label = node("label",review ? "Find a reviewer" : "Find an employee");
    search.type = "search";
    search.autocomplete = "off";
    search.placeholder = "Name or chat ID";
    label.append(search);
    choices.setAttribute("role","radiogroup");
    choices.setAttribute("aria-label","Recipient");
    validation.setAttribute("role","status");
    let selectedPerson, query = 0;
    function valid() {
      const tooLong = !review && size(instructions.value) > 1200;
      validation.textContent = tooLong ? "Shorten your instructions to 1,200 bytes or less." : "";
      instructions.setAttribute("aria-invalid",String(tooLong));
      send.disabled = !selectedPerson || (!review && (!instructions.value.trim() || tooLong));
      return !send.disabled;
    }
    function searchFor(delay) {
      if (!active() || !form.isConnected || pendingRequests.has(task.id)) return;
      clearTimeout(timer);
      const ticket = ++query, text = search.value.trim();
      selectedPerson = null;
      valid();
      const tooLong = size(text) > 128;
      search.setAttribute("aria-invalid",String(tooLong));
      choices.replaceChildren(node("small",tooLong ? "Use a shorter name or chat ID." : "Looking for employees..."));
      if (tooLong) return;
      const current = () => active() && form.isConnected && ticket === query;
      timer = setTimeout(async () => {
        if (!current()) return;
        try {
          const people = await api(path + "/card-recipients?q=" + encodeURIComponent(text));
          if (!current()) return;
          choices.replaceChildren(...people.map(person => {
            const option = node("label"), radio = node("input");
            radio.type = "radio";
            radio.name = "card-recipient";
            radio.onchange = () => {
              if (current() && radio.checked) { selectedPerson = person; valid(); }
            };
            option.append(radio,recipient(person));
            return option;
          }));
          if (!people.length) choices.append(node("small","No eligible recipients found."));
        } catch {
          if (current()) unavailable("Could not check eligible recipients.");
        }
      },delay);
    }
    form.append(label,choices);
    if (review) form.append(preview());
    else {
      const field = node("label","Instructions to share");
      instructions.rows = 3;
      instructions.required = true;
      instructions.oninput = valid;
      field.append(instructions);
      form.append(field,validation);
    }
    form.append(info,send);
    send.disabled = true;
    search.oninput = () => searchFor(200);
    // Searching with Enter must not send a request to a previously selected person.
    search.onkeydown = event => { if (event.key === "Enter") event.preventDefault(); };
    form.onsubmit = event => {
      event.preventDefault();
      if (!active() || !form.isConnected || pendingRequests.has(task.id) || !valid()) return;
      const {connection, employee_id, external_actor} = selectedPerson;
      const payload = {connection, employee_id, external_actor, revision:task.revision};
      if (review) payload.proposal_id = review.id;
      else payload.instruction = instructions.value;
      const attempt = {key:crypto.randomUUID(), body:JSON.stringify(payload), recipient:selectedPerson};
      write(attempt);
    };
    panel.append(form);
    searchFor(0);
  }
  function history(entries) {
    const header = node("div","","card-history-heading");
    const log = node("div");
    const refresh = action("Refresh history",async () => {
      if (refresh.hasAttribute("aria-disabled")) return;
      refresh.setAttribute("aria-disabled","true");
      refresh.textContent = "Refreshing...";
      try {
        const latest = await latestRequests(() => active() && refresh.isConnected);
        if (!active() || !refresh.isConnected) return;
        log.replaceChildren(requestRows(latest));
        refresh.removeAttribute("aria-disabled");
        refresh.textContent = "Refresh history";
      } catch {
        if (active() && refresh.isConnected) unavailable("Could not load requests.",document.activeElement === refresh);
      }
    },"quiet");
    header.append(node("h4","Request history"),refresh);
    log.append(requestRows(entries));
    panel.append(header,log);
  }
  function requestRows(entries) {
    if (!entries.length) return node("small","No requests yet.");
    const states = {offered:"Awaiting reply", accepted:"Accepted", completed:"Evidence received",
      approved:"Approved", expired:"Expired", withdrawn:"Withdrawn", stale:"No longer current"};
    const list = node("ul","","card-history");
    for (const entry of entries) {
      const row = node("li"), top = node("div");
      const who = node("strong",entry.name);
      who.dir = "auto";
      top.append(who,node("span",states[entry.state] || "Unavailable","badge"));
      row.append(top,node("p",entry.proposal_id ? "Approval requested for the proposed action." : entry.instruction));
      if (entry.evidence) {
        const proof = node("p",entry.evidence,"card-proof");
        proof.dir = "auto";
        row.append(node("small","Submitted evidence"),proof);
      }
      if (["accepted","offered"].includes(entry.state)) {
        const foot = node("div");
        const withdraw = action("Withdraw request",() => write(null,entry.id),"quiet");
        foot.append(node("small","Expires " + new Date(entry.expires_at).toLocaleString()),withdraw);
        row.append(foot);
      }
      list.append(row);
    }
    return list;
  }
  function unavailable(message,focus = false) {
    if (!active()) return;
    progress(null);
    board.syncHelp({id:task.id});
    reset();
    notice(message,true,focus);
    panel.append(action("Refresh requests",() => load("",true)));
  }
  // The desk clears pendingRequests on account change. Reserve the path key
  // for an unconfirmed send; the task ID holds only the current write promise.
  async function write(attempt,withdraw) {
    if (!active() || pendingRequests.has(task.id)) return;
    const versionAtSend = reset();
    if (attempt) pendingRequests.set(cards,attempt);
    notice(withdraw ? "Withdrawing request..." : "Sending request...",false,true);
    const pending = withdraw ? api(cards + "/" + encodeURIComponent(withdraw),{method:"DELETE"}) :
      api(cards,{method:"POST",headers:{"Idempotency-Key":attempt.key},body:attempt.body});
    pendingRequests.set(task.id,pending);
    let message, denied;
    try {
      const result = await pending;
      if (withdraw) message = "Request withdrawn.";
      else if (result?.id) message = "Request recorded.";
    } catch (error) {
      if (withdraw) message = "Could not confirm withdrawal. Check the latest history.";
      else denied = [400,401,403,404,409,422].includes(error.status);
    } finally {
      if (pendingRequests.get(task.id) === pending) pendingRequests.delete(task.id);
      if (attempt && pendingRequests.get(cards) === attempt && (message || denied)) pendingRequests.delete(cards);
    }
    if (!active() || versionAtSend !== version) return;
    if (denied) {
      unavailable("Request declined. Check the task and recipient before starting again.",true);
      return;
    }
    load(message);
  }
  async function load(message = "",focus = false) {
    if (!active()) return;
    const read = reset();
    const current = () => active() && version === read;
    const writing = pendingRequests.get(task.id);
    notice(writing ? "Saving request..." : "Checking requests...",false,focus);
    if (writing) {
      await writing.catch(() => {});
      if (!current()) return;
    }
    let attempt = pendingRequests.get(cards);
    if (attempt) {
      const payload = JSON.parse(attempt.body);
      if (!allowed || payload.revision !== task.revision || payload.proposal_id !== review?.id) {
        pendingRequests.delete(cards);
        attempt = null;
      }
    }
    try {
      if (attempt) {
        const result = await api(cards + "/issued/" + attempt.key);
        if (!current()) return;
        if (result.id) {
          pendingRequests.delete(cards);
          attempt = null;
          message = "Request recorded.";
        } else if (result.id !== null) throw new Error("Missing recording status");
      }
      const entries = await latestRequests(current);
      if (!current()) return;
      if (prominent) history(entries);
      if (attempt) {
        notice("Request unconfirmed. Check again or retry the same request.",true);
        const frozen = node("div","","held-request");
        frozen.append(recipient(attempt.recipient),review ? preview() : node("p",JSON.parse(attempt.body).instruction),
          action("Check again",() => load("",true)),
          action("Retry same request",() => write(attempt)));
        panel.append(frozen);
      } else {
        notice(message);
        if (allowed && prominent) {
          const ask = action("Ask for more help", () => {
            ask.remove();
            compose();
            panel.querySelector("input[type=search]")?.focus();
          });
          panel.append(ask);
        } else if (allowed) compose();
      }
      if (!prominent) history(entries);
      if (document.activeElement === status && !status.textContent) panel.querySelector("input,button")?.focus();
    } catch {
      if (current()) unavailable(message ? message + " Refresh to check the latest history." :
        attempt ? "Could not confirm this request. Check again before retrying." : "Could not load requests.",focus);
    }
  }
  section.ontoggle = () => {
    if (active()) load();
    else { reset(); notice(""); }
  };
  return section;
}

function declineIssue(task, proposal, current) {
  const button = node("button", "Decline issue", "secondary");
  button.type = "button";
  button.onclick = async () => {
    if (!current() || !button.isConnected || button.disabled ||
        pendingApprovals.has(task.id) || pendingRequests.has(task.id)) return;
    if (!confirm("Decline this issue and let the task continue without posting it?")) return;
    button.disabled = true;
    const body = {id:proposal.id, digest:proposal.digest, revision:task.revision};
    const write = api("/tasks/" + task.id + "/issue-publication/decline",
      {method:"POST", body:JSON.stringify(body)});
    pendingRequests.set(task.id, write);
    let outcome = "issue-declined";
    try { await write; }
    catch { outcome = "issue-decline-check"; }
    finally { if (pendingRequests.get(task.id) === write) pendingRequests.delete(task.id); }
    if (!current()) return;
    await inspect(task.id, outcome).catch(report);
    refresh(true).catch(() => {});
  };
  return button;
}

function trackerPanel(task, current, reviewingIssue) {
  const section = node("details", "", "tracker");
  const title = node("summary", "Issue tracker"), status = node("p");
  status.setAttribute("role", "status");
  section.append(title, status);
  const path = "/tasks/" + task.id + "/tracker";
  const active = () => current() && section.isConnected && section.open;
  const publication = issuePublication({api, node, task, pending:pendingRequests, current,
    reload: async outcome => {
      if (!current()) return;
      await inspect(task.id, "issue-" + outcome).catch(report);
      refresh(true).catch(() => {});
    }});
  status.tabIndex = -1;
  function reviewOriginal(link) {
    if (task.state === "needs_reconciliation") {
      section.append(node("p", "Check the last action before verifying the original issue."));
      return;
    }
    if (!["queued", "running", "waiting", "waiting_approval"].includes(task.state)) return;
    const linear = link.provider === "linear";
    const help = linear ? "Use the lowercase UUID with hyphens, not the short issue key."
      : link.provider === "github.issues" ? "Use the numeric issue ID, not the issue number."
      : "Use the numeric issue ID, not the project key.";
    const form = node("form", "", "tracker-original");
    const label = node("label", "Permanent issue ID");
    const entry = node("input");
    entry.required = true;
    entry.autocomplete = "off";
    entry.spellcheck = false;
    if (!linear) entry.inputMode = "numeric";
    const hint = node("small", help);
    hint.id = "tracker-id-format";
    entry.setAttribute("aria-describedby", hint.id);
    label.append(entry);
    const verified = node("input");
    verified.type = "checkbox";
    verified.required = true;
    const consent = node("label", "", "tracker-match");
    consent.append(verified, "I checked the original ID against a separate record.");
    const submit = node("button", "Verify original issue");
    const note = node("p");
    note.setAttribute("role", "alert");
    note.className = "error";
    const validate = () => {
      const id = entry.value.trim();
      const valid = linear
        ? /^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(id) && /[1-9a-f]/.test(id)
        : /^[1-9][0-9]{0,19}$/.test(id) && BigInt(id) <= 18446744073709551615n;
      entry.setCustomValidity(!id || valid ? "" : help);
      note.textContent = id && !valid ? help : "";
      submit.disabled = !valid || !verified.checked;
    };
    entry.oninput = () => { verified.checked = false; validate(); };
    verified.onchange = validate;
    validate();
    form.append(node("strong", "Check the original issue"),
      node("p", "Find the permanent ID in a record saved before the upgrade."),
      label, hint, consent, node("small", "This clears earlier approvals. Work stays on hold until the tracker confirms the assignment."),
      submit, note);
    section.append(form);
    form.onsubmit = async event => {
      event.preventDefault();
      if (!active() || !form.isConnected || submit.disabled || pendingRequests.has(task.id)) return;
      const body = { revision:task.revision, connection:link.connection_id,
        resource:link.external_item, confirm_upstream_id:entry.value.trim() };
      entry.disabled = verified.disabled = submit.disabled = true;
      note.textContent = "";
      status.textContent = "Saving the original issue ID...";
      status.focus();
      const write = api(path, { method:"POST", body: JSON.stringify(body) });
      pendingRequests.set(task.id, write);
      let error;
      try { await write; }
      catch (reason) { error = reason; }
      finally { if (pendingRequests.get(task.id) === write) pendingRequests.delete(task.id); }
      if (!current() || !section.isConnected) return;
      if (error?.status === 422 && form.isConnected) {
        entry.disabled = verified.disabled = false;
        verified.checked = false;
        note.textContent = help;
        status.textContent = "Check the original ID.";
        entry.focus();
        return;
      }
      if (error) {
        const reload = node("button", "Check current link", "secondary");
        reload.type = "button";
        reload.onclick = () => { if (active()) inspect(task.id, "tracker").catch(report); };
        status.textContent = [401,403,404,409].includes(error.status)
          ? "The link or your access changed. Check the task again."
          : "Could not confirm the change. Check the link before trying again.";
        section.replaceChildren(title, status, reload);
        if (active()) reload.focus();
        return;
      }
      await refresh().catch(report);
      if (current()) await inspect(task.id, "tracker").catch(report);
    };
  }
  let turn = 0;
  async function load() {
    const ticket = ++turn;
    const visible = () => active() && turn === ticket;
    section.replaceChildren(title, status);
    if (!visible()) return;
    status.textContent = "Checking assignment...";
    try {
      const changing = pendingRequests.get(task.id);
      if (changing) {
        await changing.catch(() => {});
        if (!visible()) return;
      }
      const link = await api(path);
      if (!visible()) return;
      if (link) {
        const vendor = {"github.issues":"GitHub", "jira.cloud":"Jira Cloud",
          "jira.data_center":"Jira Data Center", linear:"Linear"}[link.provider];
        status.textContent = (vendor || link.provider) + " / " + link.external_item;
        const state = link.suspended ? "Assignment on hold" : link.fresh ? "Assignment current" : "Waiting for verification";
        const check = node("button", "Refresh status", "secondary");
        check.type = "button";
        check.onclick = load;
        section.append(node("span", state, "badge"));
        if (link.upstream_id) section.append(node("p", "Permanent issue ID: " + link.upstream_id));
        if (link.requires_identity_review) {
          reviewOriginal(link);
          return;
        }
        if (link.upstream_assignee) section.append(node("p", "Last assignee: " + link.upstream_assignee));
        if (link.synced_at) section.append(node("p", "Checked " + new Date(link.synced_at).toLocaleString()));
        if (link.failures) {
          const problem = {
            issue_identity_changed: "This address now points to a different issue. Check the original issue before continuing.",
            issue_already_linked: "Another task already tracks this issue. Check that task before continuing."
          }[link.last_failure];
          section.append(node("p", problem || link.failures + " failed checks: " + link.last_failure.replaceAll("_", " "), "error"));
        }
        if (!["done", "closed", "canceled"].includes(task.state)) {
          section.append(node("p", "Next check due " + new Date(link.next_sync_at).toLocaleString()));
        }
        section.append(check);
        return;
      }
      const [choices, outbound] = await Promise.all([api(path + "-choices"), publication.read()]);
      if (!visible()) return;
      if (outbound.pending) {
        status.textContent = reviewingIssue ? (outbound.role_draft
          ? "The role prepared an issue for review." : "An issue is awaiting review.")
          : "The issue draft is no longer available for approval. Decline it to continue the task without posting.";
        if (!reviewingIssue && task.revision === outbound.pending.revision && task.state === "waiting_approval") {
          section.append(declineIssue(task, outbound.pending, current));
        }
        return;
      }
      const compose = publication.render(outbound, visible);
      const skipped = {
        no_destination:"No approved issue tracker was available when this task was assigned.",
        ambiguous_destination:"More than one destination was available. No issue was drafted.",
        ineligible:"This assignment did not qualify for an automatic issue draft."
      }[outbound.role_draft_skipped];
      if (skipped) section.append(node("p", skipped, "issue-skipped"));
      if (!choices.length) {
        status.textContent = compose || skipped ? "" : "No authorized issues available for this task.";
        if (compose) section.append(compose);
        return;
      }
      status.textContent = "The issue assignee will determine who owns this task. Existing commitments stay with their owner.";
      const form = node("form"), label = node("label", "Authoritative issue"), picker = node("select");
      const submit = node("button", "Link issue");
      picker.required = true;
      picker.append(new Option("Choose an issue", ""), ...choices.map((issue, index) =>
        new Option(issue.label + " / " + issue.resource, String(index))));
      label.append(picker);
      form.append(label, submit);
      section.append(form);
      if (compose) section.append(compose);
      form.onsubmit = async event => {
        event.preventDefault();
        if (!active() || !form.isConnected || !picker.value || submit.disabled || pendingRequests.has(task.id)) return;
        const { connection, resource } = choices[Number(picker.value)];
        if (!confirm("Link " + resource + " and stop current execution until the assignee is verified?")) return;
        submit.disabled = true;
        try {
          await api(path, { method: "POST", body: JSON.stringify({ connection, resource, revision: task.revision }) });
          await refresh();
          if (selected === task.id && section.isConnected) await inspect(task.id, "tracker");
        } catch (error) { status.textContent = error.message; submit.disabled = false; }
      };
    } catch (error) {
      if (visible()) status.textContent = [401,403,404].includes(error.status)
        ? "Issue tracking is no longer available. Refresh this task."
        : "Couldn’t load issues. Reopen this section to try again.";
    }
  }
  section.ontoggle = load;
  return section;
}

// Keep a second copy of the task drawer from submitting over an in-flight change.
const standbyChanges = new Map();
function standbyPanel(task, current) {
  const section = node("details", "", "task-standby");
  const title = node("summary", "Standby for this task");
  const status = node("p", "", "standby-status"), body = node("div");
  status.setAttribute("role", "status");
  status.tabIndex = -1;
  const path = "/tasks/" + encodeURIComponent(task.id) + "/standby";
  const visible = () => current() && section.isConnected && section.open;
  let request = 0, timer;
  section.append(title, node("p", "If the assigned AI employee stops responding, a standby can take over once. We check access and availability first. Pausing work won’t trigger a handoff. Commitments stay with the original owner.", "standby-help"), status, body);

  function say(text, error = false) {
    status.textContent = text;
    status.classList.toggle("error", error);
  }
  function fail(error, changed = false) {
    body.replaceChildren();
    const denied = [401,403,404].includes(error.status);
    const action = node("button", "Refresh task", "secondary");
    action.type = "button";
    action.onclick = () => { if (visible()) inspect(task.id, "standby").catch(report); };
    const message = denied ? "Standby is no longer available for this task."
      : error.status === 409 ? "The task or its standby changed. Refresh to review the current settings."
      : changed ? "We couldn’t confirm the change. Check the current standby before trying again."
      : "We couldn’t load the standby settings. Refresh to check again.";
    say(message, true);
    body.append(action);
    status.focus();
  }

  async function change(button, rule, selection) {
    if (!visible() || !body.contains(button) || standbyChanges.has(task.id)) return;
    clearTimeout(timer);
    const key = ++request;
    button.setAttribute("aria-disabled", "true");
    for (const input of body.querySelectorAll("input, select")) input.disabled = true;
    say(rule ? "Removing standby…" : "Saving standby…");
    const write = rule ? api(path + "/" + encodeURIComponent(rule.id), {method:"DELETE"})
      : api(path, {method:"PUT", body:JSON.stringify(selection)});
    standbyChanges.set(task.id, write);
    let confirmed;
    try {
      const saved = await write;
      confirmed = rule ? {removed:rule.id} : {saved:saved.id};
    } catch (error) {
      if (visible() && key === request) fail(error, true);
      return;
    } finally {
      standbyChanges.delete(task.id);
    }
    if (visible() && key === request) load(confirmed);
  }

  function showRule(rule) {
    const card = node("div", "", "standby-rule");
    const info = node("div"), person = node("strong", rule.name);
    person.dir = "auto";
    const until = node("time", "Expires " + new Date(rule.expires_at).toLocaleString(undefined,
      {month:"short", day:"numeric", hour:"numeric", minute:"2-digit", timeZoneName:"short"}));
    until.dateTime = rule.expires_at;
    info.append(person, until);
    const remove = node("button", "Remove standby", "secondary");
    remove.type = "button";
    remove.onclick = () => change(remove, rule);
    card.append(icon("waiting"), info, remove);
    body.replaceChildren(card, node("small", "To choose someone else, remove this standby first."));
  }

  function choose(first) {
    const form = node("form"), list = node("div", "", "standby-people");
    const find = node("label", "Find an AI employee");
    const search = Object.assign(node("input"), {type:"search", maxLength:80, placeholder:"Search by name", autocomplete:"off"});
    const box = node("span", "", "filter-text");
    box.append(icon("search"), search);
    find.append(box);
    const helper = node("small");
    helper.setAttribute("role", "status");
    list.setAttribute("role", "radiogroup");
    list.setAttribute("aria-label", "Eligible AI employees");
    const controls = node("div", "", "standby-actions");
    const length = node("label", "Standby duration"), durationChoice = node("select");
    for (const [value, label] of [[5,"5 minutes"],[15,"15 minutes"],[30,"30 minutes"],[60,"1 hour"],
      [120,"2 hours"],[240,"4 hours"],[480,"8 hours"],[1440,"24 hours"],["other","Custom duration"]]) {
      durationChoice.add(new Option(label, String(value)));
    }
    durationChoice.value = "60";
    length.append(durationChoice);
    const minutes = node("label", "Minutes (5–1,440)");
    const custom = Object.assign(node("input"), {type:"number", min:"5", max:"1440", step:"1", required:true});
    minutes.append(custom);
    custom.disabled = minutes.hidden = true;
    durationChoice.onchange = () => {
      custom.disabled = minutes.hidden = durationChoice.value !== "other";
      if (!minutes.hidden) custom.focus();
    };
    const save = node("button", "Set standby");
    save.type = "button";
    controls.append(length, minutes, save);
    form.onsubmit = event => event.preventDefault();
    form.append(find, list, helper, controls);
    body.replaceChildren(form);
    let selection;
    save.onclick = () => {
      if (!selection || save.disabled || !form.reportValidity()) return;
      const duration = custom.disabled ? Number(durationChoice.value) : custom.valueAsNumber;
      if (!Number.isInteger(duration) || duration < 5 || duration > 1440) return;
      change(save, null, {revision:task.revision, version:first.version, destination:selection, duration_minutes:duration});
    };
    function show(data) {
      if (data.revision !== task.revision || data.version !== first.version || data.rule) {
        fail({status:409});
        return;
      }
      save.disabled = true;
      list.replaceChildren();
      for (const person of data.candidates) {
        const row = node("label"), name = node("span", person.name);
        name.dir = "auto";
        const select = Object.assign(node("input"), {type:"radio", name:"standby"});
        select.onchange = () => { selection = person.id; save.disabled = false; };
        row.append(select, name);
        list.append(row);
      }
      helper.textContent = !data.candidates.length
        ? (search.value.trim() ? "No matches. Try a different name." : "No other AI employees are available for this task right now.")
        : data.more ? "Showing the first 25 matches. Narrow your search to find more." : "";
    }
    search.oninput = () => {
      clearTimeout(timer);
      const key = ++request;
      selection = null;
      save.disabled = true;
      list.replaceChildren();
      helper.textContent = "Searching…";
      const active = () => visible() && key === request;
      timer = setTimeout(async () => {
        if (!active()) return;
        try {
          const found = await api(path + "?q=" + encodeURIComponent(search.value.trim()));
          if (active()) show(found);
        } catch (error) { if (active()) fail(error); }
      }, 200);
    };
    show(first);
  }

  async function load(confirmed) {
    const key = ++request;
    const active = () => visible() && key === request;
    body.replaceChildren();
    say("Checking standby…");
    const pending = standbyChanges.get(task.id);
    if (pending) await pending.catch(() => {});
    if (!active()) return;
    try {
      const data = await api(path);
      if (!active()) return;
      if (data.revision !== task.revision) { fail({status:409}); return; }
      if (data.rule) showRule(data.rule);
      else choose(data);
      if (confirmed) {
        const saved = confirmed.saved && data.rule?.id === confirmed.saved;
        const removed = confirmed.removed && data.version === confirmed.removed && !data.rule;
        say(saved ? "Standby set." : removed ? "Standby removed."
          : "The standby changed again. Review the latest settings.", !saved && !removed);
        status.focus();
      } else say("");
    } catch (error) { if (active()) fail(error, !!confirmed); }
  }

  section.ontoggle = () => {
    ++request;
    clearTimeout(timer);
    body.replaceChildren();
    if (visible()) load();
  };
  return section;
}

function priorityPanel({ task, scheduling }) {
  const section = node("details", "", "priority");
  const heading = node("summary", "Task priority");
  const status = node("p");
  status.setAttribute("role", "status");
  section.append(heading, node("p", "Higher numbers run first when work is ready. Waiting for evidence or approval still takes precedence."));
  let saving = false;
  function setting(title, value, minimum, action, path, makeBody) {
    const form = node("form"), label = node("label", title);
    const input = node("input"), button = node("button", action);
    input.type = "number";
    input.min = String(minimum);
    input.max = "100";
    input.required = minimum === 0;
    input.value = value ?? "";
    input.placeholder = minimum ? "Off" : "0";
    label.append(input);
    form.append(label, button);
    form.onsubmit = async event => {
      event.preventDefault();
      if (saving || !section.isConnected || selected !== task.id) return;
      const next = input.value === "" ? null : input.valueAsNumber;
      if (next === value) { status.textContent = "No change to save."; return; }
      saving = true;
      for (const control of section.querySelectorAll("button")) control.disabled = true;
      status.textContent = "Saving...";
      try {
        await api(path, { method: "POST", body: JSON.stringify(makeBody(next)) });
        if (selected !== task.id || !section.isConnected) return;
        await inspect(task.id, "priority");
        if (selected === task.id) message(minimum ? "Seat interruption rule saved." : "Task priority saved.");
      } catch (error) {
        status.textContent = error.message;
        saving = false;
        for (const control of section.querySelectorAll("button")) control.disabled = false;
      }
    };
    section.append(form);
  }
  if (["queued", "running", "waiting", "waiting_approval"].includes(task.state)) {
    setting("Priority (0 to 100)", scheduling.priority, 0, "Save priority",
      "/tasks/" + task.id + "/priority", priority => ({ revision: task.revision, priority }));
  } else {
    section.append(node("p", "Priority: " + scheduling.priority));
  }
  const threshold = scheduling.interrupt_priority;
  section.append(node("h4", "Interruptions for this seat"));
  section.append(node("p", threshold === null
    ? "Off. A running task finishes its current step."
    : "Ready work at priority " + threshold + " or above can take the next turn before a lower-priority action is sent."));
  if (scheduling.can_configure) {
    section.append(node("p", "Set a minimum priority for all tasks on this seat. Leave blank to turn interruptions off. An action already sent is never interrupted."));
    setting("Minimum priority (1 to 100)", threshold, 1, "Save seat rule",
      "/seats/" + task.seat_id + "/interruptions", value => ({ expected: threshold, threshold: value }));
  }
  section.append(status);
  return section;
}

function researchGapText(gap) {
  const names = Array.isArray(gap.inputs) && gap.inputs.every(key => typeof key === "string" && key.trim())
    ? gap.inputs.map(key => key.replaceAll("_", " ")) : [];
  const inputs = names.join(", ");
  switch (gap.reason) {
    case "support_insufficient": return "Find a source that supports this value for the requested item and period.";
    case "value_unresolved": return "Check this value against a current source.";
    case "values_differ": return "Two records give different values. Check which applies.";
    case "other_record_differs": return "Another record the worker saw gives a different value. Compare it with the cited source.";
    case "source_access_changed": return "Check the current record and the AI employee's access before requesting a fresh brief.";
    case "percentage_unit_missing": return "This older draft omitted the unit. Open the confirmed calculation and request a fresh brief using Text and Reviewed calculation.";
    case "missing_input": return inputs ? "Supply the missing inputs: " + inputs + "." : "Check the missing calculation inputs.";
    case "same_source_number": return "Find separate figures for " + (inputs || "the two inputs") + ". The same number was used twice.";
    case "incompatible_units": return "Use matching units for " + (names.length === 2 ? names.join(" and ") : "the two inputs") + ". Check the original figures before adding or subtracting.";
    case "zero_divisor": return "Check " + (inputs || "the denominator") + ". The calculation cannot divide by zero.";
    case "record_required": return "Use a current business record showing that this event took place.";
    case "other_entry": return "The cited value belongs to a different entry. Check the requested item before using it.";
    case "completion_required":
      switch (gap.status_issue) {
        case "missing": return "The required status field is missing from the cited record.";
        case "blank": return "The status field is blank on the cited record.";
        case "repeated": return "The status field appears more than once. Check which entry applies.";
        case "malformed": return "The status must be on one line. Check the original entry.";
        case "different": return "The status on this record does not match the required value.";
        default: return "The cited record doesn’t confirm the required status. Check the original entry.";
      }
    case "completion_differs": return "The records disagree on the status. Check which one applies.";
    case "draft_only": return "This is a draft. Verify what happened before accepting the result.";
    case "model_unavailable": return "Check the model connection and usage before retrying. An earlier request may still be billed.";
    case "model_not_started": return "No draft request was sent in this step. Wait for a model to become available before retrying.";
    default: return "";
  }
}

function waitingHint(result) {
  if (!result.can_review) return "Work is on hold. The team can review the next step.";
  const wait = result.wait;
  if (result.retry_report_receipt && wait?.kind === "truncated_reply") {
    return "The action was verified, but the report was cut short.";
  }
  if (result.retry_report_receipt && wait?.kind === "invalid_reply") {
    return "The action was verified, but the report couldn’t be read.";
  }
  if (wait?.kind === "model_unavailable" && wait.timed_out === true) {
    return "The model took too long to reply. Check usage before retrying. The provider may still charge for this request.";
  }
  const blocked = result.research_gaps?.find(gap => !gap.field && researchGapText(gap));
  if (blocked) return researchGapText(blocked);
  if (wait?.kind === "scheduled") {
    const when = new Date(wait.wake_on);
    if (Number.isFinite(when.valueOf())) {
      return "Scheduled to resume " + when.toLocaleString(undefined, {
        month:"short", day:"numeric", year:"numeric", hour:"numeric", minute:"2-digit", timeZoneName:"short"
      }) + ".";
    }
  }
  if (wait?.kind === "finding_rejected") {
    const next = {
      lookup: "The worker requested a search or record it couldn't open. Check the available sources before retrying.",
      citations: "The draft lacked valid citations. Check that the worker can read the records you need.",
      fields: "The draft did not match the requested fields. Check the field names and instructions.",
      unresolved: "A required fact was missing. Review the available evidence before proceeding.",
      value: "A value did not match the requested format or cited record. Check the field requirements.",
      support: "The evidence did not support a reported value. Check the source and any calculation inputs.",
      governing: "The draft cited an older rule without the current one. Review which source governs.",
      decision: "The draft lacked a valid decision. Clarify the expected outcome before retrying.",
      layout: "The reply did not separate the finding from the rest of the response. Ask for a single draft.",
      format: "The draft did not fit the requested format. Check the request and try a smaller brief."
    };
    return Object.hasOwn(next, wait.issue) ? next[wait.issue] : "The draft needs a review.";
  }
  switch (wait?.kind) {
    case "model_not_started": return researchGapText({reason:"model_not_started"});
    case "review_requested": return "The AI employee asked for help. Check the request and clarify what to do next.";
    case "invalid_reply": return "The AI employee returned an answer the app could not use. Check the request and the evidence before retrying.";
    case "truncated_reply": return "The reply was cut short. Narrow the request or check the model’s reply limit before retrying.";
    case "report_interrupted": return "Report interrupted. Check usage before requesting another draft.";
    case "model_unavailable": return "The assigned model is unavailable. Check its connection before resuming work.";
    case "model_access": return "Ask an administrator to restore model access. This step stopped before sending a request.";
    case "usage_unavailable": return wait.dispatch_attempted === false
      ? "Usage tracking failed before this request was sent. Ask an administrator to restore tracking before retrying."
      : "Check the provider’s usage records before retrying. This request may still be billed.";
    case "time_limit": return "The time limit was reached. Check the last result before continuing.";
    case "interrupted_read": return "The source check was interrupted. No result was saved. Requeue the task to check the current record.";
    case "conflicting_read": return "The latest source reply conflicts with an earlier record. Check the source before requeuing this task.";
    case "write_preflight_failed": return "The worker could not verify the current record. No change was sent. Check the record and access before retrying.";
    case "write_access_denied": return "The app refused the change. Ask an administrator to check the posting account and its permissions before retrying.";
    case "write_rate_limited": return "The app is limiting requests. Wait for its limit to reset, then review the task before retrying.";
    case "search_rate_limited": return "The search provider is limiting requests. Wait for its limit to reset before requeuing. A new query needs approval.";
    case "search_incomplete": return "The search reply was incomplete. No result was saved. Check the provider or narrow the query before requeuing.";
    case "search_denied": return "Search access was refused or changed. Check the provider and search permissions before requeuing.";
    case "search_unavailable": return "The search provider is unavailable. Check the connection before requeuing. No other provider was tried.";
    case "access_denied": return "An action or source was unavailable under the current rules. Review the task and its permissions.";
    case "operator_review": return "Review the latest activity to decide how this task should continue.";
    default: return "";
  }
}

function briefBlocker(result) {
  if (!result.can_review || result.task.state !== "waiting" || result.research_brief) return "";
  if (result.wait?.kind === "model_access") return "Model access unavailable";
  if (result.wait?.kind === "usage_unavailable") {
    return result.wait.dispatch_attempted === false ? "Usage tracking unavailable" : "Usage needs checking";
  }
  const gap = result.research_gaps?.find(g => !g.field);
  if (gap?.reason === "model_not_started" && result.wait?.kind === "model_not_started") {
    return "No model was available";
  }
  if (gap?.reason === "model_unavailable" && result.wait?.kind === "model_unavailable") {
    return result.wait.timed_out ? "The draft request timed out" : "Model unavailable";
  }
  return gap?.reason === "source_access_changed" ? "Source needs checking" : "";
}

// Track requests across drawer closes without retaining the note or evidence.
const changingBriefs = new Set();
function briefRevision({result, current, contents, carry, eligible, dispute, employee, questions = [], limit, citationCheck}) {
  const task = result.task;
  const path = "/tasks/" + encodeURIComponent(task.id);
  const key = connectionGeneration + ":" + task.id + ":" + task.revision;
  const area = node("div", "", "brief-revision");
  const start = node("button","Request a revision","secondary");
  start.type = "button";
  const form = node("form");
  form.id = "brief-revision-form";
  start.setAttribute("aria-controls", form.id);
  const title = node("label","What should change?");
  const note = node("textarea");
  note.id = "revision-note";
  note.dataset.seat = task.seat_id;
  note.rows = 4;
  note.placeholder = dispute ? "Explain which record to check and what needs correcting."
    : "For example, use the date on the signed receipt and check the order number.";
  note.autocomplete = "off";
  note.dir = "auto";
  note.setAttribute("aria-describedby","revision-scope revision-status");
  title.htmlFor = note.id;
  const recipient = (dispute || questions.length) && employee ? employee : "The AI employee";
  const hint = node("p", recipient + "’s model receives your note for this task only. The draft stays private.");
  hint.id = "revision-scope";
  const status = node("p","","revision-status");
  status.id = "revision-status";
  status.setAttribute("role","status");
  status.tabIndex = -1;
  const controls = node("div","","revision-actions");
  const cancel = node("button","Cancel","secondary");
  cancel.type = "button";
  const discard = node("button","Discard note","secondary");
  discard.type = "button";
  discard.hidden = true;
  discard.onclick = () => { if (current()) inspect(task.id); };
  const send = node("button","Send for revision");
  send.type = "submit";
  let returnTo = start;
  const say = (text, error = false) => {
    status.textContent = text;
    status.classList.toggle("error",error);
  };
  function edit(open) {
    start.hidden = open;
    start.setAttribute("aria-expanded", String(open));
    for (const {button} of questions) {
      button.hidden = open;
      button.setAttribute("aria-expanded", String(open));
    }
    form.hidden = !open;
    if (!open) {
      note.value = "";
      say("");
    }
  }
  function unavailable() {
    note.value = "";
    const alert = node("p","This draft or your review access is no longer available. Refresh the task to check your access.","notice error");
    alert.setAttribute("role","alert");
    alert.tabIndex = -1;
    contents.replaceChildren(alert);
    alert.focus();
  }
  function locked(busy) {
    note.readOnly = busy;
    form.setAttribute("aria-busy",String(busy));
    cancel.disabled = busy;
    send.setAttribute("aria-disabled",String(busy));
  }
  function resume(reason) {
    return inspect(task.id, "", {text:note.value, seat:task.seat_id, reason});
  }
  function valid() {
    const text = note.value.trim();
    const issue = !text ? "Describe the change before sending." :
      new TextEncoder().encode(text).length > 4096 ? "Your note is too long. Shorten it before sending." : "";
    note.setAttribute("aria-invalid",String(!!issue));
    if (issue) say(issue,true);
    return !issue;
  }
  function begin(button, text) {
    if (!current() || !form.hidden || changingBriefs.has(key)) return;
    returnTo = button;
    note.value = text;
    note.removeAttribute("aria-invalid");
    edit(true);
    note.focus();
    note.select();
  }
  start.onclick = () => begin(start, "");
  cancel.onclick = () => { edit(false); returnTo.focus(); };
  note.oninput = () => {
    if (note.getAttribute("aria-invalid") === "true" && valid()) say("");
  };
  form.onsubmit = async event => {
    event.preventDefault();
    if (!current() || !eligible || form.hidden || note.readOnly || changingBriefs.has(key)) return;
    if (!valid()) { note.focus(); return; }
    changingBriefs.add(key);
    locked(true);
    say("Checking the latest draft...");
    let posted = false, recorded = false;
    try {
      const {detail:latest, limit:currentLimit, citationCheck:currentCheck} = await checkedTask(task.id);
      if (!current()) return;
      if (!latest.can_review || latest.task.id !== task.id || latest.task.seat_id !== task.seat_id) {
        unavailable();
        return;
      }
      if (latest.task.revision !== task.revision || latest.task.state !== "waiting" || currentLimit !== limit || currentCheck !== citationCheck ||
          JSON.stringify(latest.research_gaps) !== JSON.stringify(result.research_gaps) ||
          JSON.stringify(latest.research_brief) !== JSON.stringify(result.research_brief)) {
        changingBriefs.delete(key);
        await resume("changed");
        return;
      }
      say("Sending your note...");
      posted = true;
      await api(path + "/correct",{method:"POST",body:JSON.stringify({
        revision:task.revision, scope:"task", note:note.value.trim()
      })});
      recorded = true;
      if (!current()) return;
      note.value = "";
      contents.replaceChildren(node("p","Revision requested. Updating the task...","notice"));
      await refresh(true);
      if (current()) await inspect(task.id, "revision-sent");
    } catch (error) {
      if (!current()) return;
      if (recorded) {
        const saved = node("p","Revision requested. Your note was saved, but the task list could not refresh. Refresh the task instead of sending another note.","notice");
        saved.tabIndex = -1;
        saved.setAttribute("role","status");
        contents.replaceChildren(saved);
        saved.focus();
      } else if ([401,403,404].includes(error.status)) unavailable();
      else if (posted && error.status === 409) {
        changingBriefs.delete(key);
        await resume("changed");
      } else if (posted) {
        form.removeAttribute("aria-busy");
        note.dataset.delivery = "unknown";
        controls.hidden = true;
        discard.hidden = false;
        say("Delivery is unconfirmed. Refresh the task to check its status before sending another note.",true);
        status.focus();
      } else {
        locked(false);
        say("Could not check the current draft. Your note was not sent. Try again.",true);
        status.focus();
      }
    } finally { changingBriefs.delete(key); }
  };
  if (changingBriefs.has(key)) {
    for (const {button} of questions) button.remove();
    area.append(node("p","A revision request is in progress. Refresh the task to see the result."));
    return area;
  }
  for (const {button, field} of questions) {
    button.setAttribute("aria-controls", form.id);
    button.onclick = () => begin(button,
      "Check the " + field + " against a current source for this request. Leave it unresolved if the evidence is insufficient.");
  }
  controls.append(cancel, send);
  form.append(title, note, hint, status, controls, discard);
  area.append(start,form);
  edit(!!carry);
  if (carry) {
    note.value = carry.text;
    if (!eligible || carry.reason === "unknown") {
      const unknown = carry.reason === "unknown";
      title.textContent = unknown ? "Note with unconfirmed delivery" : "Your unsent note";
      note.readOnly = true;
      if (unknown) note.dataset.delivery = "unknown";
      hint.hidden = controls.hidden = true;
      discard.hidden = false;
      say(unknown ? "This note may already have reached the AI employee. Check the task before requesting another revision."
        : "No draft is ready for review. Your note is kept here until you close the task. Refresh to check for a new draft.");
    } else if (carry.reason === "changed") {
      say("The task changed. Your note was not sent. Check the latest draft before sending.",true);
    } else say("Your note is still here. Review the current draft before sending.");
  }
  return area;
}

function approvalIssue(error) {
  return [401,403,404,409].includes(error.status)
    ? "The request or your access changed. Refresh the task to check the current action."
    : "Could not confirm approval. Refresh the task to check its status before trying again.";
}

// A capability name alone doesn't identify a connector. Only condense known
// changes; leave unfamiliar arguments in the field-by-field review.
function pageReviewChange({capability, arguments:args, target}) {
  const restore = capability === "knowledge.page.review.restore";
  const amendment = capability === "knowledge.wiki.amend";
  if (!amendment && !restore && capability !== "knowledge.page.review") return;
  const exact = (value, names) => value && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).length === names.length && names.every(key => Object.hasOwn(value,key));
  const label = value => typeof value === "string" && value && value.trim() === value && !/\p{Cc}/u.test(value);
  const digest = value => typeof value === "string" && /^[a-f0-9]{64}$/.test(value);
  const id = value => typeof value === "string" && /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(value);
  if (!label(args.page_title)) return;
  if (amendment) {
    const w = args.workflow, {original, before, after} = args;
    const number = value => Number.isInteger(value) && value > 0 && value <= 4294967295;
    const passage = text => typeof text === "string" && text.trim()
      && !/[\p{Bidi_Control}\p{Cc}]/u.test(text.replaceAll("\n",""));
    if (!exact(args, ["workflow","page_title","revision","original","before","after"])
        || !exact(w, ["wiki_id","actor_id","actor_name","conditional_updates_verified"])
        || !number(w.actor_id) || !label(w.actor_name) || !label(w.wiki_id)
        || w.conditional_updates_verified !== true || !number(args.revision)
        || !/^0\/[1-9]\d*$/.test(target.resource) || !number(Number(target.resource.slice(2)))
        || ![original,before,after].every(passage) || before === after
        || !original.includes(before) || original.indexOf(before) !== original.lastIndexOf(before)) return;
    return {amendment, before, after, start:original.indexOf(before)};
  }
  if (!restore && exact(args, ["workflow","properties","page_title","previous_time","previous_editor","schema_sha256"])) {
    const w = args.workflow, change = args.properties;
    const status = item => exact(item, ["id","name","group_id","group_name"])
      && id(item.id) && id(item.group_id) && label(item.name) && label(item.group_name);
    if (!exact(w, ["workspace_id","bot_id","database_id","property_id","property_name","from","to"])
        || ![w.workspace_id,w.bot_id,w.database_id,args.previous_editor].every(id)
        || target.resource.split("/").length !== 2 || !target.resource.split("/").every(id)
        || !digest(args.schema_sha256) || !label(args.previous_time) || !Number.isFinite(Date.parse(args.previous_time))
        || !label(w.property_name) || !label(w.property_id) || !status(w.from) || !status(w.to)
        || w.from.id === w.to.id || w.from.name === w.to.name || !exact(change, [w.property_id])
        || !exact(change[w.property_id], ["status"]) || !exact(change[w.property_id].status, ["id"])
        || change[w.property_id].status.id !== w.to.id) return;
    const display = item => item.name + " · " + item.group_name;
    return {field:w.property_name, before:display(w.from), after:display(w.to)};
  }
  const keys = ["property_id","page_title","previous_version","new_version","previous_review","review"];
  if (restore) keys.push("original_attempt","version_message");
  if (!exact(args, keys) || !/^[1-9]\d*\/[1-9]\d*$/.test(target.resource)
      || !label(args.property_id) || !/^[1-9]\d*$/.test(args.property_id)
      || !Number.isSafeInteger(args.previous_version) || args.previous_version < 1
      || !Number.isSafeInteger(args.new_version) || args.new_version !== args.previous_version + 1
      || (restore && (!id(args.original_attempt) || !label(args.version_message)
        || !/^OpenEmployee correction [a-f0-9]{64}$/.test(args.version_message)))) return;
  function marker(item, allowEmpty) {
    if (allowEmpty && exact(item, ["result"]) && item.result === "unreviewed") return "Unreviewed";
    if (!exact(item, ["result","reference","page_version","storage_sha256"])
        || !["aligned","needs_revision"].includes(item.result) || !digest(item.storage_sha256)
        || !Number.isSafeInteger(item.page_version) || item.page_version < 1
        || !label(item.reference) || !/^REV-[A-Za-z0-9][A-Za-z0-9._-]*$/.test(item.reference)) return;
    return (item.result === "aligned" ? "Aligned" : "Needs revision") + " · " + item.reference
      + " · Page v" + item.page_version;
  }
  const before = marker(args.previous_review, !restore), after = marker(args.review, restore);
  if (before && after && before !== after) return {restore, before, after};
}

// A citation alone cannot establish that every dependency is still readable.
// Always take the explanation from the same private read as the task.
async function checkedTask(id, includeFile = false) {
  let governingChanged = false, delivery, limit, citationCheck;
  const options = includeFile ? {headers: {
    "X-OpenEmployee-Result-File": "include", "X-OpenEmployee-Result-Delivery": "include"
  }} : {};
  const response = await api("/tasks/" + encodeURIComponent(id), options, headers => {
    governingChanged = headers.get("X-OpenEmployee-Brief-Check") === "governing_changed";
    limit = headers.get("X-OpenEmployee-Brief-Limit");
    citationCheck = headers.get("X-OpenEmployee-Brief-Citations");
    delivery = headers.get("X-OpenEmployee-Result-Delivery");
  });
  const detail = response.detail ? {...response.detail, shared_file: response.shared_file} : response;
  return {detail, governingChanged, delivery, limit, citationCheck};
}

function messageDelivery(value, recheck) {
  const match = /^(slack|teams)\/(queued|reserved|sending|verified|uncertain|blocked)$/.exec(value || "");
  if (!match) return;
  const provider = match[1] === "slack" ? "Slack" : "Teams";
  const [state, glyph, note] = {
    verified:["Sent", "checked"],
    uncertain:["Needs review", "review", "Check the conversation before following up."],
    blocked:["Failed", "canceled", "No message sent. Check the private chat setup."]
  }[match[2]] || ["Pending", "waiting"];
  const row = node("div", "", "message-delivery " + glyph);
  const title = node("strong", provider + " · " + state);
  title.prepend(icon(glyph));
  row.append(title);
  row.tabIndex = -1;
  if (note) row.append(node("span", note));
  if (glyph === "waiting") {
    const check = node("button", "Check delivery", "quiet");
    check.type = "button";
    check.onclick = recheck;
    row.append(check);
  }
  return row;
}

async function inspect(id, panel = "", correction = null, savedMessage = "") {
  planner.clear();
  const identity = connectionGeneration, inspection = ++inspectionGeneration;
  selected = id;
  const contents = byId("detail");
  const dialog = byId("task-dialog");
  const current = () => dialog.open && identity === connectionGeneration && inspection === inspectionGeneration && selected === id;
  if (document.querySelector(".work-grid").hidden) usage.open("desk");
  if (!dialog.open) dialog.showModal();
  board.inspecting(id);
  dialog.scrollTop = 0;
  const pending = pendingApprovals.get(id);
  const changing = pendingRequests.get(id);
  const checkingProof = ["proof", "verified", "verify-check"].includes(panel);
  const checkingDelivery = panel === "delivery";
  const checking = node("p", pending ? "Recording approval…" : changing ? "Saving request…" :
    checkingProof ? "Checking the latest outcome…" : checkingDelivery ? "Checking delivery…" : "Opening task…", "task-loading");
  checking.setAttribute("role","status");
  contents.replaceChildren(checking);
  if (checkingProof || checkingDelivery || changing) {
    checking.tabIndex = -1;
    checking.focus();
  }
  let result, governingChanged, delivery, limit, citationCheck;
  try {
    if (changing) {
      await changing.catch(() => {});
      if (!current()) return;
    }
    if (pending) {
      checking.tabIndex = -1;
      checking.focus();
      await pending;
      if (!current()) return;
      panel = "approved";
    }
    ({detail: result, governingChanged, delivery, limit, citationCheck} = await checkedTask(id, true));
  } catch (error) {
    if (!current()) return;
    if ([401,403,404].includes(error.status)) board.syncHelp({id});
    const failure = node("p", panel === "revision-sent"
      ? "Revision requested. Your note was saved, but the latest task could not load. Refresh the task instead of sending another note."
      : panel === "approved" ? "Approval recorded. Refresh the task to see the latest status."
      : panel === "verified" ? "Outcome verified. The latest task could not load. Check its status without submitting again."
      : panel === "verify-check" ? "Could not confirm verification. Check the current outcome before trying again."
      : panel === "proof" ? "Could not load the latest evidence. Try checking again."
      : checkingDelivery ? "Could not check delivery. Reopen this task to check your access."
      : panel === "request-saved" ? savedMessage + " Refresh for the latest status."
      : panel.startsWith("issue-") ? "Couldn’t check this task. Refresh to check for a pending approval before trying again."
      : panel.startsWith("workspace-") ? "Could not check the latest task. Refresh to check its status and your access before taking any further action."
      : pending ? approvalIssue(error)
      : error.message, "notice error");
    failure.tabIndex = -1;
    failure.setAttribute("role","alert");
    contents.replaceChildren(failure);
    if ((checkingProof || checkingDelivery) && ![401,403,404].includes(error.status)) {
      if (checkingDelivery) failure.textContent = "Could not check delivery. The message was not repeated.";
      const retry = node("button", "Retry status check", "secondary");
      failure.id = "proof-read-error";
      retry.type = "button";
      retry.setAttribute("aria-describedby",failure.id);
      retry.onclick = () => { if (current()) inspect(id,panel); };
      contents.append(retry);
      retry.focus();
      return;
    }
    if (correction && ![401,403,404].includes(error.status)) {
      // Do not redisplay private text until access has been checked again.
      failure.textContent = "The latest draft could not load. Recheck access to recover your note before closing this task.";
      const again = node("button","Recheck access","secondary");
      again.id = "retry-revision-access";
      again.type = "button";
      again.onclick = () => { if (current()) inspect(id, "", correction); };
      contents.append(again);
    }
    failure.focus();
    return;
  }
  if (!current()) return;
  board.syncHelp(result.task);
  const handoff = result.can_review && result.scheduling ? await handoffs.options(result.task.id) : null;
  if (!current()) return;
  const receiving = handoff?.kind === "received";
  const eligible = !!(result.research_brief && result.can_review && result.task.state === "waiting"
    && !result.outcome && !result.review && !result.result_check && !receiving);
  const dispute = eligible && result.research_gaps?.some(gap => gap.field && gap.sources && researchGapText(gap));
  const statusGap = eligible && result.research_gaps?.find(gap => gap.reason === "completion_required" && gap.status_issue);
  const entryGap = result.research_gaps?.find(gap => gap.reason === "other_entry");
  const lineIssue = gap => {
    const check = gap.line_check;
    if (gap.reason !== "value_unresolved" || result.research_brief?.citations.length !== 1 ||
        result.research_brief.facts[gap.field] !== null || !check || typeof check.label !== "string" || !check.label) return "";
    switch (check.issue) {
      case "missing": return "The requested label is missing from this source.";
      case "blank": return "The requested line is blank.";
      case "repeated": return "The label appears more than once. Check which entry applies.";
      case "malformed": return "The label and value must be on one line.";
      case "different": return "The line does not match the requested format.";
      default: return "";
    }
  };
  const missing = gap => eligible && gap.stage === "evidence" && ["value_unresolved", "support_insufficient"].includes(gap.reason)
    && typeof gap.field === "string" && /^[A-Za-z0-9][A-Za-z0-9_.-]{0,95}$/.test(gap.field)
    && Object.hasOwn(result.research_brief.facts, gap.field) && result.research_brief.facts[gap.field] === null;
  const unresolved = result.research_gaps?.some(missing);
  const reviewGap = dispute || statusGap || entryGap || unresolved;
  const summary = node("header", "", "task-summary");
  const owner = board.owner(result.task.seat_id);
  const title = node("h3", result.task.title);
  title.dir = "auto";
  title.tabIndex = -1;
  const state = board.taskState(result.task.state);
  state.id = "detail-state";
  summary.append(state, title);
  const updated = new Date(result.task.updated_at);
  const when = updated.toLocaleString(undefined, {dateStyle:"medium", timeStyle:"short"});
  const meta = node("div", "", "task-meta");
  meta.id = "detail-meta";
  title.setAttribute("aria-describedby","detail-state detail-meta");
  if (owner) meta.append(node("span", "Assigned to " + (owner.label || owner.name)));
  const time = node("time", "Updated " + when);
  time.dateTime = result.task.updated_at;
  meta.append(time);
  summary.append(meta);
  if (result.instructions && result.instructions !== result.task.title) {
    const text = node("p", result.instructions);
    text.dir = "auto";
    text.tabIndex = 0;
    text.setAttribute("role","region");
    text.setAttribute("aria-label","Task instructions");
    const note = node("section", "", "task-instructions");
    note.append(node("h4", "Request"), text);
    summary.append(note);
  }
  const statusHint = {
    queued: owner?.paused ? "Work will wait until this AI employee resumes." : "Waiting for the AI employee to start.",
    waiting: governingChanged
      ? "The original passages are still readable. Check which record applies in Knowledge, then request a new brief. The earlier draft is no longer usable."
      : dispute && (!result.wait || ["review_requested", "operator_review"].includes(result.wait.kind))
      ? "The records disagree. Decide whether to request a revision."
      : result.task.state === "waiting" ? waitingHint(result) : "",
    waiting_approval: result.review ? "" : "An authorized reviewer needs to approve the next action.",
    needs_reconciliation: !result.can_review ? "The team is checking whether the last action went through."
      : result.result_check ? "" : "The last action could not be confirmed here. Check the original record with the team. Do not repeat the action.",
    closed: "Closed by a person. Any outstanding commitments still need to be checked."
  }[result.task.state];
  const waitingForHelp = handoff?.kind === "sent" && handoff.revision === result.task.revision &&
    handoff.progress && result.wait?.kind === "review_requested";
  const humanHelp = result.can_review && result.task.employee_help;
  const blocker = governingChanged ? "Governing decision changed" : briefBlocker(result);
  if (statusHint && !waitingForHelp && !(humanHelp && result.wait?.kind === "review_requested")) {
    const next = node("p", statusHint, "task-next");
    if (blocker) {
      const box = node("section", "", "research-gaps brief-blocker");
      const heading = node("h4", blocker);
      heading.id = "brief-blocker-heading";
      next.id = "brief-next-step";
      box.setAttribute("aria-labelledby", heading.id);
      box.append(heading, next);
      summary.append(box);
    } else summary.append(next);
  }
  const detailNotice = node("p", "", "notice");
  detailNotice.id = "detail-notice";
  detailNotice.setAttribute("role", "status");
  detailNotice.tabIndex = -1;
  function announce(text, error = false) {
    if (!current()) return;
    detailNotice.textContent = text;
    detailNotice.classList.toggle("error", error);
    detailNotice.focus();
  }
  // Keep keyboard focus during the request. Native disabled buttons lose
  // focus, so suppress duplicate activation explicitly while waiting.
  function startReview(button) {
    if (!current() || button.disabled || button.getAttribute("aria-disabled") === "true") return false;
    button.setAttribute("aria-disabled","true");
    return true;
  }
  contents.replaceChildren(summary, detailNotice);
  const saved = async (target, text) => {
    if (!current()) return;
    try { await refresh(true); } catch { /* Always re-read the task itself. */ }
    if (current()) await inspect(target, "request-saved", null, text);
  };
  const open = target => { if (current()) inspect(target).catch(report); };
  if (result.can_manage_meeting) {
    contents.append(taskMeeting({api, node, icon, current, task: result.task,
      pending: pendingMeetings, open, refresh: () => open(id)}));
  }
  const actions = result.request_actions && requestActions({
    api, node, current, result, pendingRequests, taskState:board.taskState, icon,
    employee:owner?.label || owner?.name, open, saved
  });
  if (actions) {
    if (result.review || result.result_check) contents.append(actions.panel);
    else summary.append(actions.panel);
  }
  const beforeCall = blocker && result.wait?.kind === "model_not_started";
  if (result.can_review && result.retry_report_receipt && !receiving &&
      result.task.state === "waiting" && !result.outcome && !result.review &&
      result.receipts.some(r => r.verified && r.attempt_id === result.retry_report_receipt)) {
    const group = node("div", "", "report-recovery");
    const retry = node("button", "Retry report only");
    const hint = node("p", "Uses one model call. The action won’t run again.", "muted");
    hint.id = "retry-report-cost";
    retry.type = "button";
    retry.setAttribute("aria-describedby", hint.id);
    retry.onclick = async () => {
      if (pendingRequests.has(id) || !startReview(retry)) return;
      detailNotice.textContent = "Requesting report...";
      const write = api("/tasks/" + encodeURIComponent(id) + "/retry-report", {
        method: "POST", body: JSON.stringify({revision:result.task.revision, receipt:result.retry_report_receipt})
      });
      pendingRequests.set(id, write);
      try {
        await write;
      } catch (error) {
        if (!current()) return;
        group.remove();
        if ([401,403,404].includes(error.status)) {
          contents.replaceChildren(detailNotice);
          announce("You can no longer review this task.", true);
        } else announce(error.status === 409 ? "The task or its proof changed. Refresh to review it."
          : "Couldn’t confirm the request. Refresh to check the task before trying again.", true);
        return;
      } finally {
        if (pendingRequests.get(id) === write) pendingRequests.delete(id);
      }
      if (current()) await saved(id, "Report requested. The original receipt is still attached.");
    };
    group.append(retry, hint);
    if (actions?.panel.parentNode === summary) actions.panel.before(group);
    else summary.append(group);
  }
  if (result.can_review && !result.retry_report_receipt && result.pinned_model && result.task.state === "waiting"
      && (["model_unavailable","model_access","usage_unavailable"].includes(result.wait?.kind) || beforeCall)
      && !result.outcome && !result.review && !result.result_check && !receiving) {
    summary.append(modelRecovery({api, node, current, result, pendingRequests, contents, open, saved}));
  }
  if (result.can_review && result.task.state === "waiting"
      && (result.wait?.kind === "finding_rejected" || (beforeCall && !result.pinned_model))
      && !result.research_brief && !result.outcome && !result.review && !receiving) {
    const retry = node("button","Retry draft","secondary");
    retry.type = "button";
    const hint = node("p",beforeCall ? "A retry can start a billable model call."
      : "Uses a new model call to check the current records. Nothing will be sent to the requester.","muted");
    hint.id = "brief-retry-hint";
    retry.setAttribute("aria-describedby",beforeCall ? "brief-next-step " + hint.id : hint.id);
    retry.onclick = async () => {
      if (!startReview(retry)) return;
      detailNotice.textContent = "Requesting a new draft...";
      try {
        await api("/tasks/" + encodeURIComponent(id) + "/retry", {
          method:"POST", body:JSON.stringify({revision:result.task.revision})
        });
      } catch (error) {
        if (!current()) return;
        retry.remove();
        hint.remove();
        if ([401,403,404].includes(error.status)) {
          contents.replaceChildren(detailNotice);
          announce("Your review access is no longer available.",true);
        } else announce(error.status === 409 ? "The task changed. Refresh to see the latest version."
          : "Could not confirm the retry. Refresh the task to check its status.",true);
        return;
      }
      if (!current()) return;
      try { await refresh(true); } catch { /* The task view can still reload. */ }
      if (current()) await inspect(id, "brief-retried");
    };
    summary.append(hint,retry);
  }
  const help = handoffs.action(result.task, handoff, current);
  if (help) contents.append(help);
  title.focus({preventScroll: true});
  title.scrollIntoView({block:"nearest", inline:"nearest"});
  if (result.task.state === "needs_reconciliation" && result.can_review && result.result_check) {
    const check = result.result_check;
    const card = node("section", "", "approval-card result-check");
    const body = node("p", "Work is on hold. Check the original record in ");
    body.id = "check-guidance";
    body.append(node("strong", check.connection_label), ". This won’t repeat the action.");
    const button = node("button", "Check result");
    button.type = "button";
    button.setAttribute("aria-describedby","check-guidance");
    const status = node("p", "", "check-status");
    status.id = "check-status";
    status.setAttribute("role", "status");
    status.tabIndex = -1;
    button.addEventListener("click", async () => {
      if (!startReview(button)) return;
      status.textContent = "Checking the record…";
      try {
        const proof = await api("/attempts/" + encodeURIComponent(check.attempt_id) + "/reconcile", {method:"POST"});
        if (!current()) return;
        if (proof.verified !== true) {
          status.textContent = "The record doesn’t confirm the change yet. Work is still on hold. Check again later or contact the team.";
          button.textContent = "Check again";
          button.setAttribute("aria-describedby","check-guidance check-status");
          button.removeAttribute("aria-disabled");
          if (document.activeElement === button) status.focus();
          return;
        }
        status.textContent = "Change confirmed. Updating the task…";
        await refresh();
        if (current()) await inspect(id, "checked");
      } catch (error) {
        if (!current()) return;
        const changed = [401, 403, 404, 409].includes(error.status);
        if (changed) body.remove();
        button.setAttribute("aria-describedby", status.id);
        status.textContent = changed
          ? "The task or your access changed. Refresh the task to see what’s available."
          : "The result couldn’t be loaded. Refresh the task to see its current status.";
        if (document.activeElement === button) status.focus();
        button.disabled = true;
      }
    });
    const question = node("h4", "Did the last change go through?");
    question.id = "check-heading";
    card.setAttribute("aria-labelledby", question.id);
    card.append(question, body, status, button);
    detailNotice.after(card);
  }
  if (result.can_review && result.has_mail_evidence) contents.append(mailEvidence({ api, node, task: result.task }));
  if (result.can_review && ["waiting", "queued"].includes(result.task.state) &&
      result.receipts.some(r => r.verified && r.evidence?.ticket?.organization_id && r.evidence.ticket.status)) {
    contents.append(supportReview({api, node, current, task:result.task, receipts:result.receipts}));
  }
  if (result.can_review && result.has_engineering) {
    const engineering = engineeringDesk({ api, node, task: result.task, current,
      reload: async () => {
        if (!current()) return;
        await refresh();
        if (current()) await inspect(id, "engineering");
      }
    });
    contents.append(engineering);
    if (panel === "engineering") {
      engineering.open = true;
      engineering.querySelector("summary").focus();
    }
  }
  if (result.can_review) {
    contents.append(linkedCommitments({ api, node, task:result.task, current, owner:board.owner, icon,
      openRound: roundId => {
        if (!current()) return;
        dialog.close();
        usage.open("rounds");
        rounds.openRound(roundId, true);
      }
    }));
  }
  let fileResult = null;
  const files = taskFiles({ api, node, task: result.task, reviewer: result.can_review,
    chooseResult: !receiving && result.can_review && result.task.state === "waiting" &&
      result.outcome?.check?.status === "ready" && !result.outcome.reviewed_by
      ? (file,visible) => fileResult?.select(file,visible) : null,
    reload: async () => {
      if (!files.isConnected || selected !== id) return;
      await refresh();
      if (files.isConnected && selected === id) await inspect(id, "files");
    }
  });
  contents.append(files);
  const carry = correction && result.can_review && result.task.seat_id === correction.seat ? correction : null;
  if (result.research_brief && result.can_review) {
    const brief = node("section", "", "task-brief");
    const finding = result.research_brief;
    const labels = { prepare:"Provisional", escalate:"Needs a decision", reconciled:"Reconciliation proposed" };
    const header = node("div", "", "brief-heading");
    header.append(node("h4", "Research brief"), node("span", labels[finding.decision], "badge"));
    brief.append(header);
    const explanation = new Map([
      ["fields", "The second reading named a source for a value but left it out of the citations."],
      ["decision", "The second reading named a source for the recommendation but left it out of the citations."],
      ["fields_and_decision", "The citations omit sources named for both the values and the recommendation."],
      ["identifier", "An identifier was found in the citations, but not in the sources named for that field."],
      ["other_record", "A cited source names a different ID of the same type. Check whether it applies to this request."],
      ["unassigned", "At least one citation was not linked to a value or to the recommendation."]
    ]).get(citationCheck);
    if (explanation) {
      const note = node("p", "", "brief-scope brief-citation-check");
      note.append(node("strong", "Check the citations. "), explanation);
      brief.append(note);
    }
    const review = finding.review;
    const outcome = review?.purpose.outcome_field;
    const references = finding.citations.map((citation, i) => ({citation, label:"Source " + (i + 1)}));
    function comparisonNumbers(sources) {
      // Supplementary records never count as citations, even for later disputes.
      const citedHere = n => Number.isInteger(n) && n >= 1 && n <= finding.citations.length;
      if (Array.isArray(sources)) {
        return sources.length === 2 && sources[0] !== sources[1] && sources.every(citedHere) ? sources : null;
      }
      const {cited, other} = sources || {};
      if (!citedHere(cited) || typeof other !== "string" ||
          !/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i.test(other)) return null;
      let index = references.findIndex(r => r.citation.toLowerCase() === other.toLowerCase());
      if (index < 0) {
        index = references.length;
        references.push({citation:other, label:"Other record " + (index - finding.citations.length + 1)});
      } else if (index < finding.citations.length) return null;
      return [cited, index + 1];
    }
    const sources = [];
    const navigation = node("div", "", "brief-source-actions");
    function sourceLink(number, field, pair) {
      const link = node("button", references[number - 1].label, "brief-jump");
      link.type = "button";
      link.setAttribute("aria-controls", "brief-source-" + number);
      link.setAttribute("aria-label", link.textContent + " for " + field.replaceAll("_", " "));
      link.onclick = () => {
        if (!current()) return;
        const {record, load} = sources[number - 1];
        // A source may be used for several disputes. Return to the exact
        // field the reviewer followed, never a link from another pair.
        navigation.remove();
        if (pair) {
          const back = node("button", "Back to " + field.replaceAll("_", " "), "quiet");
          back.type = "button";
          back.onclick = () => { if (current()) link.focus(); };
          navigation.replaceChildren(back);
          if (pair.childElementCount === 2) {
            const other = pair.firstElementChild === link ? pair.lastElementChild : pair.firstElementChild;
            const compare = node("button", "Compare with " + other.textContent, "secondary");
            compare.type = "button";
            compare.onclick = () => { if (current()) other.click(); };
            navigation.prepend(compare);
          }
          record.append(navigation);
        }
        // An open record doesn't fire toggle a second time. The reviewer
        // may have lost access or the evidence may have changed since then.
        if (record.open) load();
        else record.open = true;
        record.querySelector("summary").focus();
      };
      return link;
    }
    const gaps = (result.research_gaps || []).filter(gap => gap.field && researchGapText(gap));
    const questions = [];
    const listedMissing = new Set();
    if (gaps.length) {
      const notice = node("section","","research-gaps");
      const heading = node("h5","What needs checking");
      heading.id = "research-gap-heading";
      notice.setAttribute("aria-labelledby",heading.id);
      notice.append(heading);
      const exhausted = limit === "searches" ? "search limit" : limit === "opens" ? "source-opening limit"
        : limit === "both" ? "search and source-opening limits" : "";
      if (unresolved && exhausted) {
        const reason = node("p", "This draft reached its " + exhausted + ".", "brief-limit");
        reason.id = "brief-limit";
        notice.append(reason);
        title.setAttribute("aria-describedby", "detail-state detail-meta brief-limit");
      }
      const list = node("ul");
      for (const gap of gaps) {
        const row = node("li");
        const issue = lineIssue(gap);
        const simple = exhausted && missing(gap) && gap.reason === "value_unresolved"
          && !gap.sources && !gap.line_check && gap.field !== outcome;
        const field = gap.field.replaceAll("_", " ");
        if (simple) {
          listedMissing.add(gap.field);
          row.className = "missing-fact";
          row.append(node("strong", field));
        } else row.append(node("strong",field + ": "),issue || researchGapText(gap));
        if (issue) {
          const {label, unit} = gap.line_check;
          const target = node("div", "Requested: ");
          target.append(node("bdi", label));
          if (unit) target.append(" in ", node("bdi", unit));
          row.append(target);
        }
        if (gap.sources || ["values_differ", "other_record_differs", "completion_differs"].includes(gap.reason)) {
          const numbers = comparisonNumbers(gap.sources);
          if (!numbers) {
            row.append(" The source comparison is unavailable. Request a fresh brief.");
            list.append(row);
            continue;
          }
          const pair = node("div", "", "brief-comparison");
          for (const number of numbers) {
            const button = sourceLink(number, gap.field, pair);
            button.className = "secondary";
            pair.append(button);
          }
          row.append(pair);
        } else if (issue || (gap.field === outcome && (gap === entryGap || (gap === statusGap && review.purpose.completion)))) {
          const support = finding.support?.[gap.field];
          const index = issue ? 0 : support?.kind === "verbatim" ? finding.citations.indexOf(support.citation) : -1;
          if (index >= 0) {
            const actions = node("div", "", "brief-comparison");
            const check = sourceLink(index + 1, gap.field, actions);
            check.className = "secondary";
            check.textContent = "Check " + references[index].label;
            check.setAttribute("aria-label", check.textContent + " for " + gap.field.replaceAll("_", " "));
            actions.append(check);
            if (gap === statusGap) {
              const {label, equals} = review.purpose.completion;
              row.append(node("div", "Required: " + label + ": " + equals));
            }
            row.append(actions);
          }
        }
        if (exhausted && missing(gap)) {
          const label = "Ask about " + field;
          const button = node("button", simple ? "Ask" : label, "secondary brief-question");
          if (simple) button.setAttribute("aria-label", label);
          button.type = "button";
          button.setAttribute("aria-describedby", "brief-limit");
          questions.push({button, field});
          row.append(button);
        }
        list.append(row);
      }
      notice.append(list);
      brief.append(notice);
    } else if (review) {
      const goal = outcome ? "Requested: reconcile the event using " + outcome.replaceAll("_", " ") + "."
        : "Requested: prepare a draft.";
      let note = goal;
      if (review.proposed_decision !== finding.decision) {
        note += review.proposed_decision === "reconciled" ? " The worker suggested reconciliation."
          : " The worker returned a provisional result.";
        if (Object.values(finding.facts).includes(null)) note += " Some values remain unresolved.";
        else if (outcome && review.proposed_decision === "reconciled") {
          note += " The selected source does not qualify as a current business record.";
        }
      }
      brief.append(node("p", note, "brief-scope"));
    }
    if (!gaps.length) brief.append(node("p", "Review the evidence before using this draft. No external action was taken."));
    const facts = node("dl");
    for (const [key, value] of Object.entries(finding.facts)) {
      if (value === null && listedMissing.has(key)) continue;
      if (key === entryGap?.field) {
        facts.append(node("dt", key.replaceAll("_", " ")), node("dd", "Unconfirmed"));
        continue;
      }
      const item = node("dd", value == null ? "Unresolved" : String(value));
      if (outcome === key && review.purpose.completion && !statusGap) {
        const {label, equals} = review.purpose.completion;
        item.append(node("small", "Required on this record: " + label + ": " + equals));
      } else if (outcome === key && !gaps.some(gap => gap.field === key)) {
        item.append(node("small", "Check this field against the completed event."));
      }
      const support = value != null && finding.support?.[key];
      if (support?.kind === "verbatim" || support?.kind === "source_number") {
        const index = finding.citations.indexOf(support.citation);
        if (index >= 0) {
          const label = result.research_labels?.[key];
          const note = node("small");
          const amount = support.kind === "source_number";
          if (typeof label === "string") {
            const unit = result.research_units?.[key];
            const quantity = amount ? ": " + support.raw + (typeof unit === "string" ? " " + unit : "") : "";
            note.append("Matched “", node("bdi", label + quantity), "” in ");
          } else note.append(amount ? "From " + support.raw + " in " : "Exact match in ");
          note.append(sourceLink(index + 1, key));
          item.append(note);
        }
      } else if (support?.kind === "calculation") {
        item.append(node("small", "Matches the reviewed calculation"));
      } else if (support?.kind === "derived") {
        item.append(node("small", describeOperation(support, finding.facts), "brief-operation"));
      }
      facts.append(node("dt", key.replaceAll("_", " ")), item);
    }
    if (facts.childElementCount) brief.append(facts);
    if (!gaps.length && finding.support && Object.keys(finding.support).length) {
      brief.append(node("p", "Check the meaning and context. A matching value can still refer to the wrong event or period."));
    }
    function withdrawBrief(reason) {
      if (!current()) return;
      // A pending revision check must not redisplay or submit this draft.
      ++inspectionGeneration;
      const note = contents.querySelector("#revision-note");
      if (note) note.value = "";
      const alert = node("p", reason, "notice error");
      alert.id = "brief-withdrawn";
      alert.setAttribute("role", "alert");
      const check = node("button", "Check task again", "secondary");
      check.type = "button";
      check.setAttribute("aria-describedby", alert.id);
      check.onclick = () => {
        if (check.isConnected && dialog.open && selected === id && identity === connectionGeneration) inspect(id);
      };
      contents.replaceChildren(alert, check);
      check.focus();
    }
    references.forEach(({citation, label}, i) => {
      const evidence = node("details");
      evidence.id = "brief-source-" + (i + 1);
      const body = node("div");
      const visible = node("summary", i < finding.citations.length ? label : label + " (not cited)");
      let generation = 0;
      evidence.append(visible, body);
      const load = async () => {
        const request = ++generation;
        body.replaceChildren();
        if (!evidence.open) return;
        const active = () => current() && evidence.isConnected && evidence.open && request === generation;
        body.append(node("p", "Checking source…", "muted"));
        try {
          const hit = await api("/knowledge/citations/" + encodeURIComponent(citation));
          if (!active()) return;
          // The passage can remain readable after its governing decision
          // changes. Only the current task also checks every draft dependency.
          const {detail:latest, governingChanged:decisionChanged, citationCheck:currentCheck} = await checkedTask(id);
          if (!current() || !evidence.isConnected) return;
          if (!latest.can_review || !latest.research_brief) {
            withdrawBrief(decisionChanged && hit.precedence?.status === "superseded"
              ? "Another source takes precedence. Check the current record before using the answer."
              : decisionChanged ? "The governing decision changed. Check the task before using the answer."
              : "This draft or your review access changed. Check the task before using the answer.");
            return;
          }
          if (latest.task.id !== id || latest.task.seat_id !== result.task.seat_id ||
              latest.task.revision !== result.task.revision || currentCheck !== citationCheck ||
              JSON.stringify(latest.research_gaps) !== JSON.stringify(result.research_gaps) ||
              JSON.stringify(latest.research_brief) !== JSON.stringify(finding)) {
            withdrawBrief("The draft changed. Check the latest version before reviewing it.");
            return;
          }
          if (!active()) return;
          body.replaceChildren();
          if (hit.precedence) body.append(node("small",
            hit.precedence.status === "governing" ? "Governing source" : "Superseded source / historical comparison"));
          body.append(node("strong", hit.title), node("p", hit.locator + " / " + hit.source_revision),
            node("blockquote", hit.excerpt));
        } catch (error) {
          if (!current() || !evidence.isConnected) return;
          if ([401,403,404,409,410].includes(error.status)) {
            withdrawBrief("The source changed or you no longer have access. Check with the source owner.");
          } else if (active()) {
            const again = node("button", "Retry source check", "secondary");
            again.type = "button";
            again.onclick = () => { visible.focus(); load(); };
            const alert = node("p", "Could not check this source. Try again before relying on this draft.", "notice error");
            alert.setAttribute("role", "alert");
            body.replaceChildren(alert, again);
          }
        }
      };
      evidence.ontoggle = load;
      sources.push({record:evidence, load});
      brief.append(evidence);
    });
    if (eligible) {
      const revision = briefRevision({result, current, contents, carry, eligible, dispute,
        employee:owner?.label || owner?.name, questions, limit, citationCheck});
      if (reviewGap) brief.querySelector(".research-gaps").after(revision);
      else brief.append(revision);
    }
    if (reviewGap) detailNotice.after(brief);
    else contents.append(brief);
  }
  if (carry && !eligible) contents.append(briefRevision({result, current, contents, carry, eligible}));
  if (carry) contents.querySelector("#revision-status")?.focus();
  else if (correction) announce("This draft or your review access is no longer available.",true);
  if (panel === "revision-sent") announce("Revision requested. Your note was saved and the task returned to the queue.");
  if (panel === "brief-retried") announce("A new draft was requested. Refresh to check progress.");
  if (panel === "files") files.open = true;
  if (result.can_review) {
    let managementTarget = null;
    const manage = node("details", "", "task-management");
    const manageSummary = node("summary", "Manage task");
    const secondary = node("div", "", "task-management-body");
    manage.append(manageSummary, secondary);
    if (!receiving && !["done", "closed", "canceled"].includes(result.task.state)) {
      secondary.append(planner.action(result.task, current));
    }
    if (result.can_set_standby && ["queued", "running"].includes(result.task.state)) {
      const standby = standbyPanel(result.task, current);
      secondary.append(standby);
      if (panel === "standby") {
        standby.open = true;
        managementTarget = standby;
      }
    }
    if (result.scheduling) {
      const priority = priorityPanel(result);
      secondary.append(priority);
      if (panel === "priority") {
        priority.open = true;
        managementTarget = priority;
      }
    }
    const tracker = trackerPanel(result.task, current, result.review?.github_issue ||
      ["tracker.linear.issue.create", "tracker.jira.cloud.issue.create", "tracker.jira.data_center.issue.create"].includes(result.review?.effect?.capability));
    const employee = collaboration(result);
    if (humanHelp) summary.append(employee);
    else secondary.append(employee);
    secondary.append(tracker);
    if (actions?.close) secondary.append(actions.close);
    if (panel === "tracker") {
      tracker.open = true;
      managementTarget = tracker;
    }
    contents.append(learningHistory({api, node, current, task:result.task, pending:pendingLearning, icon}));
    if (owner?.mode !== "replay") {
      contents.append(taskUsage({api, node, task:result.task, owner, current, usage}));
    }
    const close = async (job, body) => {
      if (!current() || pendingRequests.has(id)) return;
      const saving = node("p","Closing task…","task-loading");
      saving.tabIndex = -1;
      saving.setAttribute("role","status");
      contents.replaceChildren(saving);
      saving.focus();
      const path = "/tasks/" + encodeURIComponent(id) + "/workspace-proof/" + encodeURIComponent(job);
      const pending = api(path + "/close-unverified",{method:"POST",body:JSON.stringify(body)});
      pendingRequests.set(id,pending);
      let outcome = "workspace-closed";
      try {
        await pending;
      } catch (error) {
        outcome = [403,404].includes(error.status) ? "workspace-denied"
          : error.status === 409 ? "workspace-stale" : "workspace-check";
      } finally {
        if (pendingRequests.get(id) === pending) pendingRequests.delete(id);
      }
      // Even if the reply was lost, read current state and never repeat the write.
      if (current()) await inspect(id,outcome);
      if (identity === connectionGeneration) await refresh(true).catch(() => {});
    };
    const computer = workspaceEvidence({api, node, task:result.task, current, seat:owner, close});
    secondary.append(computer);
    if (panel === "computer") {
      computer.open = true;
      managementTarget = computer;
    }
    if (secondary.childElementCount) contents.append(manage);
    if (managementTarget) {
      manage.open = true;
      requestAnimationFrame(() => managementTarget.querySelector("summary")?.focus());
    }
  }
  if (result.review) {
    const effect = result.review.effect;
    const change = !receiving && pageReviewChange(effect);
    const restore = change?.restore;
    const practice = owner?.mode === "replay" && effect.capability === "fixture.record.put";
    const comment = result.review.github_comment && effect.capability === "tracker.issue.comment"
      && typeof effect.arguments.body === "string" && Object.keys(effect.arguments).length === 4
      && effect.arguments.body.match(/^([\s\S]+)\n\n(<!-- openemployee-comment:[0-9a-f]{64} -->)$/);
    const creation = result.review.github_issue && effect.capability === "tracker.issue.create"
      && effect.target.resource === "issues" && Object.keys(effect.arguments).length === 4
      && ["repository","author_id","title","body"].every(key => typeof effect.arguments[key] === "string")
      && effect.arguments.body.match(/^([\s\S]+)\n\n(<!-- openemployee-issue:[0-9a-f]{64} -->)$/);
    const linear = effect.capability === "tracker.linear.issue.create"
      && Object.keys(effect.arguments).length === 6
      && ["team_key","workspace_id","author_id","title","body","issue_id"].every(key => typeof effect.arguments[key] === "string");
    const dc = effect.capability === "tracker.jira.data_center.issue.create";
    const jiraName = dc ? "Jira Data Center" : "Jira Cloud";
    const jira = (dc || effect.capability === "tracker.jira.cloud.issue.create")
      && Object.keys(effect.arguments).length === (dc ? 8 : 9)
      && [dc ? "jira_dc_site" : "cloud_id", "project_key", "issue_type_id", "issue_type", "author_id", "title", "body", "label"]
        .every(key => typeof effect.arguments[key] === "string")
      && (dc || effect.arguments.document?.type === "doc");
    const linearComment = effect.capability === "tracker.linear.issue.comment"
      && Object.keys(effect.arguments).length === 8
      && ["workspace_id","team_id","team_key","issue_id","assignee_id","author_id","body","comment_id"]
        .every(key => typeof effect.arguments[key] === "string");
    const cloudComment = effect.capability === "tracker.jira.cloud.issue.comment"
      && Object.keys(effect.arguments).length === 9 && effect.arguments.document?.type === "doc"
      && ["cloud_id","project_id","project_key","issue_id","assignee_id","author_id","body","reference"]
        .every(key => typeof effect.arguments[key] === "string");
    const dcComment = effect.capability === "tracker.jira.data_center.issue.comment"
      && Object.keys(effect.arguments).length === 8
      && ["jira_dc_site","project_id","project_key","issue_id","assignee_id","author_id","body","reference"]
        .every(key => typeof effect.arguments[key] === "string");
    const commentSite = cloudComment ? "Jira Cloud" : dcComment ? "Jira Data Center" : linearComment ? "Linear" : "";
    const support = effect.capability === "support.case.reply";
    const reply = !receiving && zendeskReply(effect);
    const githubPublication = comment || creation;
    const publication = githubPublication || linear || jira || commentSite || reply;
    const search = effect.capability === "web.search" && effect.target.resource === "public"
      && typeof effect.arguments.query === "string" && Object.keys(effect.arguments).length === 1;
    const card = node("section", "", "approval-card action-review");
    const summary = node("dl");
    function value(key, datum) {
      const verbatim = typeof datum !== "string" || !datum.trim() || datum !== datum.trim();
      const content = node("dd", verbatim && !(reply && key === "Public reply") ? JSON.stringify(datum, null, 2) : datum);
      content.dir = "auto";
      const line = node("div","","action-line");
      if (key === "New value" || key === "New title" || key === "Restore to") line.classList.add("proposed-value");
      if (publication && ["Comment","Title","Description"].includes(key)) line.classList.add("proposed-value", "issue-comment");
      line.append(node("dt", key), content);
      summary.append(line);
      return content;
    }
    if (!publication && !change && !search) value("Action", practice ? "Update a practice record" : receiving
      ? (effect.capability === "tracker.issue.rename" ? "Rename issue" : "Read issue") : effect.capability);
    if (change) {
      const args = effect.arguments;
      value("Page", args.page_title);
      if (change.field) value("Field", change.field);
      value(change.amendment ? "Current" : "Expected", change.before).parentElement.classList.add("review-before");
      value("Proposed", change.after).parentElement.classList.add("review-after","proposed-value");
      if (change.amendment) {
        card.classList.add("wiki-amendment");
        value("Wiki", args.workflow.wiki_id + " · Page " + effect.target.resource.slice(2) + " · Revision " + args.revision);
        value("Editor", args.workflow.actor_name + " · ID " + args.workflow.actor_id);
      } else if (change.field) {
        value("Last edit", args.previous_time);
        value("Source / page", effect.target.resource);
      } else {
        value("Space / page", effect.target.resource);
        value("Review version", args.previous_version + " → " + args.new_version)
          .append(node("small", "Property " + args.property_id, "connection-reference"));
      }
    }
    if (!practice && !publication) {
      const label = result.review.connection_label;
      const connection = value("Connection", label || (receiving ? "Unavailable" : effect.target.connection));
      if (label && !receiving && !change) connection.append(node("small", effect.target.connection, "connection-reference"));
    }
    if (reply) {
      const ticket = value("Ticket", "#" + reply.ticket + " · Organization " + reply.organization);
      ticket.append(node("small", result.review.connection_label || effect.target.connection, "connection-reference"));
      value("Public reply", reply.body).parentElement.classList.add("proposed-value", "issue-comment");
      value("Requester", "User #" + reply.requester);
      value("Posting as", "Agent #" + reply.agent);
      value("Version", reply.version);
    } else if (search) {
      value("Query",effect.arguments.query).classList.add("search-query");
    } else if (commentSite) {
      const issue = value(commentSite + " issue", effect.target.resource);
      issue.append(node("small", result.review.connection_label || effect.target.connection, "connection-reference"));
      value("Comment", effect.arguments.body);
    } else if (jira) {
      const args = effect.arguments;
      const project = value(jiraName + " project", args.project_key + " · " + args.issue_type);
      project.append(node("small", result.review.connection_label || effect.target.connection, "connection-reference"));
      value("Title", args.title);
      value("Description", args.body);
      value("Recovery label", args.label);
    } else if (linear) {
      const args = effect.arguments;
      const team = value("Linear team", args.team_key);
      team.append(node("small", result.review.connection_label || effect.target.connection, "connection-reference"));
      value("Title", args.title);
      value("Description", args.body);
    } else if (publication) {
      const args = effect.arguments;
      if (creation) value("Repository", args.repository);
      else {
        const issue = value("Issue", args.repository + "#" + effect.target.resource);
        issue.append(node("small", "Issue ID " + args.issue_id, "connection-reference"));
      }
      const author = value("Connection", result.review.connection_label || "GitHub");
      author.append(node("small", "GitHub account ID " + args.author_id, "connection-reference"));
      if (creation) value("Title", args.title);
      value(creation ? "Description" : "Comment", publication[1]);
    } else if (!change) {
      value(receiving ? "Issue" : "Destination", effect.target.resource);
      const fields = new Map([["field","Field"],["value","New value"],["expected_revision","Required version"]]);
      const entries = Object.entries(effect.arguments);
      // Group the field with the proposed value. Keep unknown arguments and
      // preconditions in the review, even for practice records.
      if (practice) entries.sort(([a],[b]) => Number(a === "expected_revision") - Number(b === "expected_revision"));
      for (const [key, datum] of entries) {
        value(receiving && key === "title" ? "New title" : practice ? fields.get(key) || key : key, datum);
      }
    }
    const explanation = node("details");
    const raw = node("pre", JSON.stringify(effect, null, 2));
    raw.tabIndex = 0;
    raw.setAttribute("role","region");
    raw.setAttribute("aria-label","Full action details");
    explanation.append(node("summary", githubPublication ? "Delivery reference and full action" : "Full action record"), raw);
    if (githubPublication) explanation.insertBefore(node("p", "OpenEmployee delivery reference: " + githubPublication[2]), raw);
    const button = node("button", support ? "Approve public reply" : search ? "Approve search" : creation || linear || jira ? "Approve issue" : comment || commentSite ? "Approve comment"
      : change?.amendment ? "Approve text change" : restore ? "Approve correction" : "Approve this action");
    const requestHeading = node("h4", support ? "Post a public Zendesk reply?" : search ? "Send this web search?" : jira ? "Create a " + jiraName + " issue?" : linear ? "Create a Linear issue?" : creation ? "Create a GitHub issue?" : commentSite ? "Post a " + commentSite + " comment?" : comment ? "Post a GitHub comment?"
      : change?.amendment ? "Change this wiki page?" : restore ? "Restore the previous page review?" : change?.field ? "Change page status?"
      : change ? "Record a page review?" : "Approval requested");
    requestHeading.prepend(icon("approval"));
    requestHeading.id = "approval-heading";
    card.setAttribute("aria-labelledby", requestHeading.id);
    summary.id = "approval-values";
    button.setAttribute("aria-describedby", "detail-meta " + (change || search || support ? "approval-heading " : "") + summary.id + " approval-scope");
    if (support && (!reply || !result.can_review)) button.disabled = true;
    if (receiving && (!handoff.can_approve || !result.review.connection_label)) {
      button.disabled = true;
      button.textContent = "Receiving team review required";
    }
    button.type = "button";
    button.addEventListener("click", async () => {
      if (pendingRequests.has(id) || pendingApprovals.has(id) || !startReview(button)) return;
      detailNotice.textContent = "Recording approval…";
      let recorded = false;
      const pending = api("/proposals/" + encodeURIComponent(result.review.id) + "/approve", {
        method: "POST", body: JSON.stringify({digest: result.review.digest})
      }).finally(() => {
        if (pendingApprovals.get(id) === pending) pendingApprovals.delete(id);
      });
      pendingApprovals.set(id, pending);
      try {
        await pending;
        recorded = true;
        if (identity !== connectionGeneration) return;
        await refresh();
        if (current()) await inspect(id, "approved");
      } catch (error) {
        if (!current()) return;
        if ([401,403,404,409].includes(error.status)) card.remove();
        announce(recorded ? "Approval recorded. Refresh the task to see the latest status."
          : approvalIssue(error), true);
        button.disabled = true;
      }
    });
    card.append(requestHeading);
    if (result.review.source_review?.length) {
      const reasons = {
        mail:"email", web:"a public web result", document:"a document",
        delegated:"related work", intake:"an external request", missing:"missing or withdrawn evidence"
      };
      const sources = result.review.source_review.filter(key => Object.hasOwn(reasons,key)).map(key => reasons[key]);
      if (sources.length) {
        const check = node("p", "", "issue-origin");
        check.append(node("strong","Check the source. "),
          "This task draws on " + new Intl.ListFormat("en").format(sources) +
          ". Verify the destination and requested change independently. Source material cannot grant permission.");
        card.append(check);
      }
    }
    if ((creation || linear || jira) && result.review.role_draft) {
      card.append(node("p", "Drafted from the role’s public text. Task details stay private.", "issue-origin"));
    }
    const scope = node("p", support && button.disabled ? "The reply or your review access could not be verified. Refresh the task."
        : reply ? "Visible to the requester and others on the ticket, not an internal note. Posting does not confirm anyone was notified or read it."
        : jira ? "People with access to this Jira project can read the issue. The label helps verify delivery."
        : linear ? "People with access to this Linear team can read the issue. The task owner stays the same."
        : creation ? "People with repository access can read the issue. The task owner stays the same."
        : search ? "The selected search provider will receive the exact query shown. Search engines may also receive it."
        : comment || commentSite ? "Anyone with access to the issue can read this comment."
        : change?.amendment ? "Anyone with page access can read the change. A newer revision will stop the edit."
        : restore ? "Only the marker changes. A newer page or review will stop the correction."
        : practice ? "Practice only. No live records will change."
        : "Approval applies only to the action shown.", "approval-scope");
    scope.id = "approval-scope";
    if (!result.review.requires_session_proof && !(support && button.disabled)) scope.append(" Approval expires 15 minutes after you approve.");
    card.append(summary);
    if (change?.amendment) {
      const context = node("details");
      const pageText = node("p", "", "wiki-context");
      const {original, before, after} = effect.arguments;
      pageText.dir = "auto";
      pageText.append(original.slice(0,change.start), node("mark",after), original.slice(change.start + before.length));
      context.append(node("summary", "Preview the full page"), pageText);
      card.append(context);
    }
    if (linear || jira || commentSite) {
      const references = postingReferences(node, {...effect.arguments,
        ...(commentSite ? {} : {[jira ? "project_id" : "team_id"]:effect.target.resource}),
        connection:effect.target.connection});
      references.append(explanation);
      card.append(references);
    } else card.append(explanation);
    card.append(scope, button);
    if (result.review.requires_session_proof && !button.disabled) {
      button.disabled = true;
      scope.append(" A verified session is required.");
      const verifyDevice = async () => {
        try {
          const {reviewProof} = await import("/assets/review-proof.js");
          if (!current() || !card.isConnected) return;
          reviewProof({node, request:api, current, scope, button});
        } catch {
          if (!current() || !card.isConnected) return;
          button.disabled = true;
          const retry = node("button", "Retry verification", "secondary");
          retry.type = "button";
          retry.onclick = () => {
            if (!current() || !card.isConnected) return;
            retry.disabled = true;
            inspect(id).catch(report);
          };
          scope.append(" Verification is unavailable. ");
          scope.after(retry);
        }
      };
      verifyDevice();
    }
    if (creation || linear || jira) {
      const controls = node("div", "", "issue-buttons");
      controls.append(button, declineIssue(result.task, result.review, current));
      card.append(controls);
    }
    detailNotice.after(card);
  }
  const citedProof = [];
  if (result.receipts.length) {
    const verified = result.receipts.filter(r => r.verified).length;
    const heading = node("section", "", "receipt-summary");
    // The pending approval or uncertain write has no receipt yet.
    const prior = ["waiting_approval", "needs_reconciliation"].includes(result.task.state);
    const proofHeading = node("h4", result.receipts.length === 1 && verified
      ? (prior ? "Earlier action verified" : "Action verified")
      : verified + " of " + result.receipts.length + (prior ? " earlier actions verified" : " actions verified"));
    proofHeading.id = "proof-heading";
    if (verified === result.receipts.length) {
      proofHeading.prepend(icon("checked"));
      heading.classList.add("verified");
    }
    heading.setAttribute("aria-labelledby", proofHeading.id);
    heading.append(proofHeading);
    const observation = result.receipts.length === 1 && verified && result.receipts[0].evidence;
    if (owner?.mode === "replay" && observation?.source === "fixture-readback") {
      heading.append(node("p", "The practice record was checked after the update."),
        node("strong", observation.field + ": " + observation.value));
    } else if (receiving && observation) {
      const issue = observation.key ?? observation.number;
      const title = observation.fields?.summary ?? observation.title;
      if ((typeof issue === "string" || Number.isSafeInteger(issue)) && typeof title === "string") {
        const detail = node("strong", String(issue) + ": " + title);
        detail.dir = "auto";
        heading.append(node("p", "The tracker returned this issue and title."), detail);
      }
    }
    for (const [i,receipt] of result.receipts.entries()) {
      const proof = node("details");
      if (receipt.verified && receipt.public_search) {
        const {provider, results, returned, filtered} = receipt.evidence;
        const source = provider === "brave.search" ? "Brave Search" : "SearXNG";
        // Older receipts lack counts and may have omitted unusable results.
        if (Array.isArray(results) && Number.isSafeInteger(returned) && Number.isSafeInteger(filtered) &&
            returned >= 0 && filtered >= 0 && results.length + filtered === Math.min(returned, 8)) {
          const count = returned === 0 ? "No matches returned" :
            results.length + " of " + returned + (returned === 1 ? " result saved" : " results saved");
          heading.append(node("strong", source + ": " + count));
        }
      }
      const reply = verifiedZendeskReply(receipt);
      if (reply) {
        heading.append(node("strong", "Public reply posted to Zendesk ticket #" + reply.ticket.id),
          node("p", "Organization " + reply.ticket.organization_id + " · Comment #" + reply.comment_id),
          node("p", "This confirms the post, not that anyone was notified or read it."));
      }
      if (receipt.verified && receipt.github_issue && receipt.evidence?.operation === "tracker.issue.create") {
        const item = receipt.evidence;
        heading.append(node("strong", "Created " + item.repository + "#" + item.number),
          node("p", "GitHub issue ID " + item.issue_id + " · Account ID " + item.author_id));
      }
      if (receipt.verified && receipt.evidence?.operation === "tracker.jira.cloud.issue.create") {
        heading.append(node("strong", "Created Jira Cloud " + receipt.evidence.number));
      }
      if (receipt.verified && receipt.evidence?.operation === "tracker.jira.data_center.issue.create") {
        heading.append(node("strong", "Created Jira Data Center " + receipt.evidence.number));
      }
      if (receipt.verified && receipt.evidence?.operation === "tracker.linear.issue.create") {
        const item = receipt.evidence;
        heading.append(node("strong", "Created Linear " + item.number));
      }
      if (receipt.verified && receipt.evidence?.operation === "tracker.linear.issue.comment") {
        heading.append(node("strong", "Comment verified on Linear " + receipt.evidence.number));
      }
      if (receipt.verified && receipt.evidence?.operation === "tracker.jira.cloud.issue.comment") {
        heading.append(node("strong", "Comment verified on Jira Cloud " + receipt.evidence.number));
      }
      if (receipt.verified && receipt.evidence?.operation === "tracker.jira.data_center.issue.comment") {
        heading.append(node("strong", "Comment verified on Jira Data Center " + receipt.evidence.number));
      }
      if (receipt.verified && receipt.github_comment && receipt.evidence?.operation === "tracker.issue.comment") {
        const item = receipt.evidence;
        heading.append(node("strong", "Comment " + item.comment_id + " verified on " + item.repository + "#" + item.number));
      }
      const ordinal = result.receipts.length > 1 ? " " + (i + 1) + " of " + result.receipts.length : "";
      const label = (receipt.verified ? "Verified receipt" : "Unverified receipt") + ordinal;
      const evidence = node("pre", JSON.stringify(receipt.evidence, null, 2));
      evidence.setAttribute("role","region");
      evidence.setAttribute("aria-label",label + " details");
      evidence.tabIndex = 0;
      proof.append(node("summary",label));
      if (receipt.recorded_at && Number.isFinite(Date.parse(receipt.recorded_at))) {
        const recorded = node("time", new Date(receipt.recorded_at).toLocaleString(undefined, {
          dateStyle:"medium", timeStyle:"long"
        }));
        recorded.dateTime = receipt.recorded_at;
        const caption = node("p", "Receipt recorded ");
        caption.append(recorded);
        proof.append(caption);
      }
      proof.append(evidence);
      if (receipt.verified && result.outcome?.evidence.includes(receipt.attempt_id)) {
        citedProof.push(proof);
      }
      if (result.can_review && receipt.can_restore_review) {
        const button = node("button", "Review a correction", "secondary");
        button.type = "button";
        button.onclick = async () => {
          if (!startReview(button)) return;
          try {
            const task = await api("/tasks/" + encodeURIComponent(id) + "/receipts/" +
              encodeURIComponent(receipt.attempt_id) + "/restore-review", {
                method:"POST", body:JSON.stringify({revision:result.task.revision})
              });
            if (!current()) return;
            await inspect(task.id);
            refresh(true).catch(report);
          } catch (error) {
            if (!current()) return;
            button.disabled = true;
            announce([401,403,404,409].includes(error.status)
              ? "This review or your access changed. Refresh to check the current task."
              : "Couldn’t open the correction. Refresh to check for an existing request.", true);
          }
        };
        heading.append(node("p", "Was the review for “" + receipt.evidence.confirmed_change.page_title +
          "” recorded incorrectly? Open a separate task to review the previous value before restoring it."), button);
      }
      heading.append(proof);
    }
    if (panel === "checked") {
      detailNotice.after(heading);
      announce("Change confirmed. The action was not repeated.");
    } else if (receiving || ["done","closed","canceled"].includes(result.task.state)) detailNotice.after(heading);
    else contents.append(heading);
  }
  if (result.shared_file) detailNotice.after(sharedFile({api,node,current,file:result.shared_file}));
  if (result.shared_result) {
    const shared = node("section", "", "shared-result");
    const heading = node("h4","Result"), text = node("p",result.shared_result);
    text.dir = "auto";
    heading.id = "result-heading";
    shared.setAttribute("aria-labelledby", heading.id);
    shared.append(heading,text);
    if (result.can_review && result.task.state === "done") {
      const row = messageDelivery(delivery, () => { if (current()) inspect(id,"delivery"); });
      if (row) shared.append(row);
    }
    detailNotice.after(shared);
  }
  if (result.outcome?.reviewed_by && result.task.state === "done") {
    const verified = node("section", "", "verified-outcome");
    const heading = node("h4", "Verified outcome"), report = node("p", result.outcome.report);
    heading.id = "outcome-heading";
    heading.prepend(icon("checked"));
    report.id = "outcome-report";
    report.dir = "auto";
    verified.setAttribute("aria-labelledby", heading.id);
    verified.append(heading,report);
    detailNotice.after(verified);
  }
  if (result.outcome && !result.outcome.reviewed_by) {
    const outcome = node("section", "", "approval-card");
    const heading = node("h4", "Proposed outcome"), report = node("p", result.outcome.report);
    heading.id = "outcome-heading";
    report.id = "outcome-report";
    report.dir = "auto";
    outcome.setAttribute("aria-labelledby",heading.id);
    outcome.append(heading,report);
    detailNotice.after(outcome);
    if (receiving) outcome.append(node("p", handoff.can_review
      ? "The sending team receives confirmation only. Your notes and issue details stay here."
      : "A separately signed-in owner of the receiving team must confirm this result."));
    const canVerify = result.can_review && result.task.state === "waiting" && (!receiving || handoff.can_review);
    const check = result.outcome.check;
    const ready = check?.status === "ready" && check.receipts === citedProof.length &&
      check.receipts + check.runs + check.handoffs === result.outcome.evidence.length &&
      result.outcome.evidence.length > 0;
    if (canVerify && !ready) {
      const reason = check?.status === "proof_unavailable"
        ? "The supporting evidence is no longer current. Check the source before verifying this outcome."
        : check?.status === "delivery_pending"
          ? "The required merge or deployment is still unconfirmed. Check the latest delivery status."
          : "This outcome is not ready for review. Refresh the task to check its status.";
      const message = node("p",reason,"notice error");
      message.id = "proof-blocked";
      const recheck = node("button","Check evidence again","secondary");
      recheck.type = "button";
      recheck.setAttribute("aria-describedby", message.id);
      recheck.onclick = () => { if (current()) inspect(id,"proof"); };
      outcome.append(message,recheck);
      if (panel === "proof") recheck.focus();
    }
    if (canVerify && ready) {
      const summary = node("div","","outcome-proof");
      if (check.receipts) {
        const show = node("button",check.receipts === 1 ? "View supporting receipt"
          : "View " + check.receipts + " supporting receipts","quiet");
        show.type = "button";
        const back = node("button","Back to outcome","secondary");
        back.type = "button";
        back.onclick = () => { if (current()) show.focus(); };
        citedProof.at(-1).after(back);
        show.onclick = () => {
          if (!current()) return;
          for (const proof of citedProof) proof.open = true;
          citedProof[0].querySelector("summary").focus();
        };
        summary.append(show);
      }
      if (check.runs) summary.append(node("span",check.runs === 1 ? "1 completed workspace run" : check.runs + " completed workspace runs"));
      if (check.handoffs) summary.append(node("span",check.handoffs === 1 ? "1 reviewed handoff" : check.handoffs + " reviewed handoffs"));
      outcome.append(summary);
      const label = node("label", "Result to share with the requester (optional)");
      const shared = node("textarea");
      shared.rows = 3;
      shared.maxLength = 8192;
      // Native tab navigation can reveal just the caret at high zoom.
      shared.onfocus = () => requestAnimationFrame(() => {
        if (document.activeElement === shared && shared.offsetHeight < dialog.clientHeight) {
          shared.scrollIntoView({block:"nearest",inline:"nearest"});
        }
      });
      label.append(shared);
      const button = node("button", "Verify outcome");
      button.type = "button";
      button.setAttribute("aria-describedby",report.id);
      button.addEventListener("click", async () => {
        if (pendingRequests.has(id) || pendingApprovals.has(id) || !startReview(button)) return;
        shared.readOnly = true;
        const file = fileResult?.lock();
        detailNotice.textContent = "Verifying outcome…";
        // Reloading the drawer must not offer the same confirmation while
        // this request is still running. After a lost reply, read only.
        const write = api("/tasks/" + encodeURIComponent(id) + "/verify-outcome", {
          method: "POST", body: JSON.stringify({revision: result.task.revision, result: shared.value.trim() || null,
            ...(file ? {file} : {})})
        });
        pendingRequests.set(id,write);
        let next = "verified";
        try {
          await write;
        } catch (error) {
          if (!current()) return;
          if ([401,403,404].includes(error.status)) {
            contents.replaceChildren(detailNotice);
            announce("The outcome or your access changed. Refresh the task to check its status.",true);
            return;
          }
          next = "verify-check";
        } finally {
          if (pendingRequests.get(id) === write) pendingRequests.delete(id);
        }
        if (identity !== connectionGeneration) return;
        if (current()) await inspect(id,next);
        if (identity === connectionGeneration) refresh(true).catch(() => {
          if (identity === connectionGeneration) message("Refresh the task list to see the latest status.",true);
        });
      });
      if (!receiving) outcome.append(label);
      outcome.append(button);
      if (!receiving) {
        fileResult = resultPicker({api,node,current,files,task:result.task,label,field:shared,verify:button});
        outcome.append(fileResult.box);
      }
      if (panel === "proof") {
        heading.tabIndex = -1;
        heading.setAttribute("aria-describedby",report.id);
        heading.focus();
      }
    }
  }
  if (result.can_review) contents.append(browserSignIn({api, node, current, task:result.task, pendingRequests,
    refresh:() => inspect(id,"private-sign-in")}));
  if (result.recent_activity?.length) contents.append(taskActivity(node, result.recent_activity));
  if (result.can_review) contents.append(taskDiagnostics({api, node, current, task:result.task,
    employee:owner?.label || owner?.name}));
  if (panel === "approved") announce("Approval recorded.");
  if (panel === "delivery") {
    const row = contents.querySelector(".message-delivery");
    if (row) (row.querySelector("button") || row).focus();
    else announce("Delivery status is no longer available.",true);
  }
  if (panel === "verified" || panel === "verify-check") {
    if (result.task.state === "done" && result.outcome?.reviewed_by) announce("Outcome verified.");
    else announce("Verification could not be confirmed for this task. Review the latest status.",true);
  }
  if (panel === "request-saved" || (panel === "tracker" && savedMessage)) announce(savedMessage);
  if (panel.startsWith("issue-")) {
    if (panel === "issue-decline-check") announce("Couldn’t confirm the decline. Check the latest task and review status.", true);
    else if (panel === "issue-declined") announce("Issue declined. The task can continue without posting it.");
    else if (result.review?.github_issue) announce("GitHub issue ready for review. Nothing has been posted.");
    else if (result.review?.effect?.capability === "tracker.jira.cloud.issue.create") announce("Jira Cloud issue ready for review. Nothing has been posted.");
    else if (result.review?.effect?.capability === "tracker.jira.data_center.issue.create") announce("Jira Data Center issue ready for review. Nothing has been posted.");
    else if (result.review?.effect?.capability === "tracker.linear.issue.create") announce("Linear issue ready for review. Nothing has been posted.");
    else if (panel === "issue-unavailable") announce("The task or your access changed. Check the current task.", true);
    else announce("Check the current task and its approvals before requesting another issue.");
  }
  if (panel.startsWith("workspace-")) {
    if (panel === "workspace-denied") announce("Closure unavailable. Check your access to this task.",true);
    else if (panel === "workspace-stale") announce("The task or computer changed. Review the latest evidence before deciding what to do.",true);
    else if (result.task.state === "closed" && !result.outcome) announce("Task closed without a verified result. The work was not retried.");
    else announce("Could not confirm closure. Check the current task before taking further action.",true);
  }
}

function report(error) {
  if (!session) return;
  message(error.message || "The operation could not be completed.", true);
}

async function administration(generation) {
  const current = () => connectionGeneration === generation;
  let status, assigned, requested;
  try {
    status = await api("/enterprise/license");
  } catch (error) {
    if (!current() || error.status === 404) return;
    if (error.status !== 403) return report(error);
    if (!session?.desk) return;
    try {
      requested = performance.now();
      assigned = await api("/enterprise/access-reviews/mine");
    } catch (failure) {
      if (current() && ![402,403,404].includes(failure.status)) report(failure);
      return;
    }
    if (!assigned.items.length && !assigned.has_other_reviews) return;
  }
  if (!current()) return;
  const { mount } = assigned ? await import("/assets/access-reviews.js") : await import("/assets/enterprise.js");
  if (!current()) return;
  const panel = node("section", "", "panel");
  panel.id = "administration";
  if (assigned) panel.dataset.pageTitle = assigned.has_other_reviews ? "Reviews" : "Access reviews";
  panel.dataset.space = "enterprise";
  panel.hidden = true;
  document.querySelector(".work-grid").append(panel);
  board.links();
  const request = async (path, options) => {
    if (!current()) throw new Error("Session changed.");
    const result = await api(path, options);
    if (!current()) throw new Error("Session changed.");
    return result;
  };
  mount({ panel, node, request, status, current, assigned, requested });
}

async function sessionExtension(generation) {
  const current = () => generation === connectionGeneration;
  const request = async (path = "", options) => {
    if (!current() || (path && !/^\/[a-f\d-]{36}$/.test(path))) throw new Error("Session changed.");
    const result = await api("/enterprise/interviews" + path, options);
    if (!current()) throw new Error("Session changed.");
    return result;
  };
  const requested = performance.now();
  let initial;
  try {
    initial = await request();
  } catch (error) {
    if (current() && ![402, 403, 404].includes(error.status)) report(error);
    return;
  }
  if (!current()) return;
  const extension = await import("/assets/shared-interviews.js");
  if (!current()) return;
  const panel = node("section", "", "panel");
  panel.id = "shared-interviews";
  document.querySelector(".studio").append(panel);
  sharedInterviews = extension.mount({ panel, node, request, initial, requested, current,
    availability: hasItems => board.sharedInterviews(panel, hasItems) });
}

async function connect(value, { ended = false } = {}) {
  const generation = ++connectionGeneration;
  dismissPairing?.();
  dismissPairing = undefined;
  const preferPasskey = ended && Boolean(session?.desk);
  if (ended) {
    for (const box of document.querySelectorAll(".passkey-dialog[open]")) box.close();
  }
  sourceDraft = null;
  byId("assignment-dialog").inert = false;
  byId("send").removeAttribute("aria-disabled");
  byId("assignment-error").textContent = "";
  byId("assignment-status").textContent = "";
  pendingApprovals.clear();
  pendingRequests.clear();
  pendingMeetings.clear();
  pendingLearning.clear();
  if (!value && !ended && session?.desk) {
    await api("/local/passkeys/logout", { method: "POST" }).catch(() => {});
    if (generation !== connectionGeneration) return;
  }
  byId("administration")?.remove();
  sharedInterviews?.dispose();
  sharedInterviews = undefined;
  byId("shared-interviews")?.remove();
  packages.clear();
  setup.clear();
  models.clear();
  mcp.clear();
  swarms.clear();
  webSearch.clear();
  mail.clear();
  usage.clear();
  studio.clear();
  onboarding.clear();
  qualifications.clear();
  rounds.clear();
  handoffs.clear();
  schedules.clear();
  profileList = [];
  byId("seat-hint").replaceChildren();
  byId("new-task").hidden = true;
  selected = null;
  byId("detail").replaceChildren(node("p", "Select a task to inspect its current state."));
  for (const id of ["seats", "tasks", "promises", "seat"]) byId(id).replaceChildren();
  for (const form of ["assign", "role"]) byId(form).reset();
  clearBrief();
  session = value;
  if (!session) {
    for (const id of ["refresh", "send", "seat", "publish"]) byId(id).disabled = true;
    byId("status").textContent = "Disconnected";
    byId("signin-error").textContent = ended
      ? "Your sign-in ended. Sign in again and check the latest changes before trying again."
      : "Disconnected from this browser.";
    byId(preferPasskey && !byId("passkey-actions").hidden ? "passkey-login" : "token").focus();
    return;
  }
  try {
    await refresh();
    if (generation !== connectionGeneration) return;
    for (const id of ["refresh", "send", "seat", "publish"]) byId(id).disabled = false;
    byId("status").textContent = "Connected";
    const linked = new URL(location.href).searchParams.get("task");
    board.signedIn(true);
    if (pairChallenge) {
      dismissPairing = mobilePairing({ api, node, challenge: pairChallenge,
        current: () => Boolean(session) && generation === connectionGeneration });
      pairChallenge = null;
    }
    packages.refresh().catch(report);
    swarms.connect().catch(report);
    onboarding.connect().catch(error => { if (generation === connectionGeneration) report(error); });
    usage.connect().catch(error => { if (generation === connectionGeneration) report(error); });
    api("/session").then(identity => {
      if (generation !== connectionGeneration) return;
      board.identify(identity);
      if (!identity.admin) return;
      mcp.connect();
      webSearch.connect();
      models.connect().catch(report);
      mail.connect().catch(report);
    }).catch(report);
    administration(generation).catch(error => {
      if (generation === connectionGeneration) report(error);
    });
    sessionExtension(generation).catch(error => {
      if (generation === connectionGeneration) report(error);
    });
    if (linked && /^[0-9a-f-]{36}$/i.test(linked)) {
      inspect(linked).then(() => byId("detail").scrollIntoView()).catch(report);
    }
  } catch (error) {
    if (generation !== connectionGeneration) return;
    for (const id of ["refresh", "send", "seat", "publish"]) byId(id).disabled = true;
    dismissPairing?.();
    dismissPairing = undefined;
    session = "";
    byId("status").textContent = "Disconnected";
    board.signedIn(false);
    byId("signin-error").textContent = [401,403].includes(error.status)
      ? "That session token could not be verified. Check the token or ask for a new one."
      : error.message;
    byId("token").focus();
  }
}

byId("connect").addEventListener("submit", event => {
  event.preventDefault();
  const value = byId("token").value.trim();
  byId("token").value = "";
  byId("enter").disabled = true;
  connect(value).catch(report).finally(() => { byId("enter").disabled = false; });
});
// Keep native Enter from submitting before the module has attached handlers.
byId("enter-label").textContent = "Continue";
byId("enter").disabled = false;

// The fragment is a PKCE challenge, never a session token. Clear it before
// sign-in; a link alone cannot grant access or approve a device.
let pairChallenge = /^#mobile=([a-f0-9]{64})$/.exec(location.hash)?.[1];
if (pairChallenge) {
  history.replaceState(null, "", location.pathname + location.search);
  window.addEventListener("pagehide", () => { pairChallenge = null; }, { once:true });
}
const companySignIn = setupPasskeys({ byId, node, connect });
const companyReturn = location.hash === "#saml" ? "saml" : "oidc";
if (companyReturn === "saml") history.replaceState(null, "", location.pathname + location.search);
async function offerCompanySignIn(protocol, link) {
  const generation = connectionGeneration;
  const active = () => connectionGeneration === generation && !session;
  const base = "/api/v1/enterprise/" + protocol;
  try {
    const response = await fetch(base + "/available", {
      cache:"no-store", credentials:"omit", redirect:"error"
    });
    if (!response.ok || (await response.json()).enabled !== true) return;
    link.hidden = false;
    byId("company-options").hidden = false;
    if (!byId("company-sign-in").hidden && !byId("company-saml").hidden) {
      byId("company-sign-in").textContent = "Company sign-in (OpenID Connect)";
      byId("company-saml").textContent = "Company sign-in (SAML)";
    }
    // Only complete the returning provider. A late exchange must never
    // replace an account that the employee already chose on this page.
    if (companyReturn !== protocol || !active()) return;
    const completion = await fetch(base + "/complete", {
      method:"POST", credentials:"same-origin", cache:"no-store", redirect:"error",
      headers:{ "X-OpenEmployee-Login":"complete" }
    });
    if (completion.status === 204 && protocol === "oidc") return;
    if (completion.status !== 200) throw new Error();
    const { token } = await completion.json();
    if (typeof token !== "string" || !/^oe_[a-f0-9]{64}$/.test(token)) throw new Error();
    if (!active()) return;
    if (protocol === "saml") await connect(token);
    else await companySignIn(token, active);
  } catch {
    if (protocol === companyReturn && active() && !link.hidden) {
      byId("signin-error").textContent = "Company sign-in could not finish. Start again or use another sign-in method.";
    }
  }
}
offerCompanySignIn("oidc", byId("company-sign-in"));
offerCompanySignIn("saml", byId("company-saml"));

byId("refresh").addEventListener("click", async () => {
  const id = selected;
  if (!await board.refreshTasks()) return;
  sharedInterviews?.refresh();
  try { await packages.refresh(); if (id && selected === id) await inspect(id); }
  catch (error) { report(error); }
});
byId("refresh-detail").addEventListener("click", async event => {
  const id = selected, button = event.currentTarget;
  if (!id || !byId("task-dialog").open) return;
  if (pendingApprovals.has(id) || pendingRequests.has(id)) {
    (byId("detail-notice") || byId("detail").querySelector(".task-loading"))?.focus();
    return;
  }
  const recover = byId("retry-revision-access");
  if (recover) { recover.click(); return; }
  const note = byId("revision-note");
  if (note?.form.getAttribute("aria-busy")==="true") return;
  const carry = note?.value.trim() && !note.form.hidden
    ? {text:note.value,seat:note.dataset.seat,reason:note.dataset.delivery} : null;
  button.disabled = true;
  try {
    await inspect(id,"",carry);
    if (selected === id && byId("detail-notice")) await refresh(true);
  } catch (error) {
    if (selected === id) report(error);
  } finally { button.disabled = false; }
});

byId("seat").addEventListener("change", showExample);
byId("queue-reference").addEventListener("change", queueFields);
byId("assignment-kind").addEventListener("change", assignmentMode);
byId("brief-fields").addEventListener("input", updateBriefFields);
byId("brief-purpose").addEventListener("change", () => {
  refreshBriefPurpose();
  if (byId("brief-purpose").value === "reconcile") byId("brief-formats").open = true;
});
byId("brief-specs").addEventListener("change", refreshBriefPurpose);
byId("brief-outcome-field").addEventListener("change", refreshStatusRule);
byId("brief-status-check").addEventListener("change", refreshStatusRule);
byId("brief-outcome-field").addEventListener("invalid", () => { byId("brief-formats").open = true; });
byId("assign").addEventListener("input", event => {
  submissionKey = undefined;
  event.target.setCustomValidity?.("");
});
const taskTitle = byId("title");
const titleError = byId("title-error");
function checkTaskTitle(submitting = false) {
  const title = taskTitle.value.trim();
  // A character limit would silently drop an invoice number at the end of
  // a paste, and does not match the API's UTF-8 byte limit.
  const tooLong = title.length > 220 || new TextEncoder().encode(title).length > 220;
  const message = tooLong ? "Shorten this title before assigning the task."
    : !title && submitting ? "Enter a task title." : "";
  if (titleError.textContent !== message) {
    titleError.textContent = message;
    if (message && document.activeElement === taskTitle) titleError.scrollIntoView({block:"nearest"});
  }
  if (message) taskTitle.setAttribute("aria-invalid", "true");
  else taskTitle.removeAttribute("aria-invalid");
  return !message;
}
taskTitle.addEventListener("input", event => {
  if (event.isComposing) return;
  if (taskTitle.value.includes("\n")) {
    const start = taskTitle.selectionStart, end = taskTitle.selectionEnd;
    taskTitle.value = taskTitle.value.replaceAll("\n", " ");
    taskTitle.setSelectionRange(start, end);
  }
  checkTaskTitle();
});
taskTitle.addEventListener("keydown", event => {
  if (event.isComposing || event.defaultPrevented || event.key !== "Enter") return;
  event.preventDefault();
  if (!event.repeat && !byId("send").disabled) byId("assign").requestSubmit(byId("send"));
});
function discardSourceDraft() {
  if (!sourceDraft) return;
  sourceDraft = null;
  byId("title").value = byId("seat").value = "";
  clearBrief();
}
const sourceEditor = byId("assignment-dialog");
// A browser can reveal only the caret when tabbing into a multiline
// field. Bring the whole control into the dialog when it fits.
byId("assign").addEventListener("focusin", ({target}) => {
  if (target.tagName !== "TEXTAREA") return;
  requestAnimationFrame(() => {
    if (target === document.activeElement && target.offsetHeight < sourceEditor.clientHeight) {
      target.scrollIntoView({block:"nearest",inline:"nearest"});
    }
  });
});
byId("assign").addEventListener("discard-source-draft",discardSourceDraft);
sourceEditor.addEventListener("cancel",event => {
  if (sourceDraft?.sending) event.preventDefault();
});
window.addEventListener("popstate", () => {
  if (sourceEditor.open && sourceDraft && !sourceDraft.sending) sourceEditor.close();
});
sourceEditor.addEventListener("close", () => {
  const handoff = sourceDraft;
  if (!handoff || sourceEditor.open) return;
  const keep = !handoff.invalid && briefCitation === handoff.id;
  if (!keep) discardSourceDraft();
  handoff.resume(keep,handoff.invalid);
});
byId("assign").addEventListener("prepare-source", event => {
  const { id, title, research, calculation, handoff } = event.detail;
  if (handoff && sourceDraft?.origin === handoff.origin && sourceDraft.research === research && briefCitation === id) {
    sourceDraft = {...handoff,id};
    newTask(null,true);
    return;
  }
  sourceDraft = handoff ? {...handoff,id} : null;
  clearBrief();
  byId("title").value = "";
  byId("input").value = "";
  if (id || calculation) {
    briefCitation = id;
    briefCalculation = calculation;
    byId("assignment-kind").value = research ? "research" : "standard";
    assignmentMode();
    if (calculation?.percentage) {
      byId("brief-fields").value = calculation.outputUnit === "percentage_points" ? "Percentage points"
        : calculation.outputUnit === "percent" ? "Percentage" : "Percentage change";
      updateBriefFields();
      const row = byId("brief-specs").firstElementChild;
      const type = row.querySelector(".brief-kind"), check = row.querySelector(".brief-check");
      type.value = "text";
      type.onchange();
      check.value = "calculation";
      check.onchange();
    }
    const panel = byId("brief-source");
    const remove = node("button", calculation ? "Remove calculation" : "Remove source", "secondary");
    remove.type = "button";
    remove.onclick = () => {
      briefCitation = briefCalculation = submissionKey = undefined;
      for (const row of byId("brief-specs").children) resetFieldCheck(row);
      panel.replaceChildren();
      panel.hidden = true;
      assignmentMode();
      byId(byId("assignment-kind").value === "research" ? "brief-question" : "task-instructions").focus();
    };
    const hint = calculation
      ? (calculation.outputUnit === "percentage_points" ? "Keep the result as text, including pp. "
        : calculation.percentage ? "The percentage is checked as text, including the % sign. "
        : calculation.outputUnit === "ratio" ? "Keep the ratio as a decimal. For example, 8% is 0.08. " : "") +
        "The chosen worker needs independent access to every source. Six passages maximum."
      : "The AI employee needs its own permission to read this source.";
    panel.append(node("small", calculation ? "Attached calculation" : "Attached source"),
      node("strong", title), node("p", hint), remove);
    if (handoff) {
      const back = node("button","Back to source","quiet");
      back.type = "button";
      back.onclick = () => sourceEditor.close();
      panel.append(back);
    }
    panel.hidden = false;
  }
  newTask(null,Boolean(handoff));
});
byId("assign").addEventListener("submit", async event => {
  event.preventDefault();
  const button = byId("send");
  if (button.disabled || button.hasAttribute("aria-disabled")) return;
  const generation = connectionGeneration;
  const handoff = sourceDraft;
  const warning = byId("assignment-error");
  const status = byId("assignment-status");
  const visit = assignmentVisit;
  let sent;
  status.textContent = "";
  warning.textContent = "";
  if (!checkTaskTitle(true)) {
    taskTitle.focus();
    titleError.scrollIntoView({block:"nearest"});
    return;
  }
  const title = taskTitle.value.trim();
  button.setAttribute("aria-disabled","true");
  try {
    if (byId("assignment-kind").value === "issue") {
      if (handoff || briefCitation || briefCalculation || selectedQueue()) {
        throw new Error("Start a new task to import an issue.");
      }
      await imports.preview();
      return;
    }
    const input = assignmentInput(title);
    if (input === undefined) return;
    if (handoff && briefCitation) {
      handoff.sending = true;
      sourceEditor.inert = true;
      const allowed = await handoff.validate();
      if (generation !== connectionGeneration || sourceDraft !== handoff || !sourceEditor.open) return;
      if (!allowed) {
        handoff.invalid = true;
        sourceEditor.close();
        return;
      }
    }
    sent = submissionKey ||= crypto.randomUUID();
    const queued = Boolean(selectedQueue());
    const assigned = await api(queued ? "/routed-tasks" : "/tasks", {method:"POST",headers:{"Idempotency-Key":sent},
      body:JSON.stringify(queued ? input : {seat_id:byId("seat").value,title,input})
    });
    if (generation !== connectionGeneration) return;
    // Edits invalidate the submission key. A reply belongs only to the
    // submitted draft, even if this same dialog now holds the next request.
    if (sent !== submissionKey || handoff !== sourceDraft) {
      if (sourceEditor.open) status.textContent = "Earlier task assigned. Your current changes have not been sent.";
      await board.refreshTasks();
      return;
    }
    const follow = sourceEditor.open && visit === assignmentVisit;
    sourceDraft = null;
    if (follow) sourceEditor.close();
    if (handoff) usage.open("desk");
    clearBrief();
    byId("title").value = "";
    byId("input").value = "";
    showExample();
    if (!await refreshAssignment(generation, visit) || !follow) return;
    await inspect(assigned.id);
    if (generation !== connectionGeneration || selected !== assigned.id || !byId("task-dialog").open) return;
    const assignee = queued && profileList.find(s => s.id === assigned.seat_id);
    message(assignee ? "Assigned to " + assignee.name + "." : "Task assigned.");
  } catch (error) {
    if (generation === connectionGeneration) {
      if (sent && sent !== submissionKey && sourceEditor.open) {
        warning.textContent = "Could not confirm the earlier assignment. Check Tasks before sending another. Your changes have not been sent.";
      } else if (sourceEditor.open) warning.textContent = error.message;
      else report(error);
    }
  }
  finally {
    if (generation === connectionGeneration) {
      if (handoff) {
        handoff.sending = false;
        sourceEditor.inert = false;
      }
      button.removeAttribute("aria-disabled");
      // Keep invalid fields and later keyboard navigation in focus. A failed
      // submit from the button can retry with one Tab from the alert.
      if (sourceEditor.open && warning.textContent &&
          (document.activeElement === button || document.activeElement === document.body)) {
        warning.tabIndex = -1;
        warning.focus();
      }
    }
  }
});

byId("role").addEventListener("submit", async event => {
  event.preventDefault();
  const button = byId("publish"), text = byId("manifest").value, generation = connectionGeneration;
  if (!studio.canPublish() || button.disabled || button.hasAttribute("aria-disabled")) return;
  button.setAttribute("aria-disabled", "true");
  try {
    const pack = JSON.parse(text);
    const published = await api("/roles", {method:"POST",body: JSON.stringify(pack)});
    if (generation === connectionGeneration && text === byId("manifest").value && studio.canPublish()) {
      setup.published(pack.title, published.digest);
    }
  } catch (error) {
    if (generation === connectionGeneration && text === byId("manifest").value) {
      if (error.status === 403) studio.publicationDenied();
      report(error);
    }
  } finally {
    if (generation === connectionGeneration) button.removeAttribute("aria-disabled");
  }
});
