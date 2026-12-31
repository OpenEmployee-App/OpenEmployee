export function mount({ panel, node, request, current, initial, requested, availability }) {
  if (!document.getElementById("interview-team-css")) {
    const sheet = node("link");
    sheet.rel = "stylesheet";
    sheet.id = "interview-team-css";
    sheet.href = "/assets/shared-interviews.css";
    document.head.append(sheet);
  }
  const area = node("details"), section = node("div"), message = node("p", "", "notice");
  const link = (title, callback) => {
    const button = node("button", title, "secondary");
    button.type = "button";
    button.onclick = callback;
    return button;
  };
  const field = (title, control) => {
    const label = node("label", title);
    label.append(control);
    return label;
  };
  const label = key => key.replaceAll("_", " ");
  const described = invite => {
    if (invite.permission === "question_expert") return "Selected questions only: "+invite.topics.map(label).join(", ");
    if (invite.permission === "subject_expert") return "Subject expert: "+invite.topics.map(label).join(", ")+" / Whole interview";
    return label(invite.permission);
  };
  const date = s => new Date(s).toLocaleString();
  message.setAttribute("role", "status");
  area.append(node("summary", "Shared role interviews"), message, section);
  panel.append(area);
  let generation = 0;
  const timers = new Set();
  let accessTimer, accessVersion = 0, openInterview;
  // The route can outlive a closed disclosure. Count only unexpired
  // invitations and never extend the server's access window with local time.
  function navigation(view, started) {
    clearTimeout(accessTimer);
    ++accessVersion;
    if (!view.items.length) {
      availability(false);
      return;
    }
    const last = Math.min(Date.parse(view.access_until),
      Math.max(...view.items.map(item => item.expires_at ? Date.parse(item.expires_at) : Infinity)));
    const end = started + last - Date.parse(view.checked_at);
    function check() {
      if (!current() || !panel.isConnected) return;
      const remaining = end - performance.now();
      availability(remaining > 0);
      if (remaining > 0) accessTimer = setTimeout(check, Math.min(remaining, 2147483647));
      else if (area.open) expired();
    }
    check();
  }
  async function refresh() {
    const ticket = ++accessVersion, started = performance.now();
    try {
      const view = await request();
      if (current() && ticket === accessVersion) {
        if (area.open && (!openInterview || !view.items.some(item =>
          item.id === openInterview.id && item.invitation_id === openInterview.invitation_id &&
          item.permission === openInterview.permission))) {
          index(view, started);
        } else navigation(view, started);
      }
    } catch (error) {
      if (current() && ticket === accessVersion && [401,402,403,404].includes(error.status)) {
        clearTimeout(accessTimer);
        clear();
        availability(false);
      }
    }
  }
  function clear() {
    openInterview = null;
    timers.forEach(clearTimeout);
    timers.clear();
    section.replaceChildren();
    section.inert = false;
    ++generation;
  }
  function live(version) {
    return current() && generation === version && area.open && panel.isConnected;
  }
  function deadline(ticket, requested, checked, until, callback) {
    // Use a duration from the server; a skewed client clock cannot extend access.
    const duration = Date.parse(until) - Date.parse(checked);
    function check() {
      if (!live(ticket)) return;
      const remaining = duration - (performance.now() - requested);
      if (!(remaining > 0)) return callback();
      timers.add(setTimeout(check, Math.min(remaining, 2147483647)));
    }
    check();
  }
  function expired() {
    clear();
    message.textContent = "This access period ended. Refresh to check your current permission.";
    section.append(link("Refresh interviews", list));
  }
  function problem(e, item) {
    clear();
    message.classList.add("error");
    message.textContent = e.status === 409 ? "Your change wasn't saved. The interview, invitation or review changed."
      : e.status === 422 ? "Check the fields and the current interview round."
      : e.status === 402 ? "Shared sessions require an active Enterprise license."
      : [403,404].includes(e.status) ? "The invitation, source access or permission is no longer available."
      : "Could not confirm this change. Refresh before trying again.";
    if (e.status === 409 && item) section.append(link("Open latest version", () => open(item)));
    section.append(link("Refresh interviews", list));
    if ([401,402,403,404].includes(e.status)) refresh();
  }
  function index(view, requested) {
    clear();
    navigation(view, requested);
    const items = view.items, ticket = generation;
    const boundary = items.reduce((end, item) =>
      item.expires_at && Date.parse(item.expires_at) < Date.parse(end) ? item.expires_at : end, view.access_until);
    deadline(ticket, requested, view.checked_at, boundary, expired);
    if (!live(ticket)) return;
    message.classList.remove("error");
    message.textContent = items.length ? "Open an interview to check its current sources and permissions."
      : "No invitations yet. Team owners can start a role interview in Role Studio.";
    section.append(link("Refresh interviews", list));
    for (const item of items) {
      const row = node("article", "", "shared-row");
      row.append(node("strong", item.title || "Interview " + item.id.slice(0,8)),
        node("span", described(item), "badge"),
        node("span", item.expires_at ? "Until " + date(item.expires_at) : "You own this interview"),
        link("Open interview", () => open(item)));
      section.append(row);
      if (item.revocable?.length) {
        const access = node("details");
        access.append(node("summary", "Remove access without opening this interview"));
        for (const invitation of item.revocable) {
          const line = node("div", "", "shared-row");
          line.append(node("strong", invitation.participant), node("span", described(invitation)),
            node("span", "Until " + date(invitation.expires_at)), link("Revoke", async () => {
              if (!live(ticket) || section.inert || !confirm("Revoke " + invitation.participant + "'s access?")) return;
              section.inert = true;
              try {
                await request("/" + item.id, {method:"POST",body:JSON.stringify({
                  revision:item.revision, request_id:crypto.randomUUID(), action:{kind:"revoke",invitation:invitation.id}
                })});
                if (live(ticket)) await list();
              } catch (e) { if (live(ticket)) problem(e); }
            }));
          access.append(line);
        }
        section.append(access);
      }
    }
  }
  async function list() {
    clear();
    const version = generation, requested = performance.now();
    message.textContent = "Checking interview access...";
    try {
      const result = await request();
      if (live(version)) index(result, requested);
    } catch (e) { if (live(version)) problem(e); }
  }
  async function open(item, saved = "") {
    clear();
    openInterview = {id:item.id,invitation_id:item.invitation_id,permission:item.permission};
    const version = generation, requested = performance.now();
    section.inert = true;
    message.textContent = "Checking access...";
    try {
      const view = await request("/" + item.id);
      if (!live(version)) return;
      clear();
      openInterview = {id:item.id,invitation_id:view.invitation_id,permission:view.permission};
      const ticket = generation;
      deadline(ticket, requested, view.checked_at, view.access_until, expired);
      if (live(ticket)) render(item, view, ticket, requested, saved);
    } catch (e) { if (live(version)) problem(e); }
  }
  function render(item, view, ticket, requested, saved) {
    const book = view.workbook, owner = view.permission === "editor";
    const author = owner || view.permission === "coauthor";
    const expert = view.permission === "subject_expert";
    const limited = view.permission === "question_expert";
    const editable = topic => author || (expert && view.topics?.includes(topic));
    const headline = node("h3", limited ? "Selected questions only" : book.setup.brief.title);
    headline.tabIndex = -1;
    const access = {editor:"Editor",coauthor:"Co-author",reviewer:"Reviewer",publisher:"Publisher",
      subject_expert:"Subject expert",question_expert:"Subject expert"}[view.permission];
    const byline = node("p", access + " · Version " + view.revision +
      (view.expires_at ? " · Access ends " + date(view.access_until) : ""), "interview-byline");
    section.append(link("All interviews", list), link("Refresh version", () => open(item)), headline, byline);
    headline.focus();
    message.classList.remove("error");
    message.textContent = saved;
    if (expert) {
      const scope = node("aside","","expert-scope");
      scope.append(node("strong","You can edit: "+view.topics.map(label).join(", ")),
        node("p","You can view the whole interview. Other topics are read-only."));
      section.append(scope);
    }
    async function submit(action) {
      if (!live(ticket) || section.inert) return;
      section.inert = true;
      message.textContent = "Saving...";
      try {
        const result = await request("/" + item.id, {method:"POST", body:JSON.stringify({
          request_id:crypto.randomUUID(), revision:view.revision, invitation_id:view.invitation_id, action
        })});
        const receipt = {invited:"Invitation sent.",revoked:"Access revoked.",answered:"Answers saved.",
          corrected:action.kind === "revise" ? "Guidance corrected." : "Answer corrected.",
          approved:"Review approved.",changes_requested:"Changes requested.",published:"Role published."};
        if (live(ticket)) await open(item, receipt[result.event] || "Changes saved.");
      } catch (e) { if (live(ticket)) problem(e, item); }
    }
    const block = title => {
      const box = node("details");
      box.append(node("summary", title));
      section.append(box);
      return box;
    };
    const form = (parent, title, callback) => {
      const element = node("form");
      const button = node("button", title);
      button.type = "submit";
      element.append(button);
      element.onsubmit = e => {e.preventDefault(); callback(element);};
      parent.append(element);
      return element;
    };
    if (limited) {
      const pending = [];
      const unanswered = node("div","","private-questions");
      for (const answer of view.questions) {
        const entry = node("article");
        entry.append(node("strong",label(answer.topic)),node("p",answer.question));
        if (!answer.pending && !answer.correctable) {
          if (answer.answer !== null) entry.append(node("p",answer.answer));
          entry.append(node("small",answer.answer === null ? "No answer requested yet." : "Ask the editor to reopen this answer."));
        } else {
          const text = node("textarea");
          Object.assign(text,{value:answer.answer || "",required:true,rows:3,maxLength:2400});
          const control = field("Answer for "+label(answer.topic),text);
          if (answer.pending) {
            pending.push([answer.topic,text]);
            entry.append(control);
            unanswered.append(entry);
            continue;
          }
          form(entry,"Update answer",()=>submit({kind:"answer",correct:true,
            answers:[{topic:answer.topic,answer:text.value.trim()}]})).prepend(control);
        }
        section.append(entry);
      }
      if (pending.length) form(section,"Save assigned answers",()=>submit({kind:"answer",
        answers:pending.map(([topic,control])=>({topic,answer:control.value.trim()}))})).prepend(unanswered);
      return;
    }
    if (owner) {
      const invites = block("Manage invitations");
      const person = node("input"), permission = node("select"), minutes = node("input");
      const picker = node("select");
      picker.add(new Option("Enter a company employee ID", ""));
      for (const employee of view.team) picker.add(new Option(employee.name + " / " + employee.id.slice(0,8), employee.id));
      Object.assign(person, {required:true,placeholder:"Company employee UUID",maxLength:36,
        pattern:"[a-fA-F0-9]{8}(-[a-fA-F0-9]{4}){3}-[a-fA-F0-9]{12}"});
      Object.assign(minutes,{type:"number",min:1,max:43200,required:true,value:90});
      for (const [id, text] of [["coauthor","Co-author"],["subject_expert","Subject expert (selected topics)"],["reviewer","Reviewer"],["publisher","Publisher (admin)"]])
        permission.add(new Option(text,id));
      const visibility = node("select");
      visibility.add(new Option("Whole interview","whole_interview"));
      visibility.add(new Option("Selected questions and answers only","selected_questions"));
      const sharing = field("What they can see",visibility);
      const scopeNote = node("p","","sharing-note");
      const topics = node("fieldset","","expert-topics");
      topics.append(node("legend","Topics this expert can edit"));
      const choices = ["responsibilities","outputs","recurrence","dependencies","relationships",
        "communication","exceptions","escalation"].map(topic=>{
        const input = node("input");
        Object.assign(input,{type:"checkbox",value:topic});
        const option = node("label");
        option.append(input,node("span",topic[0].toUpperCase()+topic.slice(1)));
        topics.append(option);
        return input;
      });
      const picked = () => choices.filter(input=>input.checked).map(input=>input.value);
      const add = form(invites,"Invite employee",()=>{
        const action = {kind:"invite",participant:person.value.trim(),permission:permission.value,minutes:Number(minutes.value)};
        if (permission.value === "subject_expert") {
          if (visibility.value === "selected_questions") action.permission = "question_expert";
          action.topics = picked();
          if (!action.topics.length) return;
        }
        submit(action);
      });
      add.prepend(field("Team member",picker),field("Employee ID",person),field("Permission",permission),sharing,scopeNote,topics,field("Minutes (1 to 43,200)",minutes));
      function scopeChanged() {
        topics.hidden = sharing.hidden = permission.value !== "subject_expert";
        scopeNote.textContent = !topics.hidden && visibility.value === "selected_questions"
          ? "Only these questions and their confirmed answers are shared. The brief, sources, handbook and history stay private."
          : "This person can see the whole brief, discussion and draft. Each source requires their own access.";
        add.querySelector("button").disabled = !topics.hidden && !picked().length;
      }
      topics.onchange = scopeChanged;
      visibility.onchange = scopeChanged;
      scopeChanged();
      picker.onchange = () => { person.value = picker.value; person.readOnly = Boolean(picker.value); };
      permission.onchange = () => {
        scopeChanged();
        picker.disabled = permission.value === "publisher";
        if (picker.disabled && picker.value) { picker.value = ""; picker.onchange(); }
      };
      for(const invite of view.invitations) {
        const row = node("article","","shared-row");
        row.append(node("strong",invite.participant),node("span",described(invite)),node("span",date(invite.expires_at)),
          link("Revoke",()=>{ if (confirm("Revoke " + invite.participant + "'s access?")) submit({kind:"revoke",invitation:invite.id}); }));
        invites.append(row);
      }
    }
    const sources=block("Brief and evidence");
    for(const input of book.setup.brief.inputs) sources.append(node("strong",label(input.kind)),node("p",input.text));
    for(const source of book.sources) sources.append(node("strong",source.title+" / "+source.locator),node("p",source.excerpt));
    if(book.pending.length){
      const questions=node("fieldset");
      questions.append(node("legend","Current questions"));
      const inputs=book.pending.map(offer=>{
        const text=node("textarea");
        Object.assign(text,{value:offer.recommendation,maxLength:2400,required:true,readOnly:!editable(offer.topic),rows:3});
        questions.append(field(offer.question || label(offer.topic),text));
        return [offer.topic,text];
      });
      const selected = inputs.filter(([topic])=>editable(topic));
      if(selected.length) form(section,expert?"Save assigned answers":"Save answers",()=>submit({kind:"answer",answers:selected.map(([topic,control])=>({topic,answer:control.value.trim()}))})).prepend(questions);
      else section.append(questions);
    }
    const decisions=block("Decisions ("+Object.keys(book.decisions).length+")");
    for(const [topic,data] of Object.entries(book.decisions)){
      const input=node("textarea");
      const correctable = author || (expert && view.correctable_topics.includes(topic));
      Object.assign(input,{value:data.answer,required:true,maxLength:2400,readOnly:!correctable,rows:3});
      const question=field(label(topic),input);
      if(correctable) form(decisions,"Correct answer",()=>{
        if(confirm(expert ? "Replace the recorded answer for "+label(topic)+"?" : "Updating this answer clears dependent rounds and the current draft. Continue?"))submit({kind:"answer",correct:true,answers:[{topic,answer:input.value.trim()}]});
      }).prepend(question);
      else decisions.append(question);
    }
    if(book.draft){
      const stats = view.review, spec = book.draft;
      const summary = node("div", "", "review-sheet");
      summary.setAttribute("role", "status");
      const total = stats.approved + stats.pending + stats.unavailable + stats.changes_requested;
      const needsRedraft = view.readiness.redraft_required === true;
      const ready = !needsRedraft && total > 0 && stats.approved === total && !stats.gaps;
      summary.classList.toggle("ready", stats.published || ready);
      summary.append(node("strong", stats.published ? "Published" : needsRedraft ? "New draft required" : ready ? "Ready for publication" :
        stats.changes_requested ? "Changes requested" : stats.unavailable ? "Review blocked" : "Review in progress"));
      if (stats.published) {
        summary.append(node("p", "Saved to the role library. Assigning an employee and granting tools are separate steps."));
      } else if (needsRedraft) {
        summary.append(node("p", "This handbook has missing or repeated topics. The original editor needs to generate a different draft from the saved answers in Role Studio before review."));
      } else {
        if (stats.gaps) {
          summary.append(node("p", "The original editor must resolve these gaps in the handbook:"));
          const gaps = node("ol");
          for (const gap of spec.gaps) gaps.append(node("li", gap));
          summary.append(gaps);
        }
        if (!total) summary.append(node("p", owner ? "Invite an independent reviewer." : "Waiting for the editor to invite a reviewer."));
        else summary.append(node("p", [stats.approved + " of " + total + " approved",
          stats.pending && stats.pending + " pending", stats.changes_requested && stats.changes_requested + " requested changes",
          stats.unavailable && stats.unavailable + " unavailable"].filter(Boolean).join(" · ")));
        if (stats.unavailable) summary.append(node("p", owner
          ? "Check the reviewer’s identity, source access and independence. Remove outdated invitations and invite a current reviewer."
          : "The editor needs to check who can review this version."));
        if (ready && !view.can_publish) summary.append(node("p", "Waiting for an administrator to publish."));
      }
      section.append(summary);
      const draft=block("Review the role, handbook and scenarios");
      const digest=view.readiness.draft_digest;
      draft.append(node("h4", spec.role.title), node("p",spec.role.mission),
        node("p", "Requested capabilities: " + (spec.role.capabilities.join(", ") || "None")));
      for (const duty of spec.role.duties) {
        const row = node("article");
        row.append(node("strong", duty.description), node("small", "Outcome checks"));
        const checks = node("ul");
        for (const check of duty.evidence) checks.append(node("li", check));
        row.append(checks);
        for (const scenario of spec.scenarios.filter(s => s.duty === duty.id)) {
          row.append(node("small", scenario.escalate ? "Escalate / " + scenario.situation : "Routine / " + scenario.situation),
            node("p", scenario.expected));
        }
        draft.append(row);
      }
      draft.append(node("h4", "Operating handbook"));
      if ((author || expert) && !stats.published && !needsRedraft) {
        draft.append(node("p", "Editing an entry clears its source links and the last practice result. The new version needs review.", "sharing-note"));
      }
      const decisionTopics = ["authority","budget","qualification"];
      for (const [index, entry] of spec.handbook.entries()) {
        const row = node("article", "", "handbook-line");
        const topic = label(entry.topic);
        row.append(node("strong", topic[0].toUpperCase() + topic.slice(1)), node("p", entry.guidance));
        for (const ref of entry.evidence) {
          const source = book.sources.find(s => "citation:" + s.citation_id === ref);
          const item = ref.startsWith("input:") ? book.setup.brief.inputs[Number(ref.slice(6)) - 1] : null;
          row.append(node("small", source ? source.title + " / " + source.locator + " / " + source.revision
            : item ? label(item.kind) + " / " + ref : ref));
        }
        if (editable(entry.topic) && !stats.published && !needsRedraft && !decisionTopics.includes(entry.topic)) {
          const edit = node("details");
          edit.append(node("summary", "Edit " + label(entry.topic)));
          const text = node("textarea"), gap = node("select");
          Object.assign(text,{value:entry.guidance,rows:3,required:true,maxLength:3200});
          text.oninput = () => text.setCustomValidity("");
          gap.add(new Option("Do not resolve a gap", ""));
          for (const [n, title] of spec.gaps.entries()) gap.add(new Option((n + 1) + ". " + title, String(n)));
          const fields = [field("New guidance",text)];
          if (owner && spec.gaps.length) fields.push(field("Resolve a gap with this change",gap));
          form(edit,"Save new version",()=>{
            if (!text.value.trim() || text.value.trim() === entry.guidance.trim()) {
              text.setCustomValidity("Enter revised guidance before saving.");
              text.reportValidity();
              return;
            }
            submit({kind:"revise",entry:index,guidance:text.value.trim(),resolve_gap:gap.value === "" ? null : Number(gap.value)});
          }).prepend(...fields);
          row.append(edit);
        }
        draft.append(row);
      }
      if (author && !stats.published && spec.handbook.some(entry => decisionTopics.includes(entry.topic))) {
        const help = node("div", "", "decision-shortcut");
        const jump = link("Open decisions", () => {
          decisions.open = true;
          decisions.querySelector("summary").focus();
        });
        jump.className = "quiet";
        help.append(node("span", "Change authority, budget or qualification in Decisions."), jump);
        draft.append(help);
      }
      const exact = node("details");
      exact.append(node("summary","Exact draft and role digest"),node("code",digest),node("pre",JSON.stringify(book.draft,null,2)));
      draft.append(exact);
      if(view.can_review){
        const note=node("textarea"), decision=node("select");
        note.maxLength=2000;
        decision.add(new Option("Request changes","changes"));
        decision.add(new Option("Approve this exact version","approved"));
        note.required=true;
        decision.onchange=()=>{note.required=decision.value==="changes";};
        form(draft,"Record review",()=>submit({kind:"review",digest,approve:decision.value==="approved",note:note.value.trim()}))
          .prepend(field("Decision",decision),field("Review note",note));
      }
      if(view.permission === "reviewer" && !view.can_review && !stats.published && !needsRedraft) {
        draft.append(node("p", "Contributors cannot review their own work. Invite another reviewer."));
      }
      const publication = node("div");
      if(view.can_publish) {
        const publish = link("Publish reviewed version",()=>submit({kind:"publish",digest}));
        publish.classList.remove("secondary");
        publication.className = "publish-role";
        publication.append(node("p", "Adds this version to the role library. Tools and worker status stay unchanged."), publish);
      }
      draft.append(publication);
      if (stats.next_expiry && !stats.published && !needsRedraft) deadline(ticket,requested,view.checked_at,stats.next_expiry,()=>{
        publication.replaceChildren();
        summary.classList.remove("ready");
        summary.replaceChildren(node("strong","A review invitation expired."),node("p","Refresh this version before publishing."));
      });
    } else if(owner) {
      section.append(node("p","Continue recommendations or draft generation in Role Studio. Refresh the interview before editing the latest answers."));
    }
    const history=block("Review history");
    for (const item of view.history) {
      const line=node("article");
      line.append(node("strong",item.actor+" / "+label(item.event)),node("small","Version "+item.revision+" / "+date(item.created_at)));
      if(item.note) line.append(node("p",item.note));
      history.append(line);
    }
  }
  area.ontoggle=()=>{
    if (!area.open) { clear(); message.textContent = ""; return; }
    list();
  };
  navigation(initial, requested);
  return { refresh, dispose() { ++accessVersion; clearTimeout(accessTimer); clear(); } };
}
