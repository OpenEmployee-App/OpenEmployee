export function roleReleases({ node, request, supervision, current, expired, date }) {
  const section = node("details", "", "releases");
  const title = node("summary", "Role releases"), notice = node("p", "", "notice");
  const body = node("div"), navigation = node("div", "", "actions");
  const chosen = new Map(), path = "/enterprise/rollouts";
  // Preserve a selection draft; refresh a saved release or history when reopened.
  let busy = false, inspecting = "";
  notice.setAttribute("role", "status");
  section.append(title, navigation, notice, body);
  supervision.append(section);

  function button(text, callback, secondary = false) {
    const control = node("button", text, secondary ? "secondary" : "");
    control.type = "button";
    control.onclick = () => run(callback);
    return control;
  }

  async function run(action) {
    if (busy || !current()) return;
    busy = true;
    notice.classList.remove("error");
    notice.textContent = "";
    section.setAttribute("aria-busy", "true");
    body.inert = navigation.inert = true;
    try {
      await action();
    } catch (error) {
      if (!current()) return;
      if ([401, 402, 403].includes(error.status)) return expired();
      notice.classList.add("error");
      notice.textContent = error.status === 409
        ? "Review the current versions, expiry and policy. All seats must reach a safe checkpoint before application."
        : error.status === 404 ? "A seat or role version is no longer available. Reload the selection."
        : error.status === 422 ? "Check the selected versions and signoff duration."
        : "The release request did not finish. Check recent releases before trying again.";
    } finally {
      busy = false;
      section.removeAttribute("aria-busy");
      body.inert = navigation.inert = false;
    }
  }

  function version(role, digest, label) {
    const box = node("details"), caption = node("summary", label + " / " + digest.slice(0, 12));
    const content = node("div");
    box.append(caption, node("code", digest), content);
    let loaded = false;
    box.ontoggle = async () => {
      if (!box.open || loaded) return;
      loaded = true;
      try {
        const pack = await request("/roles/" + encodeURIComponent(role) + "/" + digest);
        content.append(node("pre", JSON.stringify(pack, null, 2)));
      } catch {
        loaded = false;
        content.textContent = "Could not load this role. Close and reopen to try again.";
      }
    };
    return box;
  }

  async function choose() {
    inspecting = null;
    const search = node("form"), input = node("input"), filter = node("label", "Seat, team or role");
    input.maxLength = 160;
    input.type = "search";
    filter.append(input);
    search.append(filter, node("button", "Find seats", "secondary"));
    const results = node("div"), actions = node("div", "", "actions");
    const review = button("Review selection", () => reviewChanges());
    const reset = button("Clear selection", () => { chosen.clear(); return choose(); }, true);
    const selected = node("span", "", "eyebrow");
    actions.append(selected, review, reset);
    function count() {
      selected.textContent = chosen.size + " of 100 selected";
      reset.disabled = review.disabled = !chosen.size;
    }
    count();
    body.replaceChildren(node("h3", "Select role versions"), search, results, actions);
    let query;
    async function page(before) {
      if (!before) query = input.value.trim();
      const params = new URLSearchParams({ q: query, limit: "12" });
      if (before) params.set("before", before);
      const data = await request(path + "/choices?" + params);
      if (!before) results.replaceChildren();
      results.querySelector("button")?.remove();
      if (!data.items.length) results.append(node("p", "No matching seats."));
      for (const seat of data.items) {
        const row = node("div", "", "release-seat"), info = node("div");
        info.append(node("strong", seat.name), node("span", seat.team + " / " + seat.role));
        const select = node("select"), label = node("label", "Version for " + seat.name);
        select.append(new Option("Leave unchanged", ""));
        if (seat.initial) select.append(new Option("Sign off initial role", seat.digest));
        for (const choice of seat.versions) {
          select.append(new Option(date(choice.created_at) + " / " + choice.digest.slice(0, 12), choice.digest));
        }
        if (select.options.length === 1) {
          select.options[0].textContent = "No alternative version";
          select.disabled = true;
        }
        const prior = chosen.get(seat.id);
        if (prior) {
          select.value = prior.digest;
          if (!select.value || prior.seat.policy_revision !== seat.policy_revision) {
            chosen.delete(seat.id);
            select.value = "";
            notice.textContent = "A seat changed. Select its version again.";
          }
        }
        select.onchange = () => {
          if (!select.value) chosen.delete(seat.id);
          else if (!chosen.has(seat.id) && chosen.size >= 100) {
            select.value = "";
            notice.textContent = "Select at most 100 seats per release.";
          } else chosen.set(seat.id, { seat, digest: select.value });
          count();
        };
        label.append(select);
        row.append(info, label);
        results.append(row);
      }
      count();
      if (data.next_before) results.append(button("More seats", () => page(data.next_before), true));
    }
    search.onsubmit = event => { event.preventDefault(); run(() => page()); };
    await page();
  }

  function authorize(minutesLabel, action, approve) {
    const form = node("form"), field = node("label", minutesLabel), duration = node("input");
    duration.type = "number";
    duration.min = "1";
    duration.max = "1440";
    duration.value = "60";
    duration.required = true;
    field.append(duration);
    form.append(field, node("button", action));
    form.onsubmit = event => { event.preventDefault(); run(() => approve(duration.valueAsNumber)); };
    return form;
  }

  function reviewChanges() {
    if (!chosen.size) return;
    const snapshot = [...chosen.values()];
    body.replaceChildren(node("h3", "Review " + snapshot.length + (snapshot.length === 1 ? " seat" : " seats")),
      node("p", "Inspect the role versions before signing. Applying the signed release is a separate step."));
    for (const { seat, digest } of snapshot) {
      const card = node("article");
      card.append(node("strong", seat.name + " / " + seat.team),
        node("code", seat.id + " / Policy " + seat.policy_revision));
      if (!seat.initial) card.append(version(seat.role, seat.digest, "Current"));
      card.append(version(seat.role, digest, seat.initial ? "First release" : "Proposed"));
      body.append(card);
    }
    body.append(authorize("Signoff duration (minutes)", "Sign off release", async minutes => {
      const changes = snapshot.map(({ seat, digest }) => ({
        seat: seat.id, expected_digest: seat.digest, expected_policy_revision: seat.policy_revision, digest
      }));
      const release = await request(path, { method: "POST", body: JSON.stringify({ minutes, changes }), redirect: "error" });
      chosen.clear();
      show(release);
    }), button("Edit selection", choose, true));
  }

  function unavailable(id) {
    inspecting = id;
    body.replaceChildren(node("h3", "Release status unavailable"), node("code", id),
      node("p", "Check this release again before making changes."),
      button("Refresh release", () => inspect(id)));
  }

  async function inspect(id, applying = false) {
    const target = path + "/" + id;
    if (applying) {
      try {
        await request(target + "/apply", { method: "POST", redirect: "error" });
      } catch (error) {
        if (!current() || [401, 402, 403].includes(error.status)) throw error;
        // Another operator can finish this release, or the reply can be lost.
        // Only the exact signoff below can tell us what happened.
      }
    }
    if (!current()) return;
    try {
      const release = await request(target, { redirect: "error" });
      if (!current()) return;
      if (release?.signoff?.id !== id || typeof release.review_required !== "boolean"
          || !Array.isArray(release.stale_or_drifted) || !release.seats?.length) throw new Error();
      show(release);
      if (applying && !release.signoff.applied_at) {
        notice.textContent = "Not applied. Review the current checks and signed versions before trying again.";
      }
    } catch (error) {
      if (!current() || [401, 402, 403].includes(error.status)) throw error;
      unavailable(id);
    }
  }

  function progress(seat, changed, applied) {
    if (changed.includes(seat.seat_id)) {
      return { label: applied ? "Drifted" : "Changed", order: 0,
        hint: !seat.enabled ? "This employee is disabled." : "The version or policy changed. Review a new selection." };
    }
    if (applied) return { label: "Applied", order: 4 };
    if (seat.checkpoint === "reconcile") return { label: "Unsettled work", order: 1,
      hint: "Verify the outstanding action or computation before applying." };
    if (seat.replay_required) return { label: "Replay needed", order: 2,
      hint: "Test the signed version with the employee's primary model." };
    if (seat.checkpoint === "busy") return { label: "Busy", order: 3,
      hint: "Wait for a safe checkpoint, then refresh." };
    if (seat.checkpoint !== "clear" || seat.replay_required !== false) return {
      label: "Check unavailable", order: 1, hint: "Refresh to check current work." };
    return { label: "At checkpoint", order: 4 };
  }

  function show(release) {
    const { signoff, seats, stale_or_drifted: changed } = release;
    const applied = !!signoff.applied_at;
    const past = !applied && Date.parse(signoff.expires_at) <= Date.now();
    const id = signoff.id;
    const target = path + "/" + id;
    const rows = seats.map(seat => ({ seat, ...progress(seat, changed, applied) }));
    rows.sort((a, b) => a.order - b.order || a.seat.name.localeCompare(b.seat.name));
    const held = rows.filter(row => row.hint).length;
    const review = !applied && (changed.length || release.review_required);
    const topic = signoff.rollback_of ? "rollback" : "release";
    const title = applied ? "Applied " + topic : past ? "Expired " + topic : review ? "Review required"
      : held ? (signoff.rollback_of ? "Rollback" : "Release") + " on hold" : "Signed " + topic;
    const count = seats.length + (seats.length === 1 ? " seat" : " seats");
    const when = applied ? date(signoff.applied_at) : (past ? "Expired " : "Expires ") + date(signoff.expires_at);
    const detail = node("details", "", "release-record");
    detail.append(node("summary", "Signoff details"), node("code", "Release " + id),
      node("p", "Approved by " + signoff.approved_by + " at " + date(signoff.approved_at)));
    if (applied) detail.append(node("p", "Applied by " + signoff.applied_by));
    if (signoff.rollback_of) detail.append(node("code", "Reverses release " + signoff.rollback_of));
    const controls = node("div", "", "actions");
    const summary = applied ? count + (held ? " / " + held + " drifted" : "")
      : past || review ? count + " / New signoff needed"
      : held ? held + " of " + count + " holding this " + topic : count + " at checkpoint";
    const header = node("div", "", "release-overview");
    const info = node("div");
    info.setAttribute("role", "status");
    info.append(node("h3", title), node("p", summary + " / " + when));
    header.append(info, controls);
    controls.append(button("Refresh release", () => inspect(id), !(held || past || review)));
    inspecting = id;
    body.replaceChildren(header, detail);
    if (past || review) {
      body.append(node("p", "Select the seats again and review a new release.", "release-warning"));
    }
    for (const { seat, label, hint } of rows) {
      const row = node("article", "", "release-member"), names = node("div"), line = node("div", "", "release-line");
      names.append(node("strong", seat.name), node("span", seat.team));
      line.append(names, node("span", label, hint ? "release-flag held" : "release-flag"));
      row.append(line);
      if (hint) row.append(node("p", hint));
      const versions = node("details");
      versions.append(node("summary", "Versions and policy"),
        node("code", seat.seat_id + " / Policy " + seat.policy_revision));
      if (changed.includes(seat.seat_id)) {
        versions.append(node("code", "Now: " + seat.current_digest + " / Policy " + seat.current_revision));
      }
      if (seat.initial_release) row.append(node("p", "Initial releases stay paused until the owner resumes the employee."));
      else versions.append(version(seat.role, seat.from_digest, "Previous"));
      versions.append(version(seat.role, seat.to_digest, "Signed version"));
      row.append(versions);
      body.append(row);
    }
    if (held || past || review || !seats.length) return;
    if (!applied) {
      controls.append(button("Apply release", () => inspect(id, true)));
    } else if (!seats.some(seat => seat.initial_release)) {
      controls.append(button("Review rollback", () => {
        controls.replaceChildren();
        const review = node("div", "", "release-review");
        review.append(node("p", "Restore the previous versions for all " + count + ". External actions stay in place."),
          authorize("Rollback signoff duration (minutes)", "Sign off rollback", async minutes => {
            show(await request(target + "/rollback", { method: "POST", body: JSON.stringify({ minutes }), redirect: "error" }));
          }), button("Cancel rollback review", () => inspect(id), true));
        header.after(review);
      }));
    }
  }

  async function recent(before) {
    const params = new URLSearchParams({ limit: "10" });
    if (before) params.set("before", before);
    const data = await request(path + "?" + params);
    if (!before) {
      inspecting = "";
      body.replaceChildren(node("h3", "Recent releases"));
    }
    body.querySelector(".older")?.remove();
    if (!data.items.length) body.append(node("p", "No releases have been signed yet."));
    for (const release of data.items) {
      const row = node("article"), state = release.applied_at ? "Applied"
        : Date.parse(release.expires_at) <= Date.now() ? "Expired" : release.review_required ? "Review required" : "Signed";
      row.append(node("p", state + (release.rollback_of ? " rollback" : " release") + " / " +
          release.seats + (release.seats === 1 ? " seat" : " seats") + " / " + date(release.approved_at)),
        button("Inspect " + release.id.slice(0, 12), () => inspect(release.id), true));
      body.append(row);
    }
    if (data.next_before) {
      const older = button("Earlier releases", () => recent(data.next_before), true);
      older.classList.add("older");
      body.append(older);
    }
  }

  navigation.append(button("Select seats", choose), button("Release history", () => recent(), true));
  section.ontoggle = () => {
    if (section.open && inspecting !== null) run(() => inspecting ? inspect(inspecting) : recent());
  };
}
