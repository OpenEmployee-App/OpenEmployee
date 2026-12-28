const mergeRules = {
  human: "A human merges externally",
  approval: "Review the exact merge",
  granted: "Use existing merge grants"
};
const agentNames = { native: "Native shell", codex: "Codex", claude_code: "Claude Code", custom: "Custom adapter" };
const states = {
  inactive: "Assignment inactive. Check the worker, role and approving administrator.",
  read_denied: "Read access unavailable. Check the connection and change grant.",
  awaiting_read: "Waiting for the worker to read this change.",
  superseded: "Later work invalidated this read. A new provider read is required.",
  expired: "The five-minute evidence window ended. A new provider read is required.",
  invalid_read: "The provider returned an incomplete or invalid change record.",
  target_mismatch: "The record does not match this assignment or contains invalid Git object IDs.",
  blocked: "Delivery checks outstanding",
  verified: "Delivery checks passed"
};
const reasons = {
  ci_head: "CI tested a different commit or tree.",
  ci_configuration: "CI used a different configuration.",
  ci_run: "A passing, identifiable CI run is missing.",
  review_head: "Reviews refer to another commit.",
  approvals: "More approvals are required.",
  review_decision: "GitHub has not confirmed approval, or a reviewer has requested changes.",
  required_checks: "Check each required job and status below.",
  unbound_checks: "GitHub requires additional checks. Ask an administrator to verify their sources and add them to the rules.",
  closed_unmerged: "The pull request was closed without merging.",
  gitlab_closed: "The merge request was closed without merging.",
  gitlab_review: "GitLab approval rules or the current reviewer list are not satisfied.",
  unbound_jobs: "The GitLab pipeline contains additional jobs or external statuses. Check its configuration.",
  provider_mismatch: "The provider does not match these delivery rules.",
  open_threads: "Resolve the remaining review threads.",
  merge_pending: "The change is still open.",
  merge_mismatch: "The target branch does not confirm this merge.",
  deployment_pending: "The assigned deployment is missing.",
  deployment_mismatch: "The deployment has a different revision or environment.",
  deployment_unhealthy: "The deployment is unhealthy."
};
const identifier = { pattern: "[A-Za-z0-9][A-Za-z0-9._\\-]{0,95}", maxLength: 96, title: "Start with a letter or number. Use letters, numbers, periods, underscores and hyphens." };
const sha256 = { pattern: "(?!0{64}$)[a-f0-9]{64}", maxLength: 64, title: "Enter a lowercase, 64-digit SHA-256 hash." };
const commit = { pattern: "(?!0+$)[a-f0-9]{40}([a-f0-9]{24})?", maxLength: 64, title: "Enter the full lowercase Git commit ID (40 or 64 hex digits)." };

// This panel reads a snapshot. Only the broker can authorize a write.
export function engineeringDesk({ api, node, task, current, reload }) {
  const panel = node("details", "", "engineering"), content = node("div");
  const status = node("p", "", "engineering-status");
  const path = "/tasks/" + task.id;
  let generation = 0, saving = false, expiry;
  const active = () => panel.open && panel.isConnected && current();
  panel.append(node("summary", "Engineering & delivery"), status, content);
  status.setAttribute("role", "status");
  status.tabIndex = -1;

  function button(label, click) {
    const control = node("button", label, "secondary");
    control.type = "button";
    control.onclick = click;
    return control;
  }

  function facts(parent, rows) {
    const list = node("dl");
    for (const [name, value] of rows) {
      if (value != null) list.append(node("dt", name), node("dd", String(value)));
    }
    parent.append(list);
  }

  function group(parent, title) {
    const box = node("details");
    box.append(node("summary", title));
    parent.append(box);
    return box;
  }

  function field(form, title, value, options = {}, choices) {
    const label = node("label", title);
    const input = node(choices ? "select" : "input");
    input.required = true;
    if (choices) {
      for (const [key, text] of Object.entries(choices)) input.append(new Option(text, key));
    } else {
      input.spellcheck = false;
      input.autocomplete = "off";
      input.autocapitalize = "off";
    }
    Object.assign(input, options);
    input.value = value ?? "";
    label.append(input);
    form.append(label);
    return input;
  }

  function submit(form, title, action) {
    const send = node("button", title);
    send.type = "submit";
    form.onsubmit = event => { event.preventDefault(); action(); };
    form.append(send);
  }

  function optional(input, show) {
    input.disabled = input.parentElement.hidden = !show;
  }

  function notice(text, error = false) {
    status.textContent = text;
    status.classList.toggle("error", error);
  }

  async function save(url, payload, confirmation) {
    if (!active() || saving || (confirmation && !window.confirm(confirmation))) return;
    saving = true;
    content.inert = true;
    notice("Saving...");
    let saved = false;
    try {
      await api(path + url, payload ? { method: "POST", body: JSON.stringify(payload) } : { method: "DELETE" });
      saved = true;
      if (active()) await reload();
    } catch (error) {
      if (!active()) return;
      if (saved || [401,403,404,409].includes(error.status)) {
        content.replaceChildren(button("Refresh task", refresh));
      }
      notice(saved ? "Saved. Refresh the task to see the change." : error.message, true);
      status.focus();
    } finally {
      saving = false;
      content.inert = false;
    }
  }

  async function refresh() {
    if (!active() || saving) return;
    try { await reload(); }
    catch (error) {
      if (!active()) return;
      content.replaceChildren();
      notice(error.message, true);
    }
  }

  function projectEditor(view) {
    const form = node("form");
    const box = group(content, "Assign a project");
    box.append(node("p", "Stage a credential-free Git bundle on the worker's private disk first. The first command verifies its digest."), form);
    const branch = field(form, "Working branch", "", { maxLength: 160, placeholder: "worker/export-rounding" });
    const bundle = field(form, "Bundle SHA-256", "", sha256);
    const base = field(form, "Base commit ID", "", commit);
    const agent = field(form, "Local coding agent", "native", {}, agentNames);
    const adapter = field(form, "Adapter name", "", identifier);
    agent.onchange = () => optional(adapter, agent.value === "custom");
    agent.onchange();
    const budget = field(form, "Command limit (1 to 128)", 12, { type: "number", min: 1, max: 128 });
    form.append(node("p", "Native commands use the guest shell. Other agents require an approved adapter installed in the guest."));
    submit(form, "Assign project", () => {
      const selection = { kind: agent.value };
      if (!adapter.disabled) selection.adapter = adapter.value;
      save("/development", { revision: view.revision, bundle_sha256: bundle.value,
        base_commit: base.value, branch: branch.value, agent: selection, max_commands: budget.valueAsNumber });
    });
  }

  function hosts(view) {
    const box = group(content, "Seat-wide code access");
    box.append(node("p", "A grant permits code jobs on this host for all eligible tasks assigned to " + view.name + "."));
    if (!view.hosts.length) {
      box.append(node("p", "Register a Linux libvirt host before granting code access."));
      return;
    }
    const control = (host, enabled) => {
      const prompt = enabled
        ? "Grant " + view.name + " code access to " + host + " for every eligible task on this seat?"
        : "Remove " + view.name + "'s code access to " + host + "? This revokes every active project on that host for this seat.";
      return save("/engineering/code-grant", {
        revision: view.revision, seat_id: view.seat_id, policy_revision: view.policy_revision, grant: { host, enabled }
      }, prompt);
    };
    for (const host of view.hosts.filter(h => h.granted)) {
      const row = node("div", "", "host");
      row.append(node("strong", host.name), node("p", host.compatible
        ? "Warm window: " + host.warm_seconds + " seconds." : "This worker's disk is elsewhere or retired."),
        button("Remove access to " + host.name, () => control(host.name, false)));
      box.append(row);
    }
    if (view.host) return;
    if (!view.live || !["queued","waiting"].includes(view.task_state)) {
      box.append(node("p", "Grant access on a queued or waiting task for an active worker."));
      return;
    }
    const available = view.hosts.filter(h => h.compatible);
    if (!available.length) {
      box.append(node("p", "Check the location and retirement status of this worker's disk."));
      return;
    }
    const form = node("form");
    const picker = field(form, "Linux host", "", {}, {
      "": "Choose a host", ...Object.fromEntries(available.map(h => [h.name, h.name + " / warm " + h.warm_seconds + "s"]))
    });
    submit(form, "Grant seat access", () => control(picker.value, true));
    box.append(form);
  }

  function project(view) {
    if (!view.local && !view.project && !view.project_inactive) return;
    content.append(node("h4", "Local workspace"));
    if (view.project) {
      const { project: p, submitted, max_commands } = view.project;
      facts(content, [["Branch", p.branch], ["Agent", p.agent.adapter || agentNames[p.agent.kind]],
        ["Commands", submitted + " of " + max_commands + " submitted"]]);
      const provenance = group(content, "Checkout details");
      facts(provenance, [["Project ID", p.id], ["Base commit", p.base_commit], ["Bundle SHA-256", p.bundle_sha256]]);
    } else {
      content.append(node("p", view.project_inactive
        ? "This project's authorization is inactive. Check the worker, role and code host."
        : "No checkout assigned to this task."));
    }
    if (!view.commands_allowed) content.append(node("p", "Company policy prevents local project commands."));
    if (!view.admin) return;
    if (view.project_id) {
      content.append(button("Revoke project", () => save("/development/" + view.project_id, null,
        "Revoke this project's checkout and fence queued commands? This does not undo prior work.")));
    }
    if (view.local) {
      if (view.host) content.append(node("p", "Code host: " + view.host));
      hosts(view);
      if (view.can_assign) projectEditor(view);
      else if (!view.host && !view.project) content.append(node("p", "Grant seat-wide code access to assign a checkout."));
    }
  }


  function githubEditor(form, policy) {
    const box = node("fieldset");
    box.append(node("legend", "GitHub delivery"), node("p", "A human merges on GitHub. Pin the workflow hash above and list every required job and status with its trusted source."));
    const workflow = field(box, "Workflow file", policy?.workflow, {
      placeholder: ".github/workflows/test.yml", maxLength: 114,
      pattern: "\\.github/workflows/[A-Za-z0-9][A-Za-z0-9._\\-]*\\.ya?ml",
      title: "Enter a YAML file directly under .github/workflows/."
    });
    const rows = node("div");
    const checks = new Map();
    const add = button("Add a check", () => addCheck().focus());
    box.append(rows, add);
    function addCheck(check) {
      const row = node("fieldset");
      row.append(node("legend", "Required check"));
      const kind = field(row, "Source", check?.kind || "workflow", {}, {
        workflow: "Actions job", status: "Commit status"
      });
      const name = field(row, "Exact check name", check?.name, { maxLength: 128 });
      const app = field(row, "GitHub App ID", check?.app_id, { type: "number", min: 1, max: 2147483647 });
      const actor = field(row, "Creator node ID", check?.creator_id, { maxLength: 160 });
      kind.onchange = () => {
        optional(app, kind.value === "workflow");
        optional(actor, kind.value === "status");
      };
      kind.onchange();
      const remove = button("Remove check", () => {
        checks.delete(row);
        row.remove();
        add.disabled = false;
        add.focus();
      });
      row.append(remove);
      rows.append(row);
      checks.set(row, () => ({
        kind: kind.value, name: name.value.trim(),
        ...(kind.value === "workflow" ? { app_id: app.valueAsNumber } : { creator_id: actor.value.trim() })
      }));
      add.disabled = checks.size >= 32;
      return name;
    }
    for (const check of policy?.checks ?? [null]) addCheck(check);
    form.append(box);
    return {
      box, value() {
        const entries = Array.from(checks.values(), read => read());
        if (!entries.some(c => c.kind === "workflow")) {
          notice("Add at least one Actions job from the pinned workflow.", true);
          status.focus();
          return null;
        }
        if (entries.some(c => !c.name) || new Set(entries.map(c => c.name.toLowerCase())).size !== entries.length) {
          notice("Give each check a distinct, nonempty name.", true);
          status.focus();
          return null;
        }
        return { workflow: workflow.value, checks: entries };
      }
    };
  }

  function gitlabEditor(form, policy) {
    const box = node("fieldset");
    box.append(node("legend", "GitLab delivery"),
      node("p", "A human merges in GitLab. Use the namespace and project path as the repository. Pin the .gitlab-ci.yml hash above."));
    const reviewers = field(box, "Trusted reviewer IDs", policy?.reviewers.join(", "), {
      placeholder: "12, 15", maxLength: 1800, title: "Separate numeric GitLab user IDs with commas."
    });
    const rows = node("div"), jobs = new Map();
    const add = button("Add a job", () => addJob().focus());
    box.append(rows, add);
    function addJob(job) {
      const row = node("fieldset");
      row.append(node("legend", "Required pipeline job"));
      const name = field(row, "Exact job name", job?.name, { maxLength: 128 });
      const runner = field(row, "Trusted runner ID", job?.runner_id, { type: "number", min: 1, max: Number.MAX_SAFE_INTEGER });
      row.append(button("Remove job", () => {
        jobs.delete(row);
        row.remove();
        add.disabled = false;
        add.focus();
      }));
      rows.append(row);
      jobs.set(row, () => ({ name: name.value.trim(), runner_id: runner.valueAsNumber }));
      add.disabled = jobs.size >= 32;
      return name;
    }
    for (const job of policy?.jobs ?? [null]) addJob(job);
    form.append(box);
    return {
      box, value(project, minimum) {
        const ids = reviewers.value.split(",").map(id => id.trim());
        const entries = Array.from(jobs.values(), read => read());
        if (ids.length < minimum || ids.length > 100 || new Set(ids).size !== ids.length ||
          ids.some(s => !/^[1-9][0-9]*$/.test(s) || !Number.isSafeInteger(Number(s)))) {
          notice("Enter distinct numeric reviewer IDs, enough for the minimum approvals (up to 100).", true);
          reviewers.focus();
          return null;
        }
        if (!entries.length || entries.some(job => !job.name) || new Set(entries.map(job => job.name.toLowerCase())).size !== entries.length) {
          notice("Add at least one job and give each a distinct name.", true);
          status.focus();
          return null;
        }
        return { project, jobs: entries, reviewers: ids.map(Number) };
      }
    };
  }

  function deliveryEditor(view) {
    const p = view.delivery?.policy;
    const targets = view.targets;
    const box = group(content, view.previous ? "Replace delivery rules" : "Set delivery rules");
    const form = node("form");
    box.append(node("p", "Choose a change the worker can already read. These rules do not grant write access."), form);
    const currentIndex = targets.findIndex(t => t.connection === p?.connection && t.change === p.change);
    const select = field(form, "Approved change", currentIndex < 0 ? "" : String(currentIndex), {}, {
      "": "Choose a change", ...Object.fromEntries(targets.map((t, i) => [i, t.label + " / " + t.change]))
    });
    const source = node("p");
    form.append(source);
    const repository = field(form, "Repository", p?.github ? "" : p?.repository, { maxLength: 384, placeholder: "example/books" });
    const target = field(form, "Target branch", p?.target, { maxLength: 160, placeholder: "main" });
    const digest = field(form, "CI configuration SHA-256", p?.ci_config_sha256, sha256);
    const approvals = field(form, "Minimum approvals", p?.minimum_approvals ?? 1, { type: "number", min: 0, max: 100 });
    const github = githubEditor(form, p?.github);
    const gitlab = gitlabEditor(form, p?.gitlab);
    const writes = node("fieldset");
    writes.append(node("legend", "Delivery actions"));
    form.append(writes);
    const merge = field(writes, "Who can merge", p?.merge ?? "human", {}, mergeRules);
    writes.append(node("p", "Supervised workers always need approval to merge. Reviews and CI must match the exact commit."));
    const deploy = field(writes, "Deployment environment (optional)", p?.deploy_to, { ...identifier, required: false });
    writes.append(node("p", "Set an environment only if the task requires a healthy deployment of the merged revision."));
    const remote = field(writes, "Hosted coding agent", p?.remote_agent ? "assigned" : "none", {}, {
      none: "None", assigned: "Require approval for one job"
    });
    const name = field(writes, "Hosted agent name", p?.remote_agent?.name, identifier);
    const cap = field(writes, "Job ceiling (micros)", p?.remote_agent?.ceiling_micros,
      { type: "number", min: 0, max: 1000000000, placeholder: "1000000" });
    remote.onchange = () => {
      optional(name, remote.value === "assigned");
      optional(cap, remote.value === "assigned");
    };
    remote.onchange();
    let customRepository = repository.value;
    select.onchange = () => {
      const selected = targets[select.value];
      source.textContent = selected ? "Connection: " + selected.connection +
        (selected.gitlab ? " / GitLab project " + selected.gitlab : "") : "";
      approvals.min = selected?.gitlab ? 1 : 0;
      if (!repository.readOnly) customRepository = repository.value;
      repository.readOnly = Boolean(selected?.github);
      repository.value = selected?.github || customRepository;
      github.box.hidden = github.box.disabled = !selected?.github;
      gitlab.box.hidden = gitlab.box.disabled = !selected?.gitlab;
      writes.hidden = writes.disabled = Boolean(selected?.github || selected?.gitlab);
    };
    select.onchange();
    submit(form, "Save delivery rules", () => {
      const { connection, change, github: gh, gitlab: gl } = targets[select.value];
      const native = gh || gl;
      const rules = gh ? github.value() : gl && gitlab.value(gl, approvals.valueAsNumber);
      if (native && !rules) return;
      save("/delivery", {
        revision: view.revision, previous: view.previous ?? null,
        policy: { connection, change, repository: repository.value, target: target.value,
          ci_config_sha256: digest.value, minimum_approvals: approvals.valueAsNumber,
          ...(native ? { merge: "human", [gh ? "github" : "gitlab"]: rules } : { merge: merge.value, deploy_to: deploy.value || null,
            remote_agent: name.disabled ? null : { name: name.value, ceiling_micros: cap.valueAsNumber } }) }
      }, view.previous ? "Replace these delivery rules? The worker will need fresh evidence. A new hosted job would need separate approval." : null);
    });
  }

  function deliveryProof(view, requestedAt) {
    const proof = view.proof;
    const policy = view.delivery?.policy;
    const block = node("div", "", "proof");
    block.setAttribute("role", "status");
    content.append(block);
    const expire = () => {
      block.classList.remove("passed");
      block.replaceChildren(node("strong", states.expired));
    };
    const verified = proof.state === "verified";
    if (verified || proof.state === "blocked") {
      const remaining = Date.parse(proof.expires_at) - Date.parse(view.checked_at) - (performance.now() - requestedAt);
      if (!(remaining > 0)) return expire();
      expiry = setTimeout(expire, remaining);
    }
    block.append(node("strong", states[proof.state] || "Delivery status unavailable."));
    if (proof.blockers?.length) {
      const list = node("ul");
      for (const code of proof.blockers) list.append(node("li", reasons[code] || "A provider check failed."));
      block.append(list);
    }
    if (verified) {
      block.classList.add("passed");
      const completion = policy.deploy_to ? "Merge and healthy deployment verified." : "Merge verified.";
      block.append(node("p", completion + (proof.cited
        ? " The current outcome cites this read."
        : " The current outcome does not cite this read.")));
    }
    if (proof.head) {
      const gh = proof.github;
      const gl = proof.gitlab;
      const minimum = gl?.required_approvals ?? gh?.required_approvals ?? policy.minimum_approvals;
      facts(block, [[gh ? "Check results" : "CI run", (gh ? "" : (proof.ci_run || "Unidentified") + " / ") + (proof.ci_passed ? "passed" : "not passed")],
        ["Review", proof.approvals + " of " + minimum + (minimum === 1 ? " approval, " : " approvals, ") +
          proof.open_threads + (proof.open_threads === 1 ? " open thread" : " open threads")]]);
      if (gh) {
        facts(block, [["GitHub review", gh.review_decision.toLowerCase().replaceAll("_", " ")],
          ...gh.checks.map(check => [check.name, check.state]),
          ["Additional required checks", gh.unbound_checks || null]]);
      }
      if (gl) {
        facts(block, [["GitLab approval rules", gl.approved ? "satisfied" : "not satisfied"],
          ...gl.jobs.map(job => [job.name, job.state]), ["Unbound jobs or statuses", gl.unbound_jobs || null]]);
      }
      const details = group(block, "Provider evidence");
      facts(details, [["Head", proof.head], ["Tree", proof.tree], ["Merged revision", proof.merged_revision],
        ["Target tip", gl?.target_tip ?? gh?.target_tip], ["Read ID", proof.attempt_id]]);
      if (gh) facts(details, gh.checks.map(check => [check.name + " / GitHub ID", check.id]));
      if (gl) facts(details, gl.jobs.map(job => [job.name + " / GitLab job ID", job.id]));
    }
    if (proof.observed_at) {
      block.append(node("p", "Read " + new Date(proof.observed_at).toLocaleString() + "."));
      if (proof.head) block.append(node("p", "Valid until " + new Date(proof.expires_at).toLocaleTimeString() + " unless superseded."));
    }
  }


  function delivery(view, requestedAt) {
    if (!view.can_deliver && !view.proof) return;
    content.append(node("h4", "Change delivery"));
    const p = view.delivery?.policy;
    if (p) {
      content.append(node("strong", p.repository + " / " + p.change), node("p", "Target: " + p.target));
    } else if (!view.proof) content.append(node("p", "No delivery rules assigned."));
    if (view.proof) deliveryProof(view, requestedAt);
    if (p) {
      const rules = group(content, "Current delivery rules");
      facts(rules, [["Merge", mergeRules[p.merge]], ["Minimum approvals", p.minimum_approvals],
        ["Deploy to", p.deploy_to || "Not required"], ["Hosted agent", p.remote_agent?.name || "None"],
        ["Job ceiling (micros)", p.remote_agent?.ceiling_micros], ["CI configuration SHA-256", p.ci_config_sha256],
        ["Connection", p.connection], ["Binding ID", view.delivery.binding_id]]);
      if (p.github) {
        facts(rules, [["Workflow", p.github.workflow], ...p.github.checks.map(check => [
          check.name, check.kind === "workflow" ? "GitHub App " + check.app_id : "Status creator " + check.creator_id
        ])]);
      }
      if (p.gitlab) {
        facts(rules, [["GitLab project", p.gitlab.project], ["Reviewer IDs", p.gitlab.reviewers.join(", ")],
          ...p.gitlab.jobs.map(job => [job.name, "Runner " + job.runner_id])]);
      }
    }
    if (view.admin && view.can_deliver) {
      if (!view.targets) content.append(node("p", "Company policy blocks change reads."));
      else if (!view.targets.length) content.append(node("p", "Grant this worker read access to a change through an approved development connection."));
      else if (view.can_bind) deliveryEditor(view);
      else content.append(node("p", "Changes require a queued or waiting task on an active worker, with no pending effects."));
    }
  }

  panel.ontoggle = async () => {
    clearTimeout(expiry);
    const request = ++generation;
    content.replaceChildren();
    notice("");
    if (!active()) return;
    const requestedAt = performance.now();
    notice("Checking access and delivery...");
    try {
      const view = await api(path + "/engineering");
      if (!active() || generation !== request) return;
      content.append(button("Refresh task", refresh));
      if (task.seat_id !== view.seat_id || task.revision !== view.revision || task.state !== view.task_state) {
        notice("The task changed. Refresh before continuing.");
        return;
      }
      notice(view.name + " / " + view.mode + (view.live ? "" : " / inactive"));
      delivery(view, requestedAt);
      project(view);
      if (view.live && view.task_state === "waiting") {
        content.append(node("h4", "Resume work"), node("p", "Requeue the task for another worker turn. This replaces the current outcome review and does not guarantee a new provider read."),
          button("Requeue task", () => save("/retry", { revision: view.revision }, "Requeue this task and retire any current outcome proposal?")));
      }
    } catch (error) {
      if (!active() || generation !== request) return;
      content.replaceChildren(button("Refresh task", refresh));
      notice(error.message, true);
    }
  };
  return panel;
}
