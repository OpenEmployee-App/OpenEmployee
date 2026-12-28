const path = "/chat-setup/matrix";

async function checkedReceiver(file) {
  try {
    if (!file || file.size > 16384) throw new Error();
    const result = JSON.parse(await file.text());
    const r = result.receiver;
    const keys = ["server_name", "service_id", "service_url", "sender_localpart", "receiver_sha256"];
    if (result.status !== "verified_offline" || !r || Object.keys(r).length !== keys.length ||
        keys.some(k => !Object.hasOwn(r, k) || typeof r[k] !== "string") ||
        !/^[0-9a-f]{64}$/.test(r.receiver_sha256) ||
        result.service_id !== r.service_id || result.sender !== "@" + r.sender_localpart + ":" + r.server_name ||
        !r.service_url.endsWith("/api/v1/ingress/matrix/" + r.service_id)) throw new Error();
    return r;
  } catch {
    throw new Error("Choose the JSON output of the Matrix check command. Do not upload a registration or token.");
  }
}

export function matrixSetup({ node, input, field, button, form, api, post, active, reload, teams }) {
  const panel = node("details", "", "hook-detail matrix-setup");
  panel.append(node("summary", "Matrix / Element"), node("h3", "Connect a request room"),
    node("p", "Each linked employee can start a task with !openemployee in one approved room. Room members can see the message."));
  if (!window.isSecureContext || !teams.length) {
    panel.append(node("p", teams.length ? "Open Work Desk over HTTPS to connect Matrix." : "Add a team before connecting Matrix."));
    return panel;
  }
  const help = node("details", "", "chat-guide");
  help.append(node("summary", "Get a receiver file"),
    node("p", "Ask your homeserver administrator to prepare a dedicated sender with this service URL. Replace SERVICE_ID with its registration ID."),
    node("code", (location.protocol === "https:" ? location.origin : "https://desk.example.org") + "/api/v1/ingress/matrix/SERVICE_ID", "hook-proof"),
    node("p", "Use the JSON output of the offline check. Keep both tokens and registration.yaml on the server."),
    node("code", "openemployee chat-setup matrix check --preview REVIEW.json", "hook-proof"));
  const team = node("select");
  team.required = true;
  team.add(new Option("Select a team", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const label = input("text", { required:true, maxLength:80, placeholder:"Operations" });
  const room = input("text", { required:true, maxLength:255, placeholder:"!room:example.org", autocomplete:"off", spellcheck:false });
  const file = input("file", { required:true, accept:".json,application/json" });
  const review = node("section", "", "chat-confirmation");
  review.setAttribute("aria-live", "polite");
  const connection = crypto.randomUUID();
  let version = 0;
  function clear() {
    version++;
    review.replaceChildren();
  }
  const setup = form(async () => {
    clear();
    const ticket = version;
    const current = () => active() && panel.open && panel.isConnected && ticket === version;
    const receiver = await checkedReceiver(file.files[0]);
    if (!current()) return;
    const plan = {id:connection, team_id:team.value, label:label.value.trim(), room_id:room.value.trim(), receiver};
    const {digest, review:checked} = await post(path + "/preview", plan);
    if (!current()) return;
    if (!digest || checked?.audience !== receiver.service_url || checked?.reply !== "none" ||
        checked?.sender !== "@" + receiver.sender_localpart + ":" + receiver.server_name ||
        Object.keys(receiver).some(k => checked?.plan?.receiver?.[k] !== receiver[k]) ||
        ["id","team_id","label","room_id"].some(k => checked?.plan?.[k] !== plan[k])) {
      throw new Error("Matrix settings changed. Review this receiver again.");
    }
    const facts = node("dl", "", "hook-keys");
    for (const [name,value] of [["Connection", plan.label], ["Team", team.selectedOptions[0].text],
      ["Sender", checked.sender], ["Room", plan.room_id], ["Service URL", checked.audience]]) {
      facts.append(node("dt", name), node("dd", value));
    }
    const save = form(async () => {
      if (!current() || !save.isConnected) return;
      save.remove();
      try { await post(path, {plan, digest}); } catch { /* Verify the saved registration before another change. */ }
      if (!current()) return;
      const apps = await api("/chat-setup/intake").catch(() => null);
      if (!current()) return;
      const match = apps?.items?.find(a => a.provider === "matrix" && a.id === connection);
      if (!match || match.matrix_digest !== digest || match.matrix_room !== plan.room_id ||
          match.matrix_sender !== checked.sender || match.audience !== checked.audience || match.team_id !== plan.team_id) {
        throw new Error("Could not confirm this receiver. Check the saved Matrix room in Chat apps before trying again.");
      }
      await reload("Matrix receiver saved. Confirm homeserver installation and link an employee.", {matrix:connection});
    });
    const submit = button("Save Matrix receiver");
    save.append(submit);
    review.append(node("h3", "Review Matrix receiver"), facts,
      node("p", "Only new commands in this unencrypted room are eligible. Saving does not join the room or grant anyone access."), save);
    setTimeout(() => { if (current() && submit.isConnected) submit.focus(); }, 0);
  });
  setup.addEventListener("input", clear);
  setup.addEventListener("change", clear);
  panel.addEventListener("toggle", () => { if (!panel.open) { clear(); file.value = ""; } });
  setup.append(field("Matrix connection name", label), field("Team for Matrix", team), field("Matrix room ID", room),
    field("Matrix check file", file), node("small", "Use the check JSON only. Never upload a token or registration.yaml."),
    button("Review Matrix receiver"));
  panel.append(help, setup, review);
  return panel;
}
