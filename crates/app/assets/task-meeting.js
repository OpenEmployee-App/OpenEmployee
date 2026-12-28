const labels = {
  pending: "Awaiting host", active: "Access active", blocked: "Access on hold",
  revoked: "Revoked", ended: "Ended", expired: "Expired"
};
const openVisit = visit => ["pending", "active", "blocked"].includes(visit?.status);
const audio = ({listen, speak}) => speak
  ? (listen ? "Listen and introduce" : "Introduction only") : "Listen only";
const duration = seconds => seconds % 60 ? seconds + " sec" : seconds / 60 + " min";
const transcript = value => value ? duration(value) + " maximum" : "Off";

export function taskMeeting({api, node, icon, current, task, pending, open, refresh}) {
  const path = "/tasks/" + encodeURIComponent(task.id) + "/meetings";
  const section = node("section", "", "task-meeting");
  const bar = node("div", "", "visit-bar"), heading = node("h4");
  const body = node("div", "", "visit-body"), notice = node("p", "", "notice");
  section.hidden = true;
  section.setAttribute("aria-label", "Meeting attendance");
  notice.setAttribute("role", "status");
  notice.tabIndex = heading.tabIndex = -1;
  section.append(bar, body, notice);
  let sequence = 0, timer, snapshot = "";
  const visible = () => section.isConnected && current();

  function button(label, run, style = "secondary") {
    const item = node("button", label, style);
    item.type = "button";
    item.onclick = () => {
      if (visible() && item.isConnected && !pending.get(task.id)?.saving) run();
    };
    return item;
  }

  function actions(...items) {
    const row = node("div", "", "visit-actions");
    row.append(...items);
    return row;
  }

  function display(name, state = "") {
    section.hidden = false;
    section.toggleAttribute("data-reserved", task.state === "queued" &&
      ["pending", "active", "blocked"].includes(state));
    body.replaceChildren();
    notice.textContent = "";
    notice.classList.remove("error");
    heading.replaceChildren(icon("commitments"), name);
    bar.replaceChildren(heading);
    if (state) {
      const badge = node("span", labels[state], "badge");
      badge.dataset.state = state;
      bar.append(badge);
    }
  }

  function facts(worker, grant) {
    const list = node("dl");
    const rows = [["Worker",worker], ["Room", grant.room], ["Server", grant.origin],
      ["Time limit", duration(grant.seconds)], ["Audio", audio(grant)],
      ["Transcript", transcript(grant.transcript_seconds)]];
    if (grant.expires_at && openVisit(grant)) {
      rows.push(["Expires", new Date(grant.expires_at).toLocaleString(undefined,
        {month:"short",day:"numeric",hour:"numeric",minute:"2-digit",second:"2-digit"})]);
    }
    for (const [label, value] of rows) list.append(node("dt", label),node("dd", value));
    return list;
  }

  function show(data) {
    const {visit, options, worker} = data;
    display("Meeting attendance", visit?.status);
    if (openVisit(visit)) {
      body.append(facts(worker,visit));
      if (visit.status === "pending") body.append(node("small", "Give the visit ID to the meeting host to start."));
      if (visit.status === "blocked") body.append(node("small", "The original approval is no longer valid."));
      const copy = button("Copy visit ID", async () => {
        try {
          await navigator.clipboard.writeText(visit.id);
          if (visible() && copy.isConnected) notice.textContent = "Visit ID copied.";
        } catch {
          if (visible() && copy.isConnected) notice.textContent = "Visit ID: " + visit.id;
        }
      }, "quiet");
      const controls = actions(copy);
      if (data.promise_offer) controls.append(button("Add a promise", () => propose(data)));
      controls.append(button("Revoke access", () => save(visit, true), "secondary revoke"));
      body.append(controls);
    } else if (options) {
      bar.append(button("Set up visit", () => edit(data), "quiet"));
    } else if (!visit && !data.promise) section.hidden = true;
    if (data.promise) {
      const promise = data.promise;
      const status = {
        approved: "Approved for this visit",
        uncertain: "Delivery unconfirmed. Do not repeat.",
        held: "Not spoken.",
        submitted: "Audio sent. Receipt unconfirmed."
      }[promise.status];
      const proof = node("div", "", "meeting-promise");
      const due = new Date(promise.due_at).toLocaleString(undefined,{dateStyle:"medium",timeStyle:"short"});
      proof.append(node("strong", promise.fulfilled ? "Written update · Fulfilled" : "Written update"),
        node("span", "Audio: " + status),
        node("small", promise.recipient + " · " + promise.room + (promise.fulfilled ? " · Deadline " : " · Due ") + due),
        button("Open follow-up", () => open(promise.follow_up), "quiet"));
      body.append(proof);
    }
  }

  function propose(data, previous = "") {
    const {worker, visit, promise_offer:words} = data;
    display("Written follow-up",visit.status);
    const form = node("form"), label = node("label","Recipient’s LiveKit identity"), input = node("input");
    input.required = true;
    input.autocomplete = "off";
    input.spellcheck = false;
    input.maxLength = 128;
    input.value = previous;
    input.oninput = () => input.setCustomValidity("");
    label.append(input);
    const review = node("button","Review promise");
    review.type = "submit";
    form.append(label,node("small","Only this person may be in the room with " + worker + ". Verify their identity with the host."),
      actions(button("Cancel",()=>show(data),"quiet"),review));
    body.append(form);
    input.focus();
    form.onsubmit = event => {
      event.preventDefault();
      if (!visible() || !form.isConnected) return;
      const recipient = input.value;
      if (!/^[A-Za-z0-9][A-Za-z0-9@._:-]{0,127}$/.test(recipient)) {
        input.setCustomValidity("Enter one exact LiveKit identity without spaces.");
        input.reportValidity();
        return;
      }
      display("Review promise",visit.status);
      const list = node("dl");
      for (const [name,value] of [["Worker",worker],["Recipient",recipient],["Room",visit.room],["Server",visit.origin]]) {
        list.append(node("dt",name),node("dd",value));
      }
      const approval = {seat_id:task.seat_id, task_revision:task.revision, role_digest:data.role_digest,
        origin:visit.origin, room:visit.room, recipient, words};
      body.append(list,node("blockquote",words),
        node("small","Approval assigns a draft to " + worker + " immediately. It stays due in 24 hours even if the call ends."),
        actions(button("Edit",()=>propose(data,recipient),"quiet"),
          button("Approve promise",()=>save(visit,false,approval),"")));
      heading.focus();
    };
  }

  function edit(data, previous) {
    display("Meeting attendance");
    const {options,worker} = data;
    const form = node("form"), fields = node("fieldset");
    const room = node("input");
    room.required = true;
    room.maxLength = 128;
    room.autocomplete = "off";
    room.placeholder = "Room name";
    room.value = previous?.room || "";
    room.oninput = () => room.setCustomValidity("");
    function field(name, input) {
      const label = node("label", name);
      label.append(input);
      fields.append(label);
    }
    function choice(name, entries, selected) {
      const select = node("select");
      for (const [value, label] of entries) select.add(new Option(label, value));
      if (selected != null) select.value = String(selected);
      field(name,select);
      return select;
    }
    field("Room", room);
    const limit = choice("Time limit", [5,10,15,30,45,60].map(n => [n*60,n + " min"]), previous?.seconds || 900);
    const modes = [];
    if (options.listen) modes.push(["listen","Listen only"]);
    if (options.listen && options.speak) modes.push(["both","Listen and introduce"]);
    if (options.speak) modes.push(["speak","Introduction only"]);
    const mode = choice("Audio", modes, previous ? previous.speak
      ? previous.listen ? "both" : "speak" : "listen" : null);
    const retention = options.transcribe && choice("Keep transcript",
      [[0,"Off"],[30,"30 sec"],[60,"1 min"],[300,"5 min"]], previous?.transcript_seconds);
    const note = node("small");
    mode.onchange = () => {
      if (retention) {
        retention.disabled = mode.value === "speak";
        if (retention.disabled) retention.value = "0";
      }
      note.textContent = mode.value === "listen" ? ""
        : "This visit allows only the introduction: “Hello. I am an AI employee.”";
    };
    mode.onchange();
    const review = node("button", "Review visit");
    review.type = "submit";
    form.append(fields, note, actions(button("Cancel", () => {
      show(data);
      bar.querySelector("button")?.focus();
    }, "quiet"), review));
    form.onsubmit = event => {
      event.preventDefault();
      if (!visible() || !form.isConnected) return;
      if (room.value !== room.value.trim() || !/^[A-Za-z0-9._ -]+$/.test(room.value)) {
        room.setCustomValidity("Use letters, numbers, dots, hyphens, underscores or spaces between words.");
        room.reportValidity();
        return;
      }
      const grant = {id:previous?.id || crypto.randomUUID(), seat_id:task.seat_id, task_revision:task.revision,
        role_digest:data.role_digest, origin:options.origin, room:room.value,
        seconds:Number(limit.value), listen:mode.value !== "speak", speak:mode.value !== "listen",
        present:false, transcript_seconds:retention ? Number(retention.value) : 0};
      display("Review meeting visit");
      body.append(facts(worker, grant), node("small","The time limit starts on approval. A host must start the visit."));
      if (grant.speak) body.append(node("small", note.textContent));
      body.append(actions(button("Edit", () => edit(data, grant), "quiet"),
        button("Approve visit", () => save(grant, false), "")));
      heading.focus();
    };
    body.append(form);
    room.focus();
  }

  function issue(text, denied = false) {
    const focus = section.contains(document.activeElement);
    display("Meeting attendance");
    notice.textContent = text;
    notice.classList.add("error");
    body.append(actions(denied ? button("Refresh task", refresh)
      : button("Check status", () => load(true))));
    if (focus) notice.focus();
  }

  async function save(grant, revoke, promise = null) {
    if (!visible() || pending.get(task.id)?.saving) return;
    clearTimeout(timer);
    sequence++;
    display("Meeting attendance");
    notice.textContent = revoke ? "Revoking access…" : "Saving approval…";
    notice.focus();
    const write = {id:grant.id, revoke, grant, promise};
    pending.set(task.id, write);
    const send = promise ? api(path + "/" + encodeURIComponent(grant.id) + "/promise",
      {method:"POST",body:JSON.stringify(promise)})
      : revoke ? api(path + "/" + encodeURIComponent(grant.id), {method:"DELETE"})
      : api(path, {method:"POST",body:JSON.stringify(grant)});
    write.saving = send.catch(error => { write.status = error.status || 0; });
    await write.saving;
    write.saving = null;
    if (visible()) load(true);
  }

  async function load(focus = false) {
    if (!visible()) return;
    clearTimeout(timer);
    const ticket = ++sequence, write = pending.get(task.id);
    const valid = () => visible() && sequence === ticket;
    if (write?.saving) await write.saving;
    if (!valid()) return;
    let data;
    try {
      data = await api(path);
    } catch (error) {
      if (!valid()) return;
      if ([401,403,404].includes(error.status)) {
        pending.delete(task.id);
        issue("Your access to this meeting changed.", true);
      } else {
        issue("Meeting status is unconfirmed. Check again before making a change.");
      }
      return;
    }
    if (!valid()) return;
    if (data.task_id !== task.id || data.seat_id !== task.seat_id || data.revision !== task.revision) {
      pending.delete(task.id);
      issue("The task changed. Refresh to check the current assignment.", true);
      return;
    }
    const signature = JSON.stringify(data);
    if (focus || write || signature !== snapshot) {
      const restore = focus || section.contains(document.activeElement);
      snapshot = signature;
      if (write) pending.delete(task.id);
      show(data);
      if (write) {
        const same = data.visit?.id === write.id;
        const unknown = !write.status || write.status >= 500;
        if (write.promise) {
          if (data.promise?.visit_id !== write.id || data.promise.recipient !== write.promise.recipient ||
              data.promise.words !== write.promise.words) {
            notice.textContent = "Promise not confirmed. Check the latest meeting before making another change.";
            notice.classList.add("error");
          }
        } else if (!write.revoke && !same && unknown && data.options &&
            data.role_digest === write.grant.role_digest && data.options.origin === write.grant.origin) {
          // Do not mint another ID after losing the response. Even if the
          // first POST is still committing, the same permit can only win once.
          pending.set(task.id, write);
          bar.replaceChildren(heading);
          body.append(actions(button("Check status", () => load(true)),
            button("Review again", () => edit(data, write.grant))));
          notice.textContent = "Approval hasn’t been confirmed.";
        } else if (!same || (write.revoke && openVisit(data.visit))) {
          notice.textContent = "The change wasn’t confirmed. Check the current meeting details.";
          notice.classList.add("error");
        } else if (write.revoke) {
          notice.textContent = "Meeting access revoked.";
        }
      }
      if (restore && !section.hidden) (notice.textContent ? notice : heading).focus();
    }
    // A write, task change, drawer close or sign-out invalidates this read.
    if (valid() && !section.hidden && !pending.has(task.id)) {
      timer = setTimeout(() => load(), openVisit(data.visit) ? 3000 : 10000);
    }
  }

  queueMicrotask(() => load());
  return section;
}
