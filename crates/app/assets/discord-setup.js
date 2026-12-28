const path = "/chat-setup/discord";
export const discordIdPattern = "[1-9][0-9]{14,19}";

export function discordSetup({ node, input, field, button, form, post, active, reload, saveReceiver, teams }) {
  const panel = node("details", "", "hook-detail discord-setup");
  panel.append(node("summary", "Discord"), node("h3", "Receive a server command"),
    node("p", "Link one company's Discord server to a team. Each employee can use /openemployee in their approved text channel."));
  const help = node("details", "", "chat-guide");
  help.append(node("summary", "Before connecting"),
    node("p", "Install the private app and check the server before adding commands. Register /openemployee for that server with one required text option named request."),
    node("code", "openemployee chat-setup discord --help", "hook-proof"));
  panel.append(help);
  if (!window.isSecureContext || !teams.length) {
    panel.append(node("p", teams.length ? "Open Work Desk over HTTPS to connect Discord." : "Add a team before connecting Discord."));
    return panel;
  }
  const team = node("select");
  team.required = true;
  team.add(new Option("Select a team", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const label = input("text", { required:true, maxLength:80, placeholder:"Operations desk" });
  const origin = input("url", { required:true, autocomplete:"off", spellcheck:false,
    placeholder:"https://desk.example.org", value:location.protocol === "https:" ? location.origin : "" });
  const id = () => input("text", { required:true, pattern:discordIdPattern, maxLength:20,
    spellcheck:false, autocomplete:"off", inputMode:"numeric", placeholder:"15 to 20 digits" });
  const app = id(), guild = id(), command = id();
  const key = input("text", { required:true, pattern:"[0-9a-fA-F]{64}", maxLength:64, spellcheck:false,
    autocomplete:"off", placeholder:"64 hexadecimal characters" });
  const connection = crypto.randomUUID();
  let revision = 0;
  const review = node("section", "", "chat-confirmation");
  review.setAttribute("aria-live", "polite");
  function clear() {
    if (review.dataset.pending) return;
    revision++;
    review.replaceChildren();
  }
  const setup = form(async () => {
    if (setup.hidden) return;
    clear();
    const ticket = revision;
    const current = () => active() && ticket === revision && panel.open && panel.isConnected;
    const plan = { id:connection, team_id:team.value, label:label.value.trim(), origin:origin.value,
      application_id:app.value, guild_id:guild.value, command_id:command.value, public_key:key.value.toLowerCase() };
    const result = await post(path + "/preview", plan);
    if (!current()) return;
    const expected = plan.origin + "/api/v1/ingress/discord/" + connection;
    if (!/^[a-f0-9]{64}$/.test(result.digest) || result.review?.audience !== expected ||
        !Object.keys(plan).every(k => plan[k] === result.review?.plan?.[k])) {
      throw new Error("The Discord settings changed. Review them again.");
    }
    const facts = node("dl", "", "hook-keys");
    for (const [name, value] of [
      ["Connection", plan.label], ["Team", team.selectedOptions[0].text],
      ["Server", plan.guild_id], ["Application", plan.application_id], ["Command", plan.command_id],
      ["Public key", plan.public_key], ["Interactions endpoint", expected]
    ]) facts.append(node("dt", name), node("dd", value));
    const save = form(async () => {
      if (!current() || !save.isConnected) return;
      return saveReceiver({ path, body: { plan, digest:result.digest }, save, setup, review, fields:facts, label, current,
        provider:"Discord", kind:"discord",
        accepted: saved => saved?.digest === result.digest && saved.review?.audience === expected,
        confirmed: () => reload("Discord receiver saved. Set the interactions endpoint in Discord, then link an employee.", {discord:connection}) });
    });
    const submit = button("Save Discord receiver");
    save.append(submit);
    review.append(node("h3", "Review Discord receiver"), facts,
      node("p", "Saving registers this receiver locally. No one can request work until you link their account."), save);
    setTimeout(() => { if (current() && submit.isConnected) submit.focus(); }, 0);
  });
  setup.addEventListener("input", clear);
  setup.addEventListener("change", clear);
  panel.addEventListener("toggle", () => { if (!panel.open) clear(); });
  setup.append(field("Discord connection name", label), field("Team for Discord", team),
    field("Discord callback origin", origin), field("Discord server ID", guild),
    field("Discord application ID", app), field("Discord command ID", command),
    field("Discord public key", key), node("small", "Use Public Key under General Information. Never enter the bot token."),
    button("Review Discord receiver"));
  panel.append(setup, review);
  return panel;
}
