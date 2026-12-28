import { fileSharing } from "./file-sharing.js";

// A buffered response cannot inherit a replacement team appointment.
async function readRevision(api, file, endpoint, current) {
  let grant;
  const data = await api(endpoint, {}, headers => { grant = headers.get("X-OpenEmployee-File-Grant"); });
  if (!current()) return;
  if (!grant) throw new Error("File access could not be confirmed. Open the file again.");
  await api("/artifacts/" + file.id, {method:"HEAD", headers:{
    "If-Match":'"' + file.sha256 + '"', "X-OpenEmployee-File-Grant":grant
  }});
  if (current()) return data;
}

function saveFile(node,file,bytes) {
  if (!(bytes instanceof ArrayBuffer) || bytes.byteLength !== file.byte_count) {
    throw new Error("The file was incomplete. Try downloading it again.");
  }
  const link = node("a");
  link.href = URL.createObjectURL(new Blob([bytes], { type:"application/octet-stream" }));
  link.download = file.label;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 30000);
}

function fileIdentity(node,file) {
  const identity = node("div","","result-file-identity");
  const name = node("strong",file.label);
  name.dir = "auto";
  identity.append(name,node("small",file.byte_count.toLocaleString() + " bytes / Revision " +
    file.sha256.slice(0,12)),node("small","Expires " + new Date(file.expires_at).toLocaleString()));
  return identity;
}

export function sharedFile({api,node,current,file}) {
  const result = node("section","","shared-result result-file");
  result.setAttribute("aria-label","Shared file");
  const status = node("p");
  status.setAttribute("role","status");
  const save = node("button","Download shared file","secondary");
  save.type = "button";
  save.onclick = async () => {
    if (!current() || save.disabled) return;
    save.disabled = true;
    status.textContent = "Checking file...";
    const path = "/artifacts/" + file.id;
    try {
      const bytes = await readRevision(api,file,path,current);
      if (bytes === undefined || !current()) return;
      saveFile(node,file,bytes);
      status.textContent = "Download started.";
    } catch (error) {
      if (!current()) return;
      if ([401,403,404,412].includes(error.status)) {
        status.textContent = "This file is no longer available.";
        result.replaceChildren(status);
      } else status.textContent = "The download could not be verified. Try again.";
    } finally { save.disabled = false; }
  };
  result.append(node("h4","Shared file"),fileIdentity(node,file),save,status);
  const app = {slack:"Slack",teams:"Teams"}[file.destination];
  if (app) {
    const notice = {queued:"Notification queued.",reserved:"Checking the private conversation.",
      sending:"Sending the notification.",verified:"Notification accepted.",
      uncertain:"Delivery unconfirmed. Check the conversation before sending anything else.",
      blocked:"Notification blocked. The file is available here."};
    result.append(node("small",app + ": " + (notice[file.notification] || "Check notification status.")));
  }
  return result;
}

export function resultPicker({api,node,current,files,task,label,field,verify}) {
  const box = node("div","","result-file-picker");
  const choose = node("button","Choose a published file","quiet");
  const status = node("p");
  choose.type = "button";
  status.setAttribute("role","status");
  let busy = false, choice = null, locked = false;
  box.append(choose,status);
  choose.onclick = () => {
    if (!current() || locked || busy) return;
    if (field.value.trim()) {
      status.textContent = "Clear the message to share a file instead.";
      field.focus();
      return;
    }
    files.open = true;
    const help = files.querySelector(".result-file-help");
    if (help) help.hidden = false;
    const summary = files.querySelector("summary");
    summary.focus();
    summary.scrollIntoView({block:"nearest"});
    status.textContent = "";
  };
  function clear() {
    if (locked || busy) return;
    choice = null;
    status.textContent = "";
    label.hidden = false;
    verify.textContent = "Verify outcome";
    box.replaceChildren(choose,status);
    verify.after(box);
    choose.focus();
  }
  async function select(file,visible) {
    if (!current() || locked || busy) return;
    if (field.value.trim()) throw new Error("Clear the result message to select a file instead.");
    busy = field.readOnly = verify.disabled = true;
    try {
      const path = "/tasks/" + task.id + "/result-files/" + file.id;
      const item = await api(path);
      if (!current() || !visible()) return;
      if (item.task_id !== task.id || item.revision !== task.revision || item.revision_id !== file.id ||
          item.sha256 !== file.sha256 || item.label !== file.label || item.byte_count !== file.byte_count ||
          !item.approval_digest) throw new Error("The task or revision changed. Refresh and review it again.");
      try {
        await api(path,{method:"HEAD",headers:{"If-Match":'"' + item.approval_digest + '"'}});
      } catch (error) {
        if ([403,404,412].includes(error.status)) {
          throw new Error("Sharing details changed. Review this file again.");
        }
        throw error;
      }
      if (!current() || !visible()) return;
      choice = {revision_id:file.id,sha256:file.sha256,approval_digest:item.approval_digest};
      const app = {slack:"Slack",teams:"Teams"}[item.destination];
      const recipient = node("h4","Share with " + item.recipient);
      recipient.tabIndex = -1;
      const remove = node("button","Remove file","quiet");
      remove.type = "button";
      remove.onclick = clear;
      label.hidden = true;
      verify.textContent = "Verify and share file";
      verify.before(box);
      box.replaceChildren(recipient,fileIdentity(node,item),node("p",app
        ? "Send a private " + app + " notification linking to " + item.desk_url + "."
        : "Available in the Work Desk only. No notification will be sent."),remove);
      recipient.focus();
    } finally {
      busy = field.readOnly = verify.disabled = false;
    }
  }
  return {box,select, lock() {
    locked = true;
    box.querySelectorAll("button").forEach(button => { button.disabled = true; });
    return choice;
  }};
}

export function taskFiles({ api, node, task, reviewer, reload, chooseResult }) {
  const section = node("details", "", "task-files");
  const status = node("p"), list = node("ul", "", "entries"), upload = node("form");
  const more = node("button", "Older revisions", "secondary");
  status.setAttribute("role", "status");
  const answer = node("div", "", "review-answer"), path = "/tasks/" + task.id + "/document-review";
  const specialist = node("div"), binding = "/seats/" + task.seat_id + "/vision-specialist";
  section.append(node("summary", "Task files"), status, answer, specialist, upload, list, more);
  if (chooseResult) {
    const help = node("p","Choose Use for outcome on a revision published to Team and requester.","result-file-help");
    help.hidden = true;
    status.after(help);
  }
  let generation = 0;
  let expiry, activeReview, canAsk, vision;
  const report = error => { status.textContent = error.message; };

  function displayReview(review) {
    clearTimeout(expiry);
    activeReview = review;
    answer.replaceChildren();
    if (!review) return;
    const refresh = node("button", "Refresh answer", "secondary");
    const revoke = node("button", "Revoke access", "secondary");
    refresh.type = revoke.type = "button";
    refresh.onclick = () => reload().catch(report);
    revoke.onclick = async () => {
      if (!confirm("Revoke access to this revision and clear the private answer?")) return;
      revoke.disabled = true;
      try {
        await api(path + "/" + review.id, { method: "DELETE" });
        displayReview(null);
        await reload();
      } catch (error) { report(error); revoke.disabled = false; }
    };
    const expires = new Date(review.expires_at);
    answer.append(node("strong", "Private file review"), node("p", review.question),
      node("p", "Available until " + expires.toLocaleString()));
    if (review.report) answer.append(node("pre", review.report));
    else answer.append(node("p", task.state === "waiting" ? "No answer was recorded. Check the file and permissions." : "Waiting for an answer."), refresh);
    answer.append(revoke);
    expiry = setTimeout(() => {
      displayReview(null);
      if (section.isConnected && section.open) load().catch(report);
    }, Math.max(0, expires - Date.now()));
  }

  function showSpecialist(options) {
    specialist.replaceChildren();
    vision = options?.choices.find(item => item.id === options.selected);
    if (!options?.manage) return;
    const details = node("details"), form = node("form"), field = node("label", "Image specialist for this seat");
    const picker = node("select"), save = node("button", "Set specialist");
    picker.append(new Option("No specialist", ""), ...options.choices.map(item => new Option(item.label, item.id)));
    if (vision) picker.value = vision.id;
    field.append(picker);
    details.append(node("summary", "Image specialist"), form);
    form.append(field);
    if (!options.choices.length) form.append(node("p", "No eligible profiles. Check the model's source permissions and run the JSON and image checks."));
    if (options.selected && !vision) form.append(node("p", "The current specialist is unavailable. Remove it or choose a verified profile."));
    picker.onchange = () => {
      save.textContent = picker.value ? "Set specialist" : "Remove specialist";
      save.disabled = picker.value === (options.selected || "");
    };
    picker.onchange();
    form.append(save);
    form.onsubmit = async event => {
      event.preventDefault();
      if (save.disabled || !confirm("Change the image specialist for this seat? Pending reviews and approvals will need to be checked again.")) return;
      save.disabled = true;
      try {
        await api(binding, picker.value ? { method: "POST", body: JSON.stringify({ profile_id: picker.value }) } : { method: "DELETE" });
        await reload();
      } catch (error) { report(error); save.disabled = false; }
    };
    specialist.append(details);
  }

  function ask(file, image, name) {
    const details = node("details"), form = node("form");
    const prompt = node("textarea"), duration = node("input");
    const question = node("label", "Question for the agent-worker");
    const minutes = node("label", "Access in minutes");
    prompt.required = duration.required = true;
    prompt.rows = 3;
    prompt.maxLength = 2000;
    duration.type = "number";
    duration.min = 1;
    duration.max = 1440;
    duration.value = 30;
    question.append(prompt);
    minutes.append(duration);
    const send = node("button", "Start private review");
    const recipient = image ? "the visible pixels and your question to " + image.label : "this revision's text preview and your question to the assigned model";
    form.append(node("p", "Send " + recipient + ". Only reviewers can read the answer."),
      question, minutes, send);
    form.onsubmit = async event => {
      event.preventDefault();
      send.disabled = true;
      try {
        await api(path, { method: "POST", body: JSON.stringify({
          revision: task.revision, revision_id: file.id, question: prompt.value.trim(), minutes: duration.valueAsNumber, specialist_id: image?.id
        }) });
        await reload();
      } catch (error) { report(error); send.disabled = false; }
    };
    const summary = node("summary", "Ask about this revision");
    summary.setAttribute("aria-label","Ask about this revision: " + name);
    send.setAttribute("aria-label","Start private review: " + name);
    details.append(summary, form);
    return details;
  }

  function draftForm(prior, opener) {
    const label = node("label", prior ? "New revision of " + prior.label : "Add a private draft");
    const file = node("input"), send = node("button", "Upload draft");
    file.type = "file";
    file.required = true;
    label.append(file);
    upload.replaceChildren(label, send);
    if (prior) {
      const cancel = node("button", "Cancel revision", "secondary");
      cancel.type = "button";
      cancel.onclick = () => { draftForm(); opener.focus(); };
      upload.append(cancel);
      file.focus();
    }
    upload.onsubmit = async event => {
      event.preventDefault();
      const selected = file.files[0];
      if (!selected || !selected.size || selected.size > 16777216) {
        status.textContent = "Choose a nonempty file up to 16 MiB.";
        return;
      }
      const query = new URLSearchParams({ task: task.id, label: prior?.label || selected.name });
      if (prior) query.set("prior", prior.id);
      send.disabled = true;
      try {
        await api("/artifacts?" + query, { method: "POST", body: selected });
        await load();
        status.textContent = "Draft uploaded. Only reviewers can see it.";
      } catch (error) { report(error); send.disabled = false; }
    };
  }

  function row(file, ordinal) {
    const image = file.label.toLowerCase().endsWith(".png");
    const li = node("li"), preview = node(image ? "img" : "pre");
    const path = "/artifacts/" + file.id;
    const name = file.label + ", item " + ordinal;
    const visible = () => li.isConnected && section.open;
    // A buffered response may have been delayed in the browser after
    // the server finished sending it. Check access before rendering or saving.
    async function openRevision(endpoint) {
      try {
        return await readRevision(api,file,endpoint,visible);
      } catch (error) {
        if (!visible()) return;
        preview.hidden = true;
        preview.removeAttribute("src");
        preview.textContent = "";
        toggle.textContent = "Preview";
        toggle.setAttribute("aria-label","Preview: " + name);
        toggle.setAttribute("aria-expanded","false");
        if ([401,403,404,412].includes(error.status)) {
          li.remove();
          status.textContent = "This revision is no longer available. Reopen Task files to refresh.";
        } else {
          status.textContent = "Could not verify the complete file. Try again.";
        }
      }
    }
    const audience = { draft: "Private draft", team: "Team", requester: "Team and requester" };
    const title = node("h5", file.label);
    title.dir = "auto";
    li.append(title, node("span", audience[file.audience], "badge"),
      node("p", `${file.byte_count.toLocaleString()} bytes / ${file.sha256.slice(0, 12)} / Expires ${new Date(file.expires_at).toLocaleDateString()}`));
    function action(label, run) {
      const button = node("button", label);
      button.setAttribute("aria-label",label + ": " + name);
      button.type = "button";
      button.onclick = async () => {
        if (!visible() || button.getAttribute("aria-disabled") === "true") return;
        button.setAttribute("aria-disabled","true");
        try { await run(button); } catch (error) { if (visible()) report(error); }
        finally { button.removeAttribute("aria-disabled"); }
      };
      li.append(button);
      return button;
    }
    preview.id = "file-preview-" + ordinal;
    preview.hidden = true;
    preview.tabIndex = 0;
    if (!image) {
      preview.setAttribute("role","region");
      preview.setAttribute("aria-label","Text preview: " + name);
    }
    const toggle = action("Preview", async button => {
      if (!preview.hidden) {
        preview.hidden = true;
        preview.removeAttribute("src");
        preview.textContent = "";
        button.textContent = "Preview";
      } else {
        status.textContent = "Opening preview...";
        const value = await openRevision(path + "/preview");
        if (value === undefined || !visible()) return;
        if (image) {
          if (!value.image?.startsWith("data:image/png;base64,")) throw new Error("Image preview unavailable.");
          preview.src = value.image;
          preview.alt = "Image preview: " + name;
        } else preview.textContent = value;
        preview.hidden = false;
        button.textContent = "Hide preview";
      }
      button.setAttribute("aria-expanded", String(!preview.hidden));
      button.setAttribute("aria-label",button.textContent + ": " + name);
      status.textContent = preview.hidden ? "Preview closed." : "Preview ready. Press Tab to read it.";
    });
    toggle.setAttribute("aria-expanded","false");
    toggle.setAttribute("aria-controls",preview.id);
    li.append(preview);
    action("Download", async () => {
      const bytes = await openRevision(path);
      if (bytes === undefined || !visible()) return;
      saveFile(node,file,bytes);
    });
    if (reviewer && chooseResult && file.audience === "requester") {
      action("Use for outcome", () => chooseResult(file,visible));
    }
    if (reviewer) action("New revision", button => draftForm(file,button));
    if (reviewer && file.audience !== "draft") {
      li.append(fileSharing({ api, node, file, name, path, visible }));
    }
    if (reviewer && activeReview?.revision_id === file.id) li.append(node("span", "Selected for review", "badge"));
    if (reviewer && canAsk && !activeReview && file.seat_id === task.seat_id) {
      if (!image || vision) li.append(ask(file, image ? vision : null, name));
      else li.append(node("p", "A verified image specialist is required for PNG review."));
    }
    if (reviewer && file.audience === "draft") {
      const label = node("label", "Publish this revision to"), select = node("select");
      select.setAttribute("aria-label","Publish this revision to: " + name);
      select.append(new Option("Choose an audience", ""), new Option("Team", "team"),
        new Option("Team and requester", "requester"));
      label.append(select);
      li.append(node("br"), label);
      action("Publish revision", async () => {
        if (!select.value) { select.focus(); return; }
        const until = new Date(file.expires_at).toLocaleString();
        if (!confirm(`Publish ${file.label} to ${select.selectedOptions[0].text}?\nRevision ${file.sha256.slice(0, 12)} will stay shared until ${until}.`)) return;
        await api(path + "/publish", { method: "POST", body: JSON.stringify({ audience: select.value, expected_sha256: file.sha256 }) });
        await load();
        status.textContent = "File published.";
      });
    }
    return li;
  }

  async function load(cursor) {
    const current = ++generation;
    more.hidden = true;
    const suffix = cursor ? "?before=" + encodeURIComponent(cursor) : "";
    const [page, review, options] = await Promise.all([
      api(`/tasks/${task.id}/files${suffix}`), reviewer && !cursor ? api(path) : null,
      reviewer && !cursor ? api("/seats/" + task.seat_id + "/vision-options") : null
    ]);
    if (generation !== current) return;
    if (!cursor) {
      list.replaceChildren();
      upload.replaceChildren();
      displayReview(review);
      showSpecialist(options);
      canAsk = page.can_review_document;
      if (!page.enabled) { status.textContent = "File storage is not configured."; return; }
      if (reviewer) draftForm();
      status.textContent = page.items.length ? "" : "No files available.";
    }
    const offset = list.children.length;
    list.append(...page.items.map((file,i) => row(file,offset+i+1)));
    if (cursor) {
      status.textContent = page.items.length ? "Older revisions loaded." : "No older revisions.";
      const target = list.children[offset]?.querySelector("button") || section.querySelector("summary");
      target.focus();
    }
    more.hidden = !page.next_before;
    more.onclick = () => load(page.next_before).catch(report);
  }
  section.ontoggle = () => {
    if (section.open) load().catch(report);
    else { ++generation; displayReview(null); showSpecialist(null); list.replaceChildren(); upload.replaceChildren(); }
  };
  return section;
}
