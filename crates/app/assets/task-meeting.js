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
    } else if (!visit && !data.promise && !data.retained?.items.length) section.hidden = true;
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
    if (data.retained) evidence(data);
  }

  async function recordEvidence(visit, action, payload) {
    if (!visible() || pending.has(task.id)) return;
    clearTimeout(timer);
    ++sequence;
    display("Meeting evidence");
    notice.textContent = "Saving…";
    notice.focus();
    const request = {id:visit, evidence:true};
    pending.set(task.id, request);
    request.saving = api(path + "/" + visit + "/evidence" + action, payload === null
      ? {method:"DELETE"} : {method:"POST", body:JSON.stringify(payload)})
      .catch(() => { request.unknown = true; });
    await request.saving;
    request.saving = null;
    if (visible()) load(true);
  }

  function evidence(data) {
    const {offer, frames, items} = data.retained;
    const {visit} = data;
    if (offer && offer === visit?.id && visit.status === "pending") {
      const detail = node("details", "", "meeting-evidence");
      const lifetime = node("select");
      lifetime.append(new Option("1 hour",3600),new Option("1 day",86400),new Option("7 days",604800));
      const label = node("label", "Retain meeting evidence for");
      label.append(lifetime);
      const slides = node("input");
      slides.type = "checkbox";
      const permit = node("label", "", "frame-permit");
      permit.append(slides, "Allow the approving person to add individual presentation frames");
      detail.append(node("summary", "Keep searchable meeting evidence"),
        node("p", "Off by default. Keep up to 512 encrypted moments for owners and administrators with task access. No audio is saved."), label);
      if (frames) detail.append(permit);
      detail.append(actions(button("Approve retention", () => recordEvidence(visit.id, "", {
        task_revision:task.revision, seat_id:task.seat_id, role_digest:data.role_digest, origin:visit.origin,
        room:visit.room, seconds:Number(lifetime.value), allow_frames:frames && slides.checked
      }))));
      body.append(detail);
    }
    for (const grant of items) {
      const id = grant.visit_id, end = new Date(grant.expires_at);
      const detail = node("details", "", "meeting-evidence"), results = node("div");
      const form = node("form"), label = node("label", "Search the transcript and captions"), query = node("input");
      query.type = "search";
      query.autocomplete = "off";
      query.spellcheck = false;
      query.maxLength = 256;
      label.append(query);
      const find = node("button", "Search moments", "secondary");
      find.type = "submit";
      form.append(label,find);
      const status = node("small");
      status.setAttribute("role","status");
      const until = end.toLocaleString(undefined,{dateStyle:"medium",timeStyle:"short"});
      detail.append(node("summary", "Meeting evidence · expires " + until),
        node("small", "Recorded statements are unverified. A microphone identifies a connection, not a speaker."),
        form, status, results);
      let search = 0;
      const fresh = ticket => visible() && detail.isConnected && detail.open && ticket === search && Date.now() < end;
      function clear() {
        ++search;
        results.replaceChildren();
        detail.querySelectorAll("details[open]").forEach(item => { item.open = false; });
        query.value = status.textContent = "";
      }
      detail.ontoggle = () => { if (!detail.open) clear(); };
      async function read(term, after = null) {
        const ticket = ++search;
        if (!fresh(ticket)) return;
        results.replaceChildren();
        status.textContent = "Checking access…";
        try {
          const reply = await api(path + "/" + id + "/evidence/search", {
            method:"POST", body:JSON.stringify({query:term,after})
          });
          if (!fresh(ticket) || reply.retention.visit_id !== id) return;
          status.textContent = reply.items.length ? "" : "No matching moments.";
          if (reply.decision) {
            const d = reply.decision;
            const flow = node("div", "", "meeting-promise");
            flow.append(node("strong", "Written follow-up · " + d.commitment_state),
              node("span",data.worker + " · due " + new Date(d.due_at).toLocaleString()),
              node("small", "Accepted " + new Date(d.accepted_at).toLocaleString()),
              node("small",d.verified_outcome ? "Outcome verified against an independent observation."
                : "Waiting for verified external evidence and a reviewed outcome."));
            for (const receipt of d.receipts) {
              flow.append(node("small",receipt.capability + " · receipt " + receipt.receipt_id));
            }
            flow.append(button("Review follow-up", () => open(d.follow_up), "quiet"));
            results.append(flow);
          }
          for (const item of reply.items) {
            const row = node("article");
            const minutes = Math.floor(item.offset_ms / 60000), seconds = Math.floor(item.offset_ms / 1000) % 60;
            const source = item.attribution === "microphone" ? "Microphone " + item.participant
              : item.attribution === "overlap" ? "Overlapping speech · speaker uncertain"
              : item.attribution === "presentation" ? "Presentation frame" : "Speaker unknown";
            const stamp = node("time", minutes + ":" + String(seconds).padStart(2,"0") + " · " + source);
            stamp.dateTime = item.captured_at;
            stamp.title = new Date(item.captured_at).toLocaleString();
            row.append(stamp,node("p",item.text));
            if (item.grayscale && reply.retention.allow_frames) row.append(renderFrame(item, node));
            if (reply.decision?.moment_id === item.id) row.append(node("strong", "Accepted decision"));
            else if (reply.retention.can_decide && !reply.decision) {
              const confirm = node("details");
              confirm.append(node("summary","Review follow-up"),
                node("p",data.promise?.visit_id === id ? "Link this moment to the existing written update. Its deadline stays the same."
                  : "Assign " + data.worker + " one written update for review within 24 hours. No meeting text is shared. Nothing is sent."),
                button("Accept written follow-up", () => recordEvidence(id, "/decision", {
                  task_revision:task.revision, seat_id:task.seat_id, moment_id:item.id, prepare_written_update:true
                })));
              row.append(confirm);
            }
            results.append(row);
          }
          if (reply.next_after) results.append(button("Next moments", () => read(term,reply.next_after)));
        } catch {
          if (!fresh(ticket)) return;
          results.replaceChildren();
          status.textContent = "Meeting evidence is no longer available. Check status.";
        }
      }
      form.onsubmit = event => { event.preventDefault(); read(query.value); };
      query.oninput = () => { ++search; results.replaceChildren(); status.textContent = ""; };
      if (grant.can_attach) detail.append(frameAttachment(node,button,
        frame => recordEvidence(id,"/frame",{...frame,task_revision:task.revision})));
      const remove = node("details");
      remove.append(node("summary","Withdraw evidence"),
        node("p","Delete the retained text, frames and source links. Any accepted commitment remains assigned."),
        button("Delete retained evidence", () => recordEvidence(id,"",null),"secondary revoke"));
      detail.append(remove);
      body.append(detail);
      expireEvidence(new WeakRef(detail),end);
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
      if (valid()) {
        const retained = await api("/tasks/" + encodeURIComponent(task.id) + "/meeting-evidence").catch(() => null);
        if (retained && retained.task_id === task.id && retained.seat_id === task.seat_id &&
            retained.task_revision === task.revision) data.retained = retained;
      }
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
        if (write.evidence) {
          notice.textContent = write.unknown ? "The change wasn’t confirmed. Check meeting evidence before trying again."
            : "Meeting evidence updated.";
        } else if (write.promise) {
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

// An expiry timer must not keep an old panel's private text alive after navigation.
function expireEvidence(reference, end) {
  const detail = reference.deref();
  if (!detail?.isConnected) return;
  if (Date.now() < end) {
    setTimeout(() => expireEvidence(reference,end),Math.min(2147483647,end - Date.now()));
    return;
  }
  detail.replaceChildren();
  detail.remove();
}

// Render bounded grayscale pixels only. No active documents, URLs, image
// metadata or original presentation files reach the server.
function renderFrame(item, node) {
  const bytes = atob(item.grayscale);
  if (bytes.length !== 128 * 72) throw new Error("Invalid frame");
  const canvas = node("canvas");
  canvas.width = 128;
  canvas.height = 72;
  canvas.setAttribute("role","img");
  canvas.setAttribute("aria-label", item.text);
  const context = canvas.getContext("2d");
  const image = context.createImageData(128,72);
  for (let i = 0; i < bytes.length; ++i) {
    image.data.fill(bytes.charCodeAt(i), i * 4, i * 4 + 3);
    image.data[i * 4 + 3] = 255;
  }
  context.putImageData(image,0,0);
  return canvas;
}

function frameAttachment(node,button,send) {
  const details = node("details"), choice = node("input"), preview = node("div");
  const name = node("label","Describe this frame"), caption = node("input");
  caption.maxLength = 200;
  caption.autocomplete = "off";
  caption.spellcheck = false;
  name.append(caption);
  const select = node("label","Choose a PNG or JPEG, up to 4 MB");
  choice.type = "file";
  choice.accept = "image/png,image/jpeg";
  select.append(choice);
  let turn = 0, frame;
  const attach = button("Attach this frame", () => {
    if (frame && caption.value.trim()) send({id:crypto.randomUUID(),caption:caption.value.trim(),grayscale:frame});
  });
  const ready = () => { attach.disabled = !frame || !caption.value.trim(); };
  caption.oninput = ready;
  choice.onchange = async () => {
    const selected = ++turn;
    preview.replaceChildren();
    frame = null;
    ready();
    const file = choice.files[0];
    if (!file) return;
    let bitmap;
    try {
      if (!["image/png","image/jpeg"].includes(file.type) || file.size > 4000000) throw new Error();
      bitmap = await createImageBitmap(file);
      if (selected !== turn || !details.isConnected || !details.open) return;
      const canvas = node("canvas");
      canvas.width = 128;
      canvas.height = 72;
      const context = canvas.getContext("2d");
      const scale = Math.min(128 / bitmap.width, 72 / bitmap.height);
      const w = bitmap.width * scale, h = bitmap.height * scale;
      context.drawImage(bitmap,(128 - w) / 2,(72 - h) / 2,w,h);
      const rgba = context.getImageData(0,0,128,72).data;
      const bytes = new Uint8Array(128 * 72);
      for (let i = 0; i < bytes.length; ++i) {
        bytes[i] = Math.round(.299 * rgba[4*i] + .587 * rgba[4*i+1] + .114 * rgba[4*i+2]);
      }
      frame = btoa(String.fromCharCode(...bytes));
      preview.append(renderFrame({grayscale:frame,text:"Preview of the selected frame"},node));
      ready();
    } catch {
      if (selected === turn) preview.textContent = "Choose a smaller PNG or JPEG image.";
    } finally {
      bitmap?.close();
    }
  };
  details.ontoggle = () => {
    if (details.open) return;
    ++turn;
    frame = null;
    preview.replaceChildren();
    caption.value = choice.value = "";
    ready();
  };
  ready();
  details.append(node("summary","Add a presentation frame"),
    node("p","Only the grayscale preview and caption are retained. Check both before attaching."),
    select,preview,name,attach);
  return details;
}
