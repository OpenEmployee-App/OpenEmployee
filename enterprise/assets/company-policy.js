const fields = [
  ["deny_capabilities", "Blocked capabilities", "billing.write"],
  ["require_review", "Require review", "calendar.create"],
  ["deny_model_sources", "Sources excluded from model input", "artifact.document"]
];

function identifiers(input) {
  const values = [...new Set(input.value.split(/\s+/).filter(Boolean))].sort();
  if (values.length > 1024 || values.some(value => !/^[a-z0-9][a-z0-9_.-]{0,95}$/i.test(value))) {
    throw new Error("Enter up to 1,024 identifiers per list. Use letters, numbers, dots, hyphens or underscores.");
  }
  return values;
}

export function companyPolicy({ node, request, supervision, current, expired, date }) {
  const section = node("details", "", "company-policy"), summary = node("summary", "Company policy");
  const status = node("p", "", "notice"), editor = node("div"), history = node("div");
  status.setAttribute("role", "status");
  const holds = node("div", "", "device-holds"), hosts = node("div");
  section.append(summary, status, hosts, editor, holds, history);
  supervision.append(section);
  let ready = false, busy = false;
  const path = "/enterprise/policy";

  function fail(error) {
    status.classList.add("error");
    if ([401, 402, 403].includes(error.status)) return expired();
    status.textContent = error.status === 409 ? "A newer revision exists. Reload and review it before publishing."
      : error.status === 422 ? "Check the policy identifiers, hosts and public verification keys." : error.message;
  }
  function show(message) {
    status.classList.remove("error");
    status.textContent = message;
  }

  function edit(version) {
    const { revision, rules } = version;
    const form = node("form"), inputs = new Map();
    const signoff = node("input"), signoffLabel = node("label", "Require signoff for every role release");
    signoff.type = "checkbox";
    signoff.checked = rules.require_release_signoff;
    signoffLabel.prepend(signoff);
    const lists = node("div", "", "rule-lists");
    for (const [field, title, example] of fields) {
      const label = node("label", title), area = node("textarea");
      area.value = rules[field].join("\n");
      area.placeholder = "Example: " + example;
      area.rows = 4;
      area.spellcheck = false;
      inputs.set(field, area);
      label.append(area);
      lists.append(label);
    }
    const proof = rules.review_proof;
    const workspace = workspaceRules(node, rules.workspace_proof);
    hosts.replaceChildren(hostStatus({ node, request, date, current, expired, version }));
    holds.replaceChildren();
    if (proof) deviceHolds({ node, request, date, current, holds });
    const devices = node("details", "", "device-rules"), inputsGroup = node("div", "", "rule-lists");
    devices.append(node("summary", proof ? "Managed device required for " + proof.capabilities.length +
      (proof.capabilities.length === 1 ? " action" : " actions") : "Require a managed device"),
      node("p", "Choose from the actions under Require review. Each approval needs a passkey and a current device check."), inputsGroup);
    function setting(label, value, type = "input") {
      const row = node("label", label), field = node(type);
      field.value = value || "";
      field.spellcheck = false;
      field.autocomplete = "off";
      row.append(field);
      inputsGroup.append(row);
      return field;
    }
    const required = setting("Actions requiring a managed device", proof?.capabilities.join("\n"), "textarea");
    const provider = setting("Device provider", proof?.provider);
    const tenant = setting("Organization at provider", proof?.tenant);
    const key = setting("Public verification key", proof?.public_key);
    const review = node("button", "Review changes"), reload = node("button", "Reload policy", "secondary");
    reload.type = "button";
    reload.onclick = load;
    const actions = node("div", "", "actions");
    actions.append(review, reload);
    form.append(node("h3", "Revision " + revision),
      node("p", "These restrictions apply to every team. Enter one identifier per line. Blocking a capability takes precedence over requiring review."),
      lists, signoffLabel, devices, workspace.panel, actions);
    editor.replaceChildren(form);

    form.onsubmit = async event => {
      event.preventDefault();
      if (busy || !current()) return;
      const next = { ...rules, require_release_signoff: signoff.checked };
      const changes = node("ul");
      try {
        for (const [field, title] of fields) {
          next[field] = identifiers(inputs.get(field));
          const previous = new Set(rules[field]), selected = new Set(next[field]);
          for (const id of selected) if (!previous.has(id)) changes.append(node("li", title + ": add " + id));
          for (const id of previous) if (!selected.has(id)) changes.append(node("li", title + ": remove " + id));
        }
        const capabilities = identifiers(required);
        if (capabilities.some(name => !next.require_review.includes(name))) {
          devices.open = true;
          required.focus();
          throw new Error("Add each protected action to Require review first.");
        }
        if (capabilities.length) {
          const policy = { provider:provider.value.trim(), tenant:tenant.value.trim(),
            public_key:key.value.trim(), capabilities };
          if (!policy.provider || !policy.tenant || !/^[A-Za-z0-9_-]{43}$/.test(policy.public_key)) {
            devices.open = true;
            throw new Error("Enter the device provider, organization and 43-character public verification key.");
          }
          next.review_proof = policy;
          for (const name of capabilities) if (!proof?.capabilities.includes(name))
            changes.append(node("li", "Require a managed device: " + name));
          for (const name of proof?.capabilities || []) if (!capabilities.includes(name))
            changes.append(node("li", "Remove device check: " + name));
          if (!proof || ["provider","tenant","public_key"].some(field => policy[field] !== proof[field])) {
            changes.append(node("li", "Trust " + policy.provider + " / " + policy.tenant + " with public key " + policy.public_key));
          }
        } else if (proof) {
          delete next.review_proof;
          changes.append(node("li", "Remove all device checks: " + proof.capabilities.join(", ")));
        } else if (provider.value.trim() || tenant.value.trim() || key.value.trim()) {
          throw new Error("Choose at least one action for the device check.");
        }
        if (workspace.review(next, changes)) {
          // Check exclusions against the live inventory, not a previous status view.
          busy = form.inert = true;
          show("Checking affected hosts...");
          const inventory = await readHosts(request, version);
          if (!current() || !form.isConnected) return;
          if (next.workspace_proof) {
            const excluded = inventory.filter(row => !Object.hasOwn(next.workspace_proof.hosts, row.host));
            changes.append(node("li", "All other hosts are blocked." +
              (excluded.length ? " Currently excluded: " + excluded.map(row => row.host).sort().join(", ") : "")));
          }
        }
      } catch (error) {
        if (current() && form.isConnected) fail(error);
        return;
      } finally { busy = form.inert = false; }
      if (rules.require_release_signoff !== signoff.checked) {
        changes.append(node("li", signoff.checked ? "Require signoff for role releases." : "Remove mandatory release signoff."));
      }
      if (!changes.childElementCount) { show("There are no changes to publish."); return; }
      if (rules.workspace_proof || next.workspace_proof) {
        changes.append(node("li", next.workspace_proof
          ? "Publishing ends current workspace leases on every host. Each host needs a new signed check."
          : "Publishing ends current workspace leases on every host."));
      }
      show("Review all changes to revision " + revision + ".");
      const apply = node("button", "Publish policy"), back = node("button", "Back to draft", "secondary");
      const buttons = node("div", "", "actions");
      buttons.append(apply, back);
      editor.replaceChildren(changes, node("p", "Publishing invalidates outstanding approvals and release signoffs. It does not reverse actions already sent."), buttons);
      back.focus();
      back.onclick = () => { editor.replaceChildren(form); show(""); review.focus(); };
      apply.onclick = async () => {
        if (busy || !current()) return;
        busy = apply.disabled = back.disabled = true;
        try {
          const updated = await request(path, {method:"POST",body:JSON.stringify({
            expected_revision:revision,rules:next,remove_review_proof:Boolean(proof && !next.review_proof),
            ...(rules.workspace_proof && !next.workspace_proof ? {remove_workspace_proof:true} : {})
          })});
          if (!current()) return;
          edit(updated);
          show("Published revision " + updated.revision + ".");
          summary.focus();
          history.replaceChildren();
          addHistoryButton();
        } catch (error) { fail(error); }
        finally { busy = apply.disabled = back.disabled = false; }
      };
    };
  }

  function addHistoryButton(before) {
    const button = node("button", before ? "Earlier revisions" : "View policy history", "secondary");
    history.append(button);
    button.onclick = async () => {
      button.disabled = true;
      try {
        const page = await request(path + "/history" + (before ? "?before=" + before : ""));
        if (!current() || !button.isConnected) return;
        button.remove();
        if (!page.items.length) history.append(node("p", "No published rules yet."));
        for (const item of page.items) {
          const entry = node("details");
          entry.append(node("summary", "Revision " + item.revision + " / " + date(item.created_at)),
            node("p", "Published by " + item.created_by), node("pre", JSON.stringify(item.rules, null, 2)));
          history.append(entry);
        }
        if (page.next_before) addHistoryButton(page.next_before);
      } catch (error) { fail(error); button.disabled = false; }
    };
  }

  async function load() {
    if (busy || !current()) return;
    busy = true;
    show("Loading company rules...");
    try {
      const version = await request(path);
      if (!current()) return;
      edit(version);
      ready = true;
      show("");
    } catch (error) { fail(error); }
    finally { busy = false; }
  }
  addHistoryButton();
  section.ontoggle = () => { if (section.open && !ready) load(); };
}

const hostId = /^[a-z0-9][a-z0-9_.-]{0,95}$/i;
const hostBackends = {
  libvirt:"Linux (libvirt)", windows_attached:"Windows (attached)",
  windows_provisioned:"Windows (provisioned)", simulated:"Simulation"
};

function workspaceRules(node, previous) {
  const panel = node("details", "", "workspace-rules");
  const enable = node("input"), label = node("label", "Require signed workspace checks", "host-toggle");
  enable.type = "checkbox";
  enable.checked = Boolean(previous);
  label.prepend(enable);
  const body = node("div", "", "host-settings"), trust = node("div", "", "host-fields");
  const list = node("div"), rows = new Map();
  const add = node("button", "Add host", "secondary"), total = node("small");
  add.type = "button";
  const toolbar = node("div", "", "host-line");
  toolbar.append(total, add);
  body.append(node("p", "Only listed hosts with a current signed check can start work."), trust, toolbar, list);
  panel.append(node("summary", previous ? "Workspace verification required" : "Workspace verification"), label, body);

  function field(group, name, initial, select = false) {
    const label = node("label", name), control = node(select ? "select" : "input");
    if (select) {
      control.add(new Option("Choose a platform", ""));
      for (const [id, title] of Object.entries(hostBackends)) control.add(new Option(title, id));
    }
    control.spellcheck = false;
    control.autocomplete = "off";
    control.value = initial || "";
    label.append(control);
    group.append(label);
    return control;
  }
  const provider = field(trust, "Host provider", previous?.provider);
  const tenant = field(trust, "Host tenant", previous?.tenant);
  const key = field(trust, "Host public key", previous?.public_key);
  key.placeholder = "43 characters, Ed25519";
  function count() {
    total.textContent = rows.size + " of 64 hosts";
    add.disabled = rows.size >= 64;
  }
  function append(name, item) {
    const row = node("details", "", "host-entry");
    const title = node("summary"), group = node("div", "", "host-fields");
    const host = field(group, "Host name", name);
    const backend = field(group, "Platform", item?.backend, true);
    const machine = field(group, "Machine ID", item?.machine_id);
    const image = field(group, "Image SHA-256", item?.image_sha256);
    const remove = node("button", "Remove host", "secondary");
    remove.type = "button";
    remove.onclick = () => {
      rows.delete(row);
      row.remove();
      count();
      add.focus();
    };
    const describe = () => {
      title.textContent = host.value.trim() || "New host";
      if (backend.value) title.append(node("span", hostBackends[backend.value]));
    };
    host.oninput = backend.onchange = describe;
    describe();
    rows.set(row, {host, backend, machine, image});
    row.append(title, group, remove);
    list.append(row);
    count();
    if (!name) {
      row.open = true;
      host.focus();
    }
  }
  add.onclick = () => append();
  for (const [name, item] of Object.entries(previous?.hosts || {})) append(name, item);
  count();
  body.hidden = !enable.checked;
  enable.onchange = () => {
    body.hidden = !enable.checked;
    if (enable.checked && !rows.size) {
      append();
      provider.focus();
    }
  };
  function invalid(control, message) {
    panel.open = true;
    const row = control.closest(".host-entry");
    if (row) row.open = true;
    control.focus();
    throw new Error(message);
  }
  function read(next) {
    if (!enable.checked) return;
    for (const control of [provider, tenant]) {
      if (!hostId.test(control.value.trim())) invalid(control, "Enter a host provider and tenant using up to 96 letters, digits, dots, hyphens or underscores.");
    }
    const public_key = key.value.trim();
    if (!/^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(public_key)) {
      invalid(key, "Enter the 43-character Ed25519 public key in unpadded base64url.");
    }
    if (public_key === next.review_proof?.public_key) invalid(key, "Use a different key for hosts and managed devices.");
    if (!rows.size) invalid(add, "Add a host or explicitly turn off workspace checks.");
    const hosts = Object.create(null);
    for (const {host, backend, machine, image} of rows.values()) {
      const name = host.value.trim(), machine_id = machine.value.trim().toLowerCase(), image_sha256 = image.value.trim();
      if (!hostId.test(name)) invalid(host, "Start the host name with a letter or digit. Use up to 96 letters, digits, dots, hyphens or underscores.");
      if (Object.hasOwn(hosts, name)) invalid(host, "Enter each host only once.");
      if (!backend.value) invalid(backend, "Choose the host platform.");
      if (!/^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(machine_id) || !/[1-9a-f]/.test(machine_id)) {
        invalid(machine, "Enter a nonzero machine UUID.");
      }
      if (!/^[a-f0-9]{64}$/.test(image_sha256)) invalid(image, "Enter the image SHA-256 as 64 lowercase hexadecimal characters.");
      hosts[name] = {machine_id, image_sha256, backend:backend.value};
    }
    return {provider:provider.value.trim(), tenant:tenant.value.trim(), public_key, hosts};
  }
  function review(next, changes) {
    const proposed = read(next), before = changes.childElementCount;
    if (proposed) next.workspace_proof = proposed;
    else if (previous) {
      delete next.workspace_proof;
      changes.append(node("li", "Turn off workspace verification. Hosts will no longer need a signed check or a place on this list."));
    }
    const trust = policy => policy.provider + " / " + policy.tenant + " / public key " + policy.public_key;
    if (!previous || !proposed || trust(previous) !== trust(proposed)) {
      if (previous) changes.append(node("li", "Stop trusting host checks from " + trust(previous)));
      if (proposed) changes.append(node("li", "Trust host checks from " + trust(proposed)));
    }
    function change(name, old, updated) {
      const item = node("li", "", "host-change"), detail = node("details");
      const action = !updated ? "Remove " : !old ? "Allow " : "Change ";
      detail.append(node("summary", action + name));
      for (const [when, host] of [["Current", old], ["Proposed", updated]]) {
        if (!host) continue;
        const data = node("dl");
        data.append(node("dt", when + " platform"), node("dd", hostBackends[host.backend]),
          node("dt", "Machine ID"), node("dd", host.machine_id), node("dt", "Image SHA-256"), node("dd", host.image_sha256));
        detail.append(data);
      }
      item.append(detail);
      changes.append(item);
    }
    for (const [name, item] of Object.entries(previous?.hosts || {})) {
      const updated = proposed?.hosts[name];
      if (!updated || ["backend", "machine_id", "image_sha256"].some(field => updated[field] !== item[field])) {
        change(name, item, updated);
      }
    }
    for (const [name, item] of Object.entries(proposed?.hosts || {})) {
      if (!Object.hasOwn(previous?.hosts || {}, name)) change(name, null, item);
    }
    return before !== changes.childElementCount;
  }
  return {panel, review};
}

const hostsPath = "/enterprise/posture/hosts";
const hostStates = {
  unmanaged:"Not required", unlisted:"Not allowed", offline:"Offline", unknown:"No current check",
  stale:"Check expired", held:"On hold", eligible:"Eligible"
};

async function readHosts(request, version) {
  const result = await request(hostsPath);
  if (result.policy_revision !== version.revision || result.configured !== Boolean(version.rules.workspace_proof)) {
    throw new Error("Host settings changed. Reload the policy before continuing.");
  }
  if (!Array.isArray(result.hosts) || !result.hosts.every(row => typeof row.host === "string" &&
      hostId.test(row.host) && Object.hasOwn(hostBackends, row.backend) && Object.hasOwn(hostStates, row.state))) {
    throw new Error("Could not verify the host list. Refresh and try again.");
  }
  return result.hosts;
}

function hostStatus({node, request, date, current, expired, version}) {
  const panel = node("details", "", "host-status"), heading = node("summary", "Workspace host status");
  const rows = node("div"), line = node("div", "", "host-line");
  const status = node("p", "", "notice"), refresh = node("button", "Refresh hosts", "secondary");
  status.setAttribute("role", "status");
  line.append(status, refresh);
  panel.append(heading, line, rows);
  const active = () => current() && panel.isConnected;
  let busy = false;
  function release(row, entry) {
    const review = node("details"), form = node("form");
    const ref = node("input"), label = node("label", "Case reference");
    ref.required = true;
    ref.autocomplete = "off";
    ref.spellcheck = false;
    label.append(ref);
    const send = node("button", "Release hold"), message = node("p");
    message.setAttribute("role", "alert");
    form.append(node("p", "Release " + row.host + " from hold. This requires a passkey and an administrator other than the policy publisher. Work still needs a fresh check."),
      label, send, message);
    review.append(node("summary", "Review release"), form);
    entry.append(review);
    form.onsubmit = async event => {
      event.preventDefault();
      if (busy || !active() || !form.isConnected || send.disabled || Date.parse(row.valid_until) <= Date.now()) return;
      const reference = ref.value.trim();
      if (!/^[a-z0-9_./-]{1,64}$/i.test(reference)) {
        message.textContent = "Use up to 64 letters, digits, dots, hyphens, slashes or underscores.";
        ref.focus();
        return;
      }
      busy = refresh.disabled = send.disabled = ref.disabled = true;
      try {
        await request(hostsPath + "/" + encodeURIComponent(row.host) + "/release", {
          method:"POST", body:JSON.stringify({revision:row.revision, reference})
        });
        if (!active()) return;
        status.textContent = row.host + " released. A new signed check is required.";
      } catch (error) {
        if (!active()) return;
        if ([401,402].includes(error.status)) return expired();
        status.textContent = error.status === 403 ? "An administrator other than the policy publisher must sign in with a passkey."
          : error.status === 409 ? "Host status changed. Refresh before reviewing the hold again."
          : "Release not confirmed. Refresh hosts before making another change.";
      } finally {
        busy = refresh.disabled = false;
        rows.replaceChildren();
        if (active()) refresh.focus();
      }
    };
  }
  function show(row) {
    const entry = node("article"), description = node("div"), state = node("strong");
    entry.setAttribute("aria-label", row.host);
    description.append(node("b", row.host), node("small", hostBackends[row.backend]));
    entry.append(description, state);
    const times = [];
    if (row.observed_at) times.push("Checked " + date(row.observed_at));
    if (row.valid_until) times.push("Valid until " + date(row.valid_until));
    if (times.length) entry.append(node("small", times.join(" / ")));
    const remaining = Date.parse(row.valid_until) - Date.now();
    function render(expired) {
      const code = expired && row.state === "eligible" ? "stale" : row.state;
      state.textContent = hostStates[code];
      state.dataset.state = code;
      if (row.state === "held") {
        if (!expired && row.can_release === true && Number.isSafeInteger(row.revision)) release(row, entry);
        else entry.append(node("small", "Needs a current check and a passkey from an administrator other than the policy publisher."));
      }
    }
    render(!(remaining > 0));
    if (remaining > 0 && (row.state === "eligible" || row.can_release)) {
      setTimeout(() => {
        if (!active() || !entry.isConnected) return;
        const review = entry.querySelector("details");
        if (!busy && review?.contains(document.activeElement)) {
          status.textContent = "The check for " + row.host + " expired. Refresh hosts before reviewing the hold.";
          refresh.focus();
        }
        review?.remove();
        render(true);
      }, Math.min(remaining + 1, 2147483647));
    }
    return entry;
  }
  async function load() {
    if (busy || !active()) return;
    busy = refresh.disabled = true;
    rows.replaceChildren();
    status.textContent = "Checking hosts...";
    try {
      const inventory = await readHosts(request, version);
      if (!active()) return;
      rows.append(...inventory.map(show));
      status.textContent = inventory.length
        ? inventory.length + (inventory.length === 1 ? " host" : " hosts") + " / Revision " + version.revision
        : "No workspace hosts reported.";
    } catch (error) {
      if (!active()) return;
      if ([401,402].includes(error.status)) return expired();
      status.textContent = "Host status unavailable. Refresh hosts or reload the policy.";
    } finally { busy = refresh.disabled = false; }
  }
  panel.ontoggle = () => { if (panel.open) load(); };
  refresh.onclick = load;
  return panel;
}

function deviceHolds({ node, request, date, current, holds }) {
  const panel = node("details"), heading = node("summary", "Devices on hold");
  const notice = node("p", "", "notice"), rows = node("div");
  notice.setAttribute("role", "status");
  const refresh = node("button", "Refresh devices", "secondary");
  const next = node("button", "More devices", "secondary");
  next.hidden = true;
  panel.append(heading, notice, rows, refresh, next);
  holds.append(panel);
  const path = "/enterprise/posture/holds";
  const active = () => current() && panel.isConnected;
  let busy = false, after;
  function show(row) {
    const entry = node("article"), status = node("strong", row.verdict === "compliant"
      ? "Reported compliant" : row.verdict === "unknown" ? "Health unknown" : "Device held");
    entry.append(status, node("code", row.id), node("p", "Observed " + date(row.observed_at)));
    if (!row.can_release) {
      entry.append(node("small", "Needs a current device check and a different administrator with a passkey."));
      return entry;
    }
    const form = node("form"), label = node("label", "Review reference"), ref = node("input");
    ref.maxLength = 64;
    ref.required = true;
    label.append(ref);
    const send = node("button", "Release hold");
    form.append(node("p", "The reviewer will need a fresh check and a new approval."), label, send);
    form.onsubmit = async event => {
      event.preventDefault();
      if (busy || !active() || !form.isConnected) return;
      busy = send.disabled = true;
      try {
        await request(path + "/" + encodeURIComponent(row.id) + "/release", {
          method:"POST", body:JSON.stringify({revision:row.revision,reference:ref.value.trim()})
        });
        if (!active()) return;
        entry.remove();
        notice.textContent = "Hold released. A new device check is required.";
        refresh.focus();
      } catch (error) {
        if (active()) {
          notice.textContent = error.status === 422 ? "Use a short case reference without spaces."
            : "Release not confirmed. Refresh devices before trying again.";
          if (error.status === 422) send.disabled = false;
        }
      } finally { busy = false; }
    };
    entry.append(form);
    return entry;
  }
  async function load(cursor) {
    if (busy || !active()) return;
    busy = true;
    notice.textContent = "Checking devices...";
    if (!cursor) rows.replaceChildren();
    try {
      const page = await request(path + (cursor ? "?after=" + encodeURIComponent(cursor) : ""));
      if (!active()) return;
      rows.append(...page.items.map(show));
      after = page.next;
      next.hidden = !after;
      notice.textContent = rows.children.length ? "" : "No devices on hold.";
    } catch {
      if (!active()) return;
      rows.replaceChildren();
      next.hidden = true;
      notice.textContent = "Device checks are unavailable. Refresh to try again.";
    } finally { busy = false; }
  }
  panel.ontoggle = () => { if (panel.open) load(); };
  refresh.onclick = () => load();
  next.onclick = () => load(after);
}
