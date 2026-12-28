import { webexSetup, webexIdPattern } from "./webex-setup.js";
import { mattermostSetup } from "./mattermost-setup.js";
import { zoomSetup, zoomIdPattern, zoomJidPattern } from "./zoom-setup.js";
import { lineWorks } from "./line-works.js";
import { discordSetup, discordIdPattern } from "./discord-setup.js";
import { matrixSetup } from "./matrix-setup.js";
import { rocketChat, rocketId } from "./rocket-chat.js";
import { cliqSetup, zohoId } from "./cliq-setup.js";

// A saved receiver is local evidence. Provider-side steps are instructions,
// never inferred completion marks.
const setupSteps = {
  zoho_cliq: [
    ["Create extension", "Cliq admin", "Use the callback below for a US webhook extension with /openemployee. The separate private bot has no handlers."],
    ["Consent", "Cliq admin", "Arrange permission to share the user and chat fields. Restrict use to approved members and one channel."],
    ["Review receiver", "Company admin", "Confirm the organization, extension, chat ID and active public key fingerprint with the extension owner."],
    ["Install", "Cliq admin", "Install the reviewed extension and check that requests include the consented fields."]
  ],
  rocket_chat: [
    ["Approve channel", "Workspace admin", "Verify the private channel and dedicated Post as account. Checking an inactive bot does not activate it."],
    ["Review receiver", "Company admin", "Check the workspace, channel ID, Post as user ID and callback. Use a fresh outgoing webhook token."],
    ["Create integration", "Workspace admin", "Configure a Message Sent outgoing integration for that channel. Match !openemployee at the start only."],
    ["Enable", "Workspace admin", "Check the callback and turn off scripts, impersonation and edits before enabling the integration."]
  ],
  matrix: [
    ["Approve service", "Homeserver admin", "Review the dedicated sender, service access and one unencrypted request room."],
    ["Create registration", "Server operator", "Generate and check the registration offline. Share only the check's JSON output here."],
    ["Review receiver", "Company admin", "Verify the sender, service URL, team and room ID before saving."],
    ["Activate", "Homeserver admin", "Load the private registration and verify the service is running."],
    ["Confirm members", "Room owner", "Check the service sender and each employee's membership in the room."]
  ],
  discord: [
    ["Create app", "Discord app owner", "Prepare a private app and bot in the Developer Portal. Leave commands and interactions unset."],
    ["Approve server", "Server admin", "Review the target server, requested permissions and channel access before using the install link."],
    ["Install", "Installer", "Install in Discord and verify the server and bot before adding any commands."],
    ["Register command", "Discord app owner", "Add the /openemployee command for this server only."],
    ["Review receiver", "Company admin", "Verify the public key, server, application and command ID, then save the receiver here."],
    ["Check endpoint", "Discord app owner", "Use the saved interactions endpoint in Discord and confirm verification."]
  ],
  slack: [
    ["Review", "Company admin", "Preview the app name, workspace, permissions and team here."],
    ["Create app", "Slack app owner", "Use an App Configuration Token once. It grants no employee access."],
    ["Approve", "Workspace admin", "Review the requested scopes in Slack under your workspace policy."],
    ["Install", "App owner", "Prepare installation here, continue to Slack, then return and choose Check installation."],
    ["Enable events", "Slack app owner", "Verify the Events URL in Slack and invite the bot to the channel."]
  ],
  teams: [
    ["Register app", "Microsoft admin", "Create a single-tenant app in Entra. Verify its tenant and client IDs."],
    ["Review receiver", "Company admin", "Check the regional service URL with the bot owner, then save the connection here."],
    ["Prepare package", "Company admin", "Inspect the personal app manifest and download its ZIP here."],
    ["Enable bot", "Azure admin", "Set the ZIP review's messaging endpoint on the Azure Bot and enable its Teams channel."],
    ["Submit", "App publisher", "Submit that ZIP to the organization's Teams app catalog."],
    ["Catalog review", "Teams admin", "Review and publish the app under tenant policy."],
    ["Consent", "Microsoft admin", "Check any required permissions separately. Publishing does not grant consent."],
    ["Personal installation", "Installer", "Install the approved catalog app for the intended employee in Teams."]
  ],
  google_chat: [
    ["Prepare project", "Cloud project owner", "Choose a dedicated project and verify the number and Chat domain ID."],
    ["Review receiver", "Company admin", "Save the local connection. Check the service account and callback against Google's settings."],
    ["Stage add-on", "Cloud project owner", "Use the exact callback to stage a disabled Workspace add-on in an empty project."],
    ["Approve visibility", "Workspace admin", "Review the audience and permissions. Limit visibility to approved employees."],
    ["Enable", "Cloud project owner", "Activate the reviewed add-on in Google."],
    ["Install", "Workspace admin", "Arrange installation for the approved employee."]
  ],
  webex: [
    ["Create bot", "Webex app owner", "Register a dedicated bot in My Webex Apps and confirm its bot person ID."],
    ["Approve use", "Webex admin", "Verify the employee organization and its bot policy. It may differ from the bot's organization."],
    ["Review receiver", "Company admin", "Check the direct message filter, bot, team and webhook URL here."],
    ["Create webhook", "Company admin", "Register once. If the response is missing, check the existing webhook before linking a direct room."]
  ],
  zoom_chat: [
    ["Create app", "Zoom app owner", "Use the endpoint below in the Marketplace app's Chat Subscription. Keep the OAuth redirect separate."],
    ["Review receiver", "Company admin", "Check the account ID, Bot JID, team and callback before saving the receiver."],
    ["Approve app", "Zoom admin", "Verify the endpoint and review the app's permissions in Zoom Marketplace."],
    ["Install", "Installer", "Complete installation in the approved Zoom account."]
  ],
  mattermost: [
    ["Approve bot", "Mattermost admin", "Allow bot accounts on the intended server and confirm who will own this one."],
    ["Create bot", "Bot owner", "Create a dedicated bot with ordinary user privileges."],
    ["Grant membership", "Mattermost admin", "Issue a bot token and add the account to the employees' team."],
    ["Review receiver", "Company admin", "Verify the server, team and bot here before saving."],
    ["Enable polling", "Server operator", "Run the Mattermost poller for linked chats. The API does not poll by itself."]
  ],
  line_works: [
    ["Register bot", "Tenant admin", "Review and register the bot for private text with the callback below. Disable group invitations."],
    ["Approve domain", "LINE WORKS admin", "Enable the bot as hidden in one domain with selected members only. This adds no members."],
    ["Review receiver", "Company admin", "Check the callback, bot and domain here. Keep directory access current."],
    ["Select members", "LINE WORKS admin", "Give the intended employees access to the bot in LINE WORKS."]
  ]
};

// The local receiver can exist before installation or membership is verified.
const beforeLinking = {
  slack: ["Workspace admin", "Confirm installation and invite the bot to the intended channel."],
  teams: ["Teams admin", "Confirm catalog approval, tenant consent and personal installation for this employee."],
  google_chat: ["Workspace admin", "Confirm add-on approval and installation for this employee."],
  webex: ["Webex admin", "Confirm bot access in the employee's organization and the private room."],
  zoom_chat: ["Zoom admin", "Confirm app approval and installation in this account."],
  mattermost: ["Server operator", "Check membership in the intended team and start the poller."],
  line_works: ["LINE WORKS admin", "Select this employee as a bot member in LINE WORKS."],
  discord: ["Server admin", "Verify the bot installation and command in this server."],
  matrix: ["Homeserver admin", "Confirm service activation and room membership for the sender and employee."],
  rocket_chat: ["Workspace admin", "Confirm the Message Sent integration is enabled for this channel."],
  zoho_cliq: ["Cliq admin", "Confirm extension installation and consent to share user and chat data."]
};

function responsibilities(node, provider) {
  const shared = provider === "slack" || provider === "teams";
  const table = node("dl", "", "chat-steps");
  const rows = [
    ...setupSteps[provider],
    ["Request access", "Worker owner", "Allow this employee to request work from the worker first."],
    ["Match account", "Company admin", "Verify the person's chat ID, then select the matching employee in Connect a conversation."],
    ["Route chat", "Company admin", provider === "matrix" || provider === "rocket_chat" || provider === "zoho_cliq"
      ? "Match one local user to a worker in the approved room. Other room members need separate links."
      : provider === "discord"
      ? "Link the person to one text channel and worker. Other members need their own link."
      : shared
      ? "Choose the worker for the conversation. Review both links before saving."
      : "Link only that person's direct chat to the worker. Review both links before saving."],
    ["Test a request", "Employee", provider === "matrix" || provider === "rocket_chat" ? "Start a plain-text message with !openemployee and a space. Check the task in Work Desk."
      : provider === "zoho_cliq" ? "Use /openemployee followed by a plain-text request in the approved channel."
      : provider === "discord" ? "Use /openemployee with the request option in the linked channel."
      : provider === "slack" ? "Mention the bot in the linked channel. Check the new task and owner."
      : "Send a private request to the bot. Check the new task and owner."],
    ["Private replies", "Server operator", shared ? provider === "slack"
      ? "Check bot permissions and run slack-delivery. Only reviewed text goes to the requester."
      : "Configure a delegated Graph sender, bind a private result chat and run teams-delivery."
      : provider === "google_chat" || provider === "discord"
      ? "Only a fixed acknowledgment is available. It contains no result." : "Result delivery is unavailable."],
    ["Card approvals", "Company admin", shared
      ? "Off by default. Enable cards and exact-action approvals separately for authorized reviewers."
      : "Approvals are unavailable in this chat."]
  ];
  for (const [stage, owner, instruction] of rows) {
    const desc = node("dd");
    desc.append(node("strong", owner + ": "), instruction);
    table.append(node("dt", stage), desc);
  }
  const detail = node("details", "", "chat-guide");
  detail.append(node("summary", "Setup steps and owners"), table);
  return detail;
}

function labelPanel(panel, caption) {
  const summary = panel.querySelector("summary");
  summary.dataset.caption = caption;
  summary.setAttribute("aria-label", summary.textContent);
  summary.setAttribute("aria-description", caption);
}

export async function chatApps({ api, node, button, input, field, form, links, providers: panels, showLinks, run, active, onLeave, reload, access, selected }) {
  const path = "/chat-setup/slack";
  const post = (url, body) => api(url, { method: "POST", body: body && JSON.stringify(body) });
  const intake = "/chat-setup/intake";
  const [catalog, teams, apps, webexApps, receivers, lineStatus] = await Promise.all([
    api(path), api("/teams"), api(intake), api("/chat-setup/webex").catch(() => null),
    api("/chat-setup/mattermost").catch(() => null), api("/chat-setup/line-works").catch(() => null)
  ]);
  if (!active()) return;
  const token = input("password", { required: true, autocomplete: "off", maxLength: 4096 });
  const link = (text, href) => Object.assign(node("a", text), {
    href, target: "_blank", rel: "noopener noreferrer", referrerPolicy: "no-referrer"
  });
  const webex = webexSetup({ node, button, input, field, form, run, active, link, post, reload,
    teams: teams.items, catalog: webexApps, selected: selected?.webex });
  async function saveReceiver({ path, body, save, accepted, ...recovery }) {
    const { plan, digest } = body;
    if (!recovery.current() || !save.isConnected) return;
    save.remove();
    let receipt;
    try {
      const response = post(path, body);
      for (const key of Object.keys(body)) {
        if (key !== "plan" && key !== "digest") body[key] = "";
      }
      receipt = await response;
    } catch (error) {
      if (!recovery.current()) return;
      if ([400, 401, 403, 409, 422].includes(error.status)) {
        recovery.review.replaceChildren();
        throw error;
      }
    }
    if (!recovery.current()) return;
    if (accepted(receipt)) return recovery.confirmed();
    checkReceiverSave({ node, button, run, api, ...recovery, path: "/chat-setup/receivers", plan, digest });
  }
  const mattermost = mattermostSetup({ node, button, input, field, form, run, active, post, reload, saveReceiver,
    teams: teams.items, catalog: receivers, selected: selected?.mattermost });
  const zoom = zoomSetup({ node, button, input, field, form, active, link, post, reload, saveReceiver,
    teams: teams.items, key: catalog.credential_key });
  const line = lineWorks({ node, button, input, field, form, active, post, reload, saveReceiver,
    teams: teams.items, key: catalog.credential_key, status: lineStatus });
  const rocket = rocketChat({ api, node, button, field, form, input, post, active, reload, teams:teams.items });
  const cliq = cliqSetup({ api, node, button, field, form, input, post, active, reload, teams:teams.items });
  onLeave(() => { token.value = ""; webex.clear(); mattermost.clear(); zoom.clear(); line.clear(); rocket.clear(); cliq.clear(); });
  const slackPanel = node("details", "", "hook-detail slack-setup");
  slackPanel.append(node("summary", "Slack"));
  function focus(el) {
    setTimeout(() => { if (active() && el.isConnected) el.focus(); }, 0);
  }
  let connect;
  const status = {
    creating: "Creation pending. Refresh to check the receipt. If it stays pending, check Your Apps in Slack before proceeding.",
    rejected: "Slack rejected the request. Check your configuration before starting again.",
    uncertain: "No confirmed receipt. Check Your Apps in Slack. Do not submit another creation request.",
    created: "App created. Installation not yet confirmed. The app owner must finish installation in Slack after any required workspace review.",
    installed: "Installation verified"
  };
  function registration(app) {
    const { id, name, workspace, origin } = app.spec;
    const row = node("article", "", "chat-registration");
    row.append(node("strong", name), node("small", "Workspace " + workspace), node("p", status[app.state] || "Check this app in Slack before continuing."));
    if (app.app_id) row.append(link("Open app settings in Slack", "https://api.slack.com/apps/" + app.app_id));
    if (["creating", "uncertain"].includes(app.state)) {
      row.append(link("Check Your Apps in Slack", "https://api.slack.com/apps"),
        node("p", "Ask the workspace owner to match this connection ID to the app's callbacks. An operator can then compare the manifest."),
        node("code", "openemployee chat-setup slack reconcile --help"));
    }
    if (app.state === "created" && !catalog.credential_key) {
      row.append(node("p", "Ask the server operator to configure the credential key before installation."));
    }
    if (app.state === "created" && catalog.credential_key) {
      if (location.origin !== origin) {
        row.append(node("p", "Start installation from the Work Desk at " + origin + "."));
      } else {
        const next = node("div", "", "usage-actions");
        next.append(button("Prepare installation", () => run(async () => {
          const result = await post(path + "/" + id + "/install");
          if (!active()) return;
          const url = new URL(result.authorize);
          if (url.origin !== "https://slack.com" || url.pathname !== "/oauth/v2/authorize") {
            throw new Error("The installation link is unavailable.");
          }
          const install = link("Continue to Slack", url.href);
          next.replaceChildren(install, node("small", "Valid for 10 minutes. Return here and check installation after approval."));
          setTimeout(() => { if (install.isConnected) install.focus(); }, 0);
        })));
        row.append(next);
      }
    }
    if (app.state === "created") {
      const message = node("div");
      message.setAttribute("role", "status");
      const check = button("Check installation", () => run(async () => {
        clear();
        const item = await readReceipt(id, app);
        if (!active() || !check.isConnected || !slackPanel.open) return;
        if (item?.state === "installed") {
          showReceipt(item);
          return;
        }
        message.textContent = item?.state === "created"
          ? "Still waiting for installation. Check the original app in Slack."
          : "Could not confirm this installation. Check the original app and try the status check again.";
        focus(check);
      }));
      row.append(check, message);
    }
    if (app.state === "installed") {
      row.append(node("p", "Verify the Events URL in Slack and invite the bot to the intended channel."));
      // OAuth can finish in another tab after the connection picker was built.
      row.append(button("Link a Slack channel", () => reload("", {slack: app})));
    }
    row.append(node("small", "Connection: " + id));
    return row;
  }
  const returning = selected?.slack;
  const currentSlack = returning && await readReceipt(returning.spec.id, returning);
  if (!active()) return;
  const resumed = returning ? {id:returning.spec.id, provider:"slack", label:"Slack"}
    : selected?.zoom ? {id:selected.zoom, provider:"zoom_chat", label:"Zoom"}
    : selected?.google ? {id:selected.google, provider:"google_chat", label:"Google Chat"}
    : selected?.discord ? {id:selected.discord, provider:"discord", label:"Discord"}
    : selected?.matrix ? {id:selected.matrix, provider:"matrix", label:"Matrix"}
    : selected?.rocket ? {id:selected.rocket, provider:"rocket_chat", label:"Rocket.Chat"}
    : selected?.cliq ? {id:selected.cliq, provider:"zoho_cliq", label:"Zoho Cliq"}
    : selected?.lineWorks ? {id:selected.lineWorks, provider:"line_works", label:"LINE WORKS"} : null;
  const receiver = resumed && apps.items.find(a => a.id === resumed.id);
  const missing = resumed && (receiver?.provider !== resumed.provider ||
    (returning && (currentSlack?.state !== "installed" ||
      receiver.realm !== returning.spec.workspace || receiver.team_id !== returning.spec.team_id)));
  if (apps.items.length || missing) {
    links.append(node("h3", "Connect a conversation"));
  }
  let unavailable;
  if (missing) {
    unavailable = node("p", "The saved " + resumed.label +
      " connection is unavailable. Check that it is enabled, then refresh Administration. No conversation was linked.", "usage-alert");
    unavailable.tabIndex = -1;
    unavailable.setAttribute("role", "alert");
    links.append(unavailable);
    focus(unavailable);
  }
  if (apps.items.length) {
    const picker = (title, items, label) => {
      const el = node("select");
      el.required = true;
      el.add(new Option(title, ""));
      const names = items.map(label);
      const duplicates = new Set(), seen = new Set();
      for (const name of names) {
        if (seen.has(name)) duplicates.add(name);
        seen.add(name);
      }
      for (const [i, item] of items.entries()) {
        el.add(new Option(duplicates.has(names[i]) ? names[i] + " / " + item.id : names[i], item.id));
      }
      return el;
    };
    const providers = {
      matrix: ["Matrix", "Matrix employee ID", "Approved Matrix room"],
      rocket_chat: ["Rocket.Chat", "Rocket.Chat employee ID", "Approved Rocket.Chat channel"],
      zoho_cliq: ["Zoho Cliq", "Zoho employee ID", "Approved Cliq chat ID"],
      discord: ["Discord", "Discord user ID", "Discord channel ID"],
      slack: ["Slack", "Slack member ID", "Slack channel ID"],
      teams: ["Teams", "Entra user object ID", "Teams conversation ID"],
      google_chat: ["Google Chat", "Google Chat user", "Direct message space"],
      webex: ["Webex", "Webex person ID", "Direct room ID"],
      mattermost: ["Mattermost", "Mattermost user ID", "Direct channel ID"],
      zoom_chat: ["Zoom Team Chat", "Zoom user ID", "Personal Zoom JID"],
      line_works: ["LINE WORKS", "LINE WORKS user ID"]
    };
    const app = picker("Select a connection", apps.items, a =>
      providers[a.provider][0] + " / " + a.label + " / " + (a.project_number || a.realm));
    const destination = node("div");
    function choose() {
      destination.replaceChildren();
      const selected = apps.items.find(a => a.id === app.value);
      if (!selected) return;
      unavailable?.remove();
      const [provider, actorLabel, conversationLabel] = providers[selected.provider];
      const slack = selected.provider === "slack";
      const discord = selected.provider === "discord";
      const matrix = selected.provider === "matrix";
      const rocketChannel = selected.provider === "rocket_chat";
      const cliqChannel = selected.provider === "zoho_cliq";
      const google = selected.provider === "google_chat";
      const direct = selected.provider === "webex";
      const mm = selected.provider === "mattermost";
      const zoomChat = selected.provider === "zoom_chat";
      const lineWorksChat = selected.provider === "line_works";
      const privateRoute = google || direct || mm || zoomChat || lineWorksChat;
      const people = access.people.filter(p => p.enabled);
      const seats = access.seats.filter(s => !selected.team_id || s.team_id === selected.team_id);
      const [owner, action] = beforeLinking[selected.provider];
      const handoff = node("p", "", "chat-before-linking");
      handoff.append(node("strong", owner + ": "), action);
      destination.append(handoff);
      const identifiers = node("details", "", "chat-guide");
      identifiers.append(node("summary", "Connection details"), node("small", "Connection: " + selected.id),
        node("small", provider + " / " + selected.realm));
      destination.append(identifiers);
      const findIds = {
        matrix: "Use the employee's full local Matrix ID, including the homeserver name.",
        rocket_chat: "Use the permanent ID of a verified local human account, not a username or the Post as user.",
        zoho_cliq: "Ask the Cliq admin for the employee's numeric Zoho user ID in this organization.",
        discord: "In Discord, enable Developer Mode and copy the user and text channel IDs from the approved server.",
        slack: "In the intended Slack channel, ask the employee to run /openemployee connection.",
        teams: "In the bot's personal Teams chat, ask the employee to choose Show connection IDs from the app.",
        google_chat: "Ask the employee to send openemployee connection in the bot's Google Chat direct message.",
        zoom_chat: "Get the exact Zoom user ID and personal JID for this employee. Preserve the case of each ID.",
        line_works: "Use the employee's primary-domain directory user ID. Their one-to-one conversation uses the same ID.",
        webex: "Obtain the employee's Webex person ID and their direct room ID with this bot from a trusted Webex administrator.",
        mattermost: "Use the Mattermost user ID and the existing direct channel ID between this employee and the bot."
      };
      destination.append(node("p", findIds[selected.provider] + " Verify the IDs against your company records before linking."));
      if (matrix) {
        identifiers.append(node("small", "Sender: " + selected.matrix_sender),
          node("small", "Service URL: " + selected.audience));
        destination.append(node("p", "Only new !openemployee commands from this person can start tasks. Everyone in the room can see the request."));
      }
      if (rocketChannel) {
        identifiers.append(node("small", "Post as user ID: " + selected.rocket_post_as));
        destination.append(node("p", "Use this URL for the Message Sent outgoing integration:"),
          node("code", selected.audience, "hook-proof"),
          node("p", "Use !openemployee as the trigger. Turn off scripts, edits, impersonation and Word Placement Anywhere."));
      }
      if (cliqChannel) {
        identifiers.append(node("small", "US extension: " + selected.cliq_extension));
        destination.append(node("p", "Set the webhook URL on the /openemployee extension:"),
          node("code", selected.audience, "hook-proof"),
          node("p", "Use one approved channel. Treat requests as visible to channel members. No replies or approvals."));
      }
      if (discord) {
        identifiers.append(node("small", "Application: " + selected.application_id),
          node("small", "Command: " + selected.command_id));
        destination.append(node("p", "Set this Interactions Endpoint URL in the Discord Developer Portal:"),
          node("code", selected.audience, "hook-proof"));
      }
      if (google) {
        destination.append(node("small", "Chat domain: " + selected.realm),
          node("p", "Use this exact HTTPS endpoint for the Workspace add-on:"),
          node("code", selected.audience, "hook-proof"));
      }
      if (direct) {
        destination.append(node("small", "Employee organization ID: " + selected.realm),
          node("small", "Webhook: " + selected.audience),
          node("p", "Incoming direct messages only. This link does not grant requester permission, send replies or enable approvals in Webex."));
      }
      if (mm) destination.append(node("small", "Server: " + selected.audience), node("small", "Mattermost team ID: " + selected.realm),
        node("p", "The poller accepts new plain-text direct messages only. Linking does not grant requester access, enable replies or accept approvals."));
      if (lineWorksChat) {
        destination.append(node("small", "Domain: " + selected.realm + " / Bot: " + selected.line_bot_id),
          node("code", selected.audience, "hook-proof"),
          node("p", "A local link cannot add a bot member."));
      }
      if (zoomChat) {
        destination.append(node("small", "Account: " + selected.realm + " / Bot: " + selected.bot_jid),
          node("p", "Set the Zoom bot endpoint to this exact URL:"), node("code", selected.audience, "hook-proof"),
          node("p", "Only private commands can create tasks. Replies and approvals are unavailable."));
      }
      if (!people.length || !seats.length) {
        destination.append(node("p", "Set up an active employee and a worker in the connection's team first."));
        return;
      }
      const person = picker("Select an employee", people, p => p.name);
      const worker = picker("Select a worker", seats, s => s.team === s.name ? s.name : s.name + " / " + s.team);
      const actor = input("text", { required: true, autocomplete: "off", maxLength: slack ? 32 : google ? 38 : 36,
        placeholder: slack ? "U0123456789" : google ? "users/123456789" : "Entra object UUID" });
      const channel = input("text", { required: true, autocomplete: "off", maxLength: slack ? 32 : 512,
        placeholder: slack ? "C0123456789" : google ? "spaces/DM1" : "Exact Bot Framework conversation ID" });
      if (lineWorksChat) {
        Object.assign(actor, { maxLength: 128, pattern: "(?![0-9]+$)(?![Mm][Ee]$)(?=.*[A-Za-z0-9])[A-Za-z0-9_\\-]+",
          spellcheck: false, placeholder: "Directory user ID" });
      } else if (matrix) {
        Object.assign(actor, { maxLength:255, placeholder:"@employee:" + selected.realm, spellcheck:false });
        Object.assign(channel, { readOnly:true, value:selected.matrix_room });
      } else if (rocketChannel) {
        Object.assign(actor, {pattern:rocketId, maxLength:64, placeholder:"Employee user ID", spellcheck:false});
        Object.assign(channel, {readOnly:true, value:selected.rocket_channel});
      } else if (cliqChannel) {
        Object.assign(actor, {pattern:zohoId, inputMode:"numeric", maxLength:32, placeholder:"Zoho user ID", spellcheck:false});
        Object.assign(channel, {readOnly:true, value:selected.cliq_chat});
      } else if (discord) {
        for (const control of [actor, channel]) {
          Object.assign(control, { pattern:discordIdPattern, inputMode:"numeric", maxLength:20,
            spellcheck:false, placeholder:"15 to 20 digits" });
        }
      } else if (mm) {
        for (const control of [actor, channel]) {
          control.pattern = "[a-z0-9]{26}";
          control.maxLength = 26;
          control.placeholder = "26 lowercase letters or digits";
          control.spellcheck = false;
        }
      } else if (direct) {
        for (const control of [actor, channel]) {
          control.maxLength = 256;
          control.pattern = webexIdPattern;
          control.spellcheck = false;
        }
        actor.placeholder = "Employee's Webex person ID";
        channel.placeholder = "Verified direct room ID";
      } else if (zoomChat) {
        Object.assign(actor, { maxLength: 128, pattern: zoomIdPattern, spellcheck: false, placeholder: "Employee's Zoom user ID" });
        Object.assign(channel, { maxLength: 141, pattern: zoomJidPattern, spellcheck: false, placeholder: "user-id@xmpp.zoom.us" });
      } else if (slack) {
        actor.pattern = "[UW][A-Z0-9]{2,31}";
        channel.pattern = "[CG][A-Z0-9]{2,31}";
      }
      const confirmation = node("section", "", "chat-confirmation");
      confirmation.setAttribute("aria-live", "polite");
      function nextSteps(review) {
        mapping.hidden = false;
        const next = node("div", "", "chat-next");
        next.tabIndex = -1;
        const test = slack ? "Ask the employee to mention the bot in the linked Slack channel."
          : matrix || rocketChannel ? "Ask the employee to post !openemployee followed by a plain-text request in the approved room."
          : cliqChannel ? "Ask the employee to use /openemployee followed by a plain-text request in the approved channel."
          : discord ? "Ask the employee to use /openemployee in the linked Discord channel."
          : "Ask the employee to send a private request to the bot in " + provider + ".";
        next.append(node("strong", "Both links confirmed. Test a request"),
          node("p", test + " Check that the new task appears for " + review.worker + "."));
        if (review.paused) next.append(node("p", "The worker is paused. Requests will wait.", "usage-alert"));
        if (!privateRoute && !discord && !matrix && !rocketChannel && !cliqChannel) next.append(node("small", "Private results and card approvals need separate authorization."));
        else next.append(node("small", "This service cannot deliver results or approve actions."));
        confirmation.replaceChildren(next);
        focus(next);
      }
      const mapping = form(async () => {
        if (mapping.hidden) return;
        confirmation.replaceChildren();
        const request = {
          connection: selected.id, actor: selected.provider === "teams" ? actor.value.trim().toLowerCase() : actor.value.trim(), employee: person.value,
          conversation: lineWorksChat ? actor.value.trim() : channel.value.trim(), seat: worker.value
        };
        const preview = await post(intake + "/preview", request);
        if (!active() || !mapping.isConnected) return;
        const matches = data => data?.review?.app?.id === selected.id &&
          data.review.app.provider === selected.provider &&
          Object.keys(request).every(key => data.review.route?.[key] === request[key]) &&
          typeof data.digest === "string" && /^[a-f0-9]{64}$/.test(data.digest) &&
          typeof data.linked === "boolean" && typeof data.routed === "boolean";
        if (!matches(preview)) throw new Error("The links changed. Check the employee and worker again.");
        const { review, digest, linked, routed } = preview;
        const { route } = review;
        const labels = node("dl", "", "hook-keys");
        for (const [title, value] of [
          ["Connection", review.app.label + " / " + review.app.realm],
          [linked ? "Already linked" : "Link member", route.actor + " to " + review.employee + " (" + route.employee + ")"],
          [routed ? "Already routed" : "Route conversation", route.conversation + " to " + review.team + " / " + review.worker + " (" + route.seat + ")"]
        ]) labels.append(node("dt", title), node("dd", value));
        confirmation.append(node("h3", "Check both links"), labels);
        if (linked && routed) {
          nextSteps(review);
          return;
        }
        if (review.paused) confirmation.append(node("p", "The worker is paused. Requests will wait.", "usage-alert"));
        confirmation.append(node("p", matrix || rocketChannel || cliqChannel ? "Only this person's commands in the approved room can use the link. The service cannot post results or approvals."
          : discord ? "Only this person's command in this channel can use the link. Other members need their own link."
          : privateRoute ? "Only this person's direct conversation with the bot can use this link."
          : "The member identity applies across this connection. The conversation routes requests from every linked employee with permission to ask this worker."));
        function checkSave() {
          mapping.hidden = true;
          const reason = node("p", "Links not confirmed. Check their status before making changes.");
          reason.id = "chat-link-status";
          const current = () => active() && check.isConnected;
          function guide(message, reviewAgain = false) {
            reason.textContent = message;
            check.classList.toggle("secondary", reviewAgain);
            edit.classList.toggle("secondary", !reviewAgain);
            focus(reviewAgain ? edit : check);
          }
          const check = button("Check saved links", () => run(async () => {
            if (!current()) return;
            let result;
            try { result = await post(intake + "/preview", request); }
            catch (error) {
              if (!current()) return;
              guide(error.status === 409 ? error.message :
                "Could not check the links. Check your access and connection, then try again.");
              return;
            }
            if (!current()) return;
            if (!matches(result)) {
              guide("The response does not match these links. Check again before making changes.");
            } else if (result.digest !== digest) {
              guide("Settings changed since the save. Review both links again.", true);
            } else if (result.linked && result.routed) {
              nextSteps(result.review);
            } else {
              guide((result.linked ? "Only the account is linked." :
                result.routed ? "Only the conversation is routed." : "Neither link was found.") +
                " Review both links before saving.", true);
            }
          }), "");
          const edit = button("Back to form", () => {
            if (!current()) return;
            mapping.hidden = false;
            confirmation.replaceChildren();
            actor.focus();
          });
          for (const control of [check, edit]) control.setAttribute("aria-describedby", reason.id);
          const actions = node("div", "", "local-buttons");
          actions.append(check, edit);
          const details = node("details", "", "chat-guide");
          details.append(node("summary", "Original link details"), labels);
          confirmation.replaceChildren(node("strong", review.employee + " to " + review.worker),
            node("small", provider + " / " + review.app.label), reason, actions, details);
          focus(check);
        }
        const save = button("Connect conversation", () => run(async () => {
          if (!save.isConnected) return;
          save.remove();
          let result;
          try { result = await post(intake, { route, digest }); }
          catch { /* Read the current links before offering a new save. */ }
          if (!active() || !mapping.isConnected) return;
          if (matches(result) && result.digest === digest && result.linked && result.routed) {
            nextSteps(result.review);
            return;
          }
          checkSave();
        }), "");
        confirmation.append(save);
        setTimeout(() => { if (save.isConnected) save.focus(); }, 0);
      });
      mapping.addEventListener("input", () => confirmation.replaceChildren());
      mapping.append(node("p", "The worker owner must allow requests from this employee first. Existing links will not be replaced."),
        field(actorLabel, actor), field("Employee", person),
        ...(lineWorksChat ? [] : [field(conversationLabel, channel)]), field("Worker", worker),
        button("Review links"));
      destination.append(mapping, confirmation);
    }
    app.onchange = choose;
    links.append(field("Chat connection", app), destination);
    connect = id => {
      app.value = id;
      choose();
      showLinks(true);
      app.focus();
    };
    if (resumed && !missing) {
      connect(resumed.id);
      if (returning) focus(app);
    }
  }
  const recovery = node("div", "", "slack-recovery");
  const receipt = node("div", "", "slack-receipt"), recent = node("div");
  const saved = new Map(catalog.items.map(app => [app.spec.id, app]));
  function slackCaption() {
    const known = [...saved.values()];
    if (known.some(app => ["creating", "uncertain"].includes(app.state))) return "Check app creation";
    return known.some(app => app.state === "created") ? "Finish Slack installation" : "Mentions and optional private results";
  }
  for (const app of catalog.items) recent.append(registration(app));
  const lookup = input("text", {required:true, autocomplete:"off", spellcheck:false,
    placeholder:"Connection UUID from the preview or callback"});
  const finder = form(async () => {
    clear();
    const id = lookup.value.trim().toLowerCase();
    if (!setupUUID.test(id)) return;
    const result = await readReceipt(id, saved.get(id));
    if (!active() || !slackPanel.open || lookup.value.trim().toLowerCase() !== id) return;
    if (result) showReceipt(result);
    else {
      const notice = node("p","Could not confirm this setup. Check the connection ID with the workspace owner before creating an app.", "usage-alert");
      notice.setAttribute("role","alert");
      notice.tabIndex = -1;
      receipt.replaceChildren(notice);
      recent.hidden = true;
      focus(notice);
    }
  }, "slack-finder");
  lookup.oninput = () => {
    lookup.setCustomValidity(!lookup.value || setupUUID.test(lookup.value.trim()) ? "" : "Enter the complete connection UUID.");
    receipt.replaceChildren();
    recent.hidden = false;
  };
  finder.append(field("Existing Slack connection ID",lookup),button("Find Slack setup"));
  const newSlack = node("h3", "New Slack app");
  slackPanel.append(finder, receipt, recent, recovery, newSlack);
  const name = input("text", { required: true, value: "OpenEmployee", maxLength: 35 });
  const workspace = input("text", { required: true, placeholder: "T0123456789", pattern: "T[A-Z0-9]{2,31}" });
  const origin = input("url", { required: true, value: location.protocol === "https:" ? location.origin : "",
    placeholder: "https://work.example.org" });
  const team = node("select");
  team.add(new Option("All teams", ""));
  for (const item of teams.items) team.add(new Option(item.label, item.id));
  const results = input("checkbox"), org = input("checkbox");
  const review = node("section");
  let version = 0;
  function clear() {
    version++;
    token.value = "";
    review.replaceChildren();
  }
  async function readReceipt(id, expected) {
    try {
      const item = await api(path + "/" + id);
      if (item?.spec?.id !== id || !/^[a-f0-9]{64}$/.test(item.digest)
          || !Object.hasOwn(status,item.state)) return;
      if (["created","installed"].includes(item.state) &&
          (typeof item.app_id !== "string" || !/^A[A-Z0-9]{2,31}$/.test(item.app_id))) return;
      if (expected && (expected.digest !== item.digest ||
          (expected.app_id && expected.app_id !== item.app_id) ||
          Object.entries(expected.spec).some(([key,value]) => item.spec[key] !== value))) return;
      return item;
    } catch { /* A failed read says nothing about the original write. */ }
  }
  function showReceipt(item, refusal) {
    const id = item.spec.id;
    saved.set(id,item);
    labelPanel(slackPanel, slackCaption());
    const index = catalog.items.findIndex(app => app.spec.id === id);
    if (index >= 0) recent.children[index].replaceWith(registration(item));
    recent.hidden = true;
    finder.hidden = setup.hidden = newSlack.hidden = false;
    recovery.replaceChildren();
    recovery.classList.remove("chat-registration");
    lookup.value = id;
    lookup.setCustomValidity("");
    const row = registration(item);
    if (refusal && item.state === "rejected") row.append(node("p", refusal, "usage-alert"));
    row.tabIndex = -1;
    receipt.replaceChildren(row);
    focus(row);
  }
  slackPanel.addEventListener("toggle", () => { if (!slackPanel.open) clear(); });
  function hold(plan, digest, conflict, refusal) {
    clear();
    labelPanel(slackPanel, "Check app creation");
    finder.hidden = recent.hidden = true;
    receipt.replaceChildren();
    setup.hidden = newSlack.hidden = true;
    const title = node("strong", "Check whether Slack created the app");
    const reason = node("p", "No confirmation arrived. Do not create another app or change its name to try again.");
    reason.setAttribute("role", "status");
    const check = button("Check creation status", () => run(async () => {
      const item = await readReceipt(plan.id, {spec:plan, digest});
      if (!active() || !check.isConnected) return;
      if (item && ["created", "installed", "rejected"].includes(item.state)) {
        showReceipt(item, refusal);
        return;
      }
      reason.textContent = item && ["creating", "uncertain"].includes(item.state) ? status[item.state]
        : "Still unconfirmed. A missing record does not mean creation failed. Check the original app with the workspace owner.";
      focus(check);
    }), "");
    recovery.classList.add("chat-registration");
    recovery.replaceChildren(title, node("small", plan.name + " / " + plan.workspace), reason,
      node("div", "Connection: " + plan.id), check,
      node("p", "Ask the workspace owner to match this ID to the app's callbacks before an operator recovers it."),
      link("Check Your Apps in Slack", "https://api.slack.com/apps"),
      node("code", "openemployee chat-setup slack reconcile --help", "hook-proof"));
    if (conflict) {
      reason.before(node("p", conflict, "usage-alert"));
      reason.textContent = "Check the original request before creating another app.";
    }
    focus(check);
  }
  const setup = form(async () => {
    if (setup.hidden || !slackPanel.open) return;
    clear();
    const ticket = version;
    const request = {
      id: crypto.randomUUID(), workspace: workspace.value.trim(), name: name.value.trim(),
      origin: origin.value.trim().replace(/\/$/, ""), team_id: team.value || null,
      deliver_results: results.checked, organization_token: org.checked
    };
    const existing = [...saved.values()].find(a => a.state !== "rejected" && a.spec.workspace === request.workspace &&
      a.spec.name.toLowerCase() === request.name.toLowerCase());
    if (existing) {
      const warning = node("p", "This workspace already has a setup for that name. Find Slack setup using connection ID " + existing.spec.id + ".", "usage-alert");
      warning.tabIndex = -1;
      review.append(warning);
      focus(warning);
      return;
    }
    const result = await post(path + "/preview", request);
    if (!active() || !slackPanel.open || version !== ticket) return;
    const { plan, manifest, digest } = result;
    if (!plan || !digest || Object.entries(request).some(([k, value]) => plan[k] !== value)) {
      throw new Error("The preview does not match your Slack settings. Review them again.");
    }
    const details = node("details", "", "hook-detail");
    details.append(node("summary", "Inspect Slack manifest"), node("pre", JSON.stringify(manifest, null, 2), "hook-proof"));
    review.append(node("h3", "Review " + plan.name), node("p", "Workspace " + plan.workspace + " / " + team.selectedOptions[0].text),
      node("small", "Keep this connection ID to resume setup: " + plan.id),
      node("p", "Mentions and /openemployee commands will go to " + plan.origin + "."),
      node("small", "Bot permissions: " + manifest.oauth_config.scopes.bot.join(", ")), details);
    if (!catalog.credential_key || !window.isSecureContext) {
      review.append(node("p", !catalog.credential_key ? "Set the server credential key before creating this app." : "Open the Work Desk over HTTPS to continue."));
      return;
    }
    const submit = form(async () => {
      if (version !== ticket || !submit.isConnected || !slackPanel.open) return;
      const data = { plan, digest, configuration_token: token.value.trim() };
      clear();
      try {
        const confirmation = await post(path, data);
        if (confirmation?.connection !== plan.id) throw new Error();
      } catch (error) {
        if (!active()) return;
        if ([400, 401, 403, 422].includes(error.status)) throw error;
        if (error.status === 409 && error.code === "slack_validation_failed") {
          const warning = node("p", error.message + " Review your settings and choose Preview app again.", "usage-alert");
          warning.tabIndex = -1;
          warning.setAttribute("role", "alert");
          review.replaceChildren(warning);
          focus(warning);
          return;
        }
        // A provider rejection after dispatch has a journal record. Check the
        // exact receipt before offering to review another creation request.
        const refusal = error.status === 409 && error.code === "slack_creation_rejected" ? error.message : null;
        if (refusal) {
          const item = await readReceipt(plan.id, {spec:plan, digest});
          if (!active()) return;
          if (item?.state === "rejected") return showReceipt(item, refusal);
        }
        hold(plan, digest, error.status === 409 ? error.message : null, refusal);
        return;
      } finally {
        data.configuration_token = "";
      }
      if (!active()) return;
      const item = await readReceipt(plan.id, {spec:plan,digest});
      if (!active()) return;
      if (item && ["created","installed"].includes(item.state)) showReceipt(item);
      else hold(plan,digest);
    });
    submit.append(link("Generate an App Configuration Token in Slack", "https://api.slack.com/apps"),
      field("App Configuration Token", token),
      node("small", "Use a current configuration token for this workspace. OpenEmployee uses it for validation and creation only."),
      button("Validate and create app"));
    review.append(submit);
    setTimeout(() => { if (token.isConnected) token.focus(); }, 0);
    return "Review the requested permissions before creating this app.";
  });
  setup.addEventListener("input", clear);
  setup.append(field("App name", name), field("Slack workspace ID", workspace),
    field("Public Work Desk origin", origin), field("OpenEmployee team", team),
    field("Send approved results by private message", results),
    field("Use an organization-level configuration token", org), button("Preview app"));
  slackPanel.append(setup, review);
  const teamsPanel = teamsPackage({ node, input, field, button, form, active, api, post, run, reload, connect,
    selected: typeof selected === "string" ? selected : undefined,
    teams: teams.items, connections: apps.items.filter(app => app.provider === "teams") });
  const google = node("details", "", "hook-detail");
  const googleName = input("text", { required: true, value: "OpenEmployee", minLength: 3, maxLength: 25 });
  const project = input("text", { required: true, inputMode: "numeric", pattern: "[1-9][0-9]{0,19}" });
  const domain = input("text", { required: true, maxLength: 128 });
  const site = input("url", { required: true, value: location.protocol === "https:" ? location.origin : "",
    placeholder: "https://work.example.org" });
  const scope = team.cloneNode(true);
  scope.value = "";
  const check = node("section", "", "google-connection-review");
  const googlePath = "/chat-setup/google";
  let googleId, googleRevision = 0;
  const googleValues = () => ({
    id: googleId, label: googleName.value.trim(), project_number: project.value.trim(),
    domain_id: domain.value.trim(), origin: site.value.trim().replace(/\/$/, ""), team_id: scope.value || null
  });
  const prepare = form(async () => {
    if (prepare.hidden) return;
    check.replaceChildren();
    googleId ||= crypto.randomUUID();
    const ticket = ++googleRevision, request = googleValues();
    const matches = plan => plan && Object.keys(plan).length === Object.keys(request).length &&
      Object.entries(request).every(([key, value]) => plan[key] === value);
    const current = () => active() && prepare.isConnected && googleRevision === ticket && matches(googleValues());
    const valid = receipt => matches(receipt?.review?.plan) &&
      receipt.review.audience === request.origin + "/api/v1/ingress/google-chat/" + request.id &&
      receipt.review.service_account === "service-" + request.project_number + "@gcp-sa-gsuiteaddons.iam.gserviceaccount.com";
    const preview = await post(googlePath + "/preview", request);
    if (!current()) return;
    if (!valid(preview) || typeof preview.digest !== "string" || !/^[a-f0-9]{64}$/.test(preview.digest)) {
      throw new Error("The Google Chat preview does not match your settings. Review the details and try again.");
    }
    const { review, digest } = preview;
    const { plan, audience, service_account } = review;
    const fields = node("dl", "", "hook-keys");
    for (const [label, value] of [
      ["Connection", plan.id], ["Project", plan.project_number], ["Chat domain", plan.domain_id], ["Team", scope.selectedOptions[0].text],
      ["Google service account", service_account], ["HTTPS endpoint", audience]
    ]) fields.append(node("dt", label), node("dd", value));
    const confirmed = () => reload("Local Google Chat receiver saved.", {google:plan.id});
    const save = button("Register Google Chat connection", () => run(async () => {
      if (!current() || !save.isConnected) return;
      save.remove();
      let saved;
      try { saved = await post(googlePath, { plan, digest }); }
      catch (error) {
        if (!current()) return;
        if ([400, 401, 403, 409, 422].includes(error.status)) {
          check.replaceChildren();
          throw error;
        }
      }
      if (!current()) return;
      if (valid(saved) && saved.digest === digest) return confirmed();
      checkReceiverSave({ node, button, run, api, current, confirmed, path: googlePath, provider: "Google Chat",
        plan, digest, setup: prepare, review: check, fields, label: googleName });
    }), "");
    check.append(node("h3", "Review " + plan.label), fields,
      node("p", "This saves a local connection. Configure the add-on and approve its installation separately in Google."), save);
    focus(save);
  });
  function changeGoogle() {
    googleRevision++;
    googleId = undefined;
    check.replaceChildren();
  }
  prepare.addEventListener("input", changeGoogle);
  prepare.addEventListener("change", changeGoogle);
  prepare.append(field("Google Chat app name", googleName), field("Cloud project number", project),
    field("Chat domain ID", domain), node("small", "Use the Chat user domainId from your organization, not the email domain."),
    field("Google callback origin", site), field("Team for Google Chat", scope), button("Review Google Chat connection"));
  google.append(node("summary", "Google Chat"), node("p", "Receive plain text from a verified employee in a direct message to the bot. Group conversations and result delivery are unavailable."),
    node("p", "After registration, use the setup command to stage a disabled Google Workspace add-on in an empty project."),
    node("code", "openemployee chat-setup google --help"), prepare, check);
  for (const [provider, panel, caption] of [
    ["slack", slackPanel, slackCaption()],
    ["teams", teamsPanel, "Personal chat and optional private results"],
    ["google_chat", google, "Direct requests and acknowledgment"],
    ["webex", webex.panel, "Direct requests only"],
    ["zoom_chat", zoom.panel, "Private commands only"],
    ["mattermost", mattermost.panel, "Direct requests by polling"],
    ["discord", discordSetup({ node, input, field, button, form, post, active, reload, saveReceiver, teams:teams.items }), "Server commands and private acknowledgment"],
    ["matrix", matrixSetup({ node, input, field, button, form, api, post, active, reload, teams:teams.items }), "Commands in one approved room"],
    ["rocket_chat", rocket.panel, "Requests in one channel"],
    ["zoho_cliq", cliq.panel, "US extension commands in one channel"],
    ["line_works", line.panel, "Private requests from selected members"]
  ]) {
    labelPanel(panel, caption);
    const header = panel.querySelector("summary");
    header.after(responsibilities(node, provider));
    panels.append(panel);
  }
}

const setupUUID = /^(?!00000000-0000-0000-0000-000000000000$)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const teamsId = setupUUID;

// Read the reviewed receiver after an ambiguous save. Never retry the write here.
function checkReceiverSave({ node, button, run, api, current, confirmed, path, provider, kind, plan, digest, setup, review, fields, label }) {
  setup.hidden = true;
  review.dataset.pending = "true";
  const heading = node("h3", "Check the save for " + plan.label);
  const reason = node("p", "Save not confirmed. Check this connection before trying again.", "usage-alert");
  reason.setAttribute("role", "status");
  reason.id = "receiver-status-" + plan.id;
  const restoreFocus = () => setTimeout(() => {
    if (current() && check.isConnected) check.focus();
  }, 0);
  const check = button("Check " + provider + " connection", () => run(async () => {
    if (!current() || !check.isConnected) return;
    let receipt;
    try {
      receipt = await api(path + "/" + plan.id);
    } catch (error) {
      if (!current()) return;
      reason.textContent = error.status === 409
        ? "The receiver has changed. Ask a company admin to check the settings. Do not register another one."
        : error.status === 404
        ? "No active receiver found for this ID. Ask a company admin to check the bot before reviewing the same settings again."
        : "Could not check this receiver. Check your access and connection, then try the status check again.";
      back.hidden = error.status !== 404;
      restoreFocus();
      return;
    }
    if (!current()) return;
    if (receipt?.connection === plan.id && receipt.digest === digest && (!kind || receipt.provider === kind)) return confirmed();
    back.hidden = true;
    reason.textContent = "The saved connection does not match this review. Ask a company admin to check the receiver. Do not register another one.";
    restoreFocus();
  }), "");
  const back = button("Review original settings", () => {
    if (!current() || back.hidden) return;
    setup.hidden = false;
    delete review.dataset.pending;
    review.replaceChildren();
    label.focus();
  });
  check.setAttribute("aria-describedby", reason.id);
  back.hidden = true;
  const actions = node("div", "", "local-buttons");
  actions.append(check, back);
  review.replaceChildren(heading, reason, actions, fields);
  restoreFocus();
}

function teamsConnection({ node, input, field, button, form, active, api, post, run, reload, teams, first }) {
  const section = node("details", "", "hook-detail teams-connection");
  section.open = first;
  section.append(node("summary", "Add a Teams connection"),
    node("p", "Use the tenant and client IDs from your bot's existing Microsoft Entra registration. This saves a local receiver only. It does not register an app with Microsoft, grant Graph access or enable private result delivery."));
  const label = input("text", { required: true, maxLength: 80, placeholder: "Operations bot" });
  const team = node("select");
  team.setAttribute("aria-label", "Team for Teams");
  team.add(new Option("All teams", ""));
  for (const item of teams) team.add(new Option(item.label, item.id));
  const uuid = () => input("text", { required: true, maxLength: 36, spellcheck: false, autocomplete: "off" });
  const tenant = uuid(), bot = uuid();
  const service = input("url", { required: true, spellcheck: false, autocomplete: "off" });
  const hint = node("small", "Verify the exact regional URL with your bot administrator. Use https://smba.trafficmanager.net/ followed by your region. Keep the original case and trailing slash. This is different from the Azure Bot messaging endpoint.");
  hint.id = "teams-service-hint";
  service.setAttribute("aria-describedby", hint.id);
  const review = node("section", "", "teams-connection-review");
  const path = "/chat-setup/teams";
  let revision = 0;
  let id;
  const values = () => ({
    id, label: label.value.trim(), team_id: team.value || null, tenant_id: tenant.value.trim().toLowerCase(),
    bot_id: bot.value.trim().toLowerCase(), service_url: service.value.trim()
  });
  function changed() {
    revision++;
    id = undefined;
    review.replaceChildren();
    label.setCustomValidity(label.value && !label.value.trim() ? "Enter a name for this connection." : "");
    for (const item of [tenant, bot]) {
      item.setCustomValidity(!item.value || teamsId.test(item.value.trim()) ? "" : "Enter the complete nonzero UUID from Microsoft Entra.");
    }
    service.setCustomValidity(!service.value || /^https:\/\/smba\.trafficmanager\.net\/[a-zA-Z0-9-]{1,64}\/?$/.test(service.value.trim())
      ? "" : "Enter the exact HTTPS service URL on smba.trafficmanager.net with a single regional path.");
  }
  const setup = form(async () => {
    if (setup.hidden) return;
    review.replaceChildren();
    id ||= crypto.randomUUID();
    const ticket = ++revision, request = values();
    const matches = plan => plan && Object.keys(plan).length === Object.keys(request).length &&
      Object.entries(request).every(([key, value]) => plan[key] === value);
    const current = () => active() && setup.isConnected && revision === ticket && matches(values());
    const report = error => {
      if (!current()) return;
      const problem = node("p", error.message || "Could not confirm this Teams connection.", "notice error");
      problem.setAttribute("role", "alert");
      problem.tabIndex = -1;
      review.replaceChildren(problem);
      setTimeout(() => { if (current() && problem.isConnected) problem.focus(); }, 0);
    };
    try {
      const { review: preview, digest } = await post(path + "/preview", request);
      if (!current()) return;
      if (!matches(preview?.plan) || typeof digest !== "string" || !digest ||
          preview.signing_keys !== "https://login.botframework.com/v1/.well-known/keys") {
        throw new Error("The connection preview does not match your settings. Review the details and try again.");
      }
      const { plan } = preview;
      const fields = node("dl", "", "hook-keys");
      for (const [name, value] of [
        ["Connection", plan.id], ["Team", team.selectedOptions[0].text], ["Tenant ID", plan.tenant_id],
        ["Bot ID", plan.bot_id], ["Bot Framework service URL", plan.service_url], ["Signing keys", preview.signing_keys]
      ]) fields.append(node("dt", name), node("dd", value));
      const heading = node("h3", "Review " + plan.label);
      heading.tabIndex = -1;
      const confirmed = () => reload("", plan.id);
      const checkSave = () => checkReceiverSave({ node, button, run, api, current, confirmed, path, provider: "Teams",
        plan, digest, setup, review, fields, label });
      const save = button("Save Teams connection", () => run(async () => {
        if (!current() || !save.isConnected) return;
        try {
          const saved = await post(path, { plan, digest });
          if (!current()) return;
          if (saved?.connection !== plan.id) return checkSave();
          await confirmed();
        } catch (error) {
          if (!current()) return;
          if ([400, 401, 403, 409, 422].includes(error.status)) report(error);
          else checkSave();
        }
      }), "");
      review.append(heading, fields, node("p", "Check the tenant, bot, team and regional service URL before saving. Employees still need a verified conversation and requester permission."), save);
      setTimeout(() => { if (current() && heading.isConnected) heading.focus(); }, 0);
    } catch (error) { report(error); }
  });
  setup.addEventListener("input", changed);
  setup.addEventListener("change", changed);
  setup.append(field("Teams connection name", label), field("Team for Teams", team),
    field("Microsoft tenant ID", tenant), field("Bot app ID", bot),
    field("Bot Framework service URL", service), hint, button("Review Teams connection"));
  section.append(setup, review);
  return section;
}

function teamsPackage({ node, input, field, button, form, active, api, post, connections, teams, run, reload, selected, connect }) {
  const panel = node("details", "", "hook-detail teams-package");
  panel.append(node("summary", "Microsoft Teams"));
  panel.open = Boolean(selected);
  if (!crypto.subtle || !crypto.randomUUID) {
    panel.append(node("p", "Open the Work Desk over HTTPS in a browser that supports checksum verification to set up Teams."));
    return panel;
  }
  const saved = connections.find(app => app.id === selected);
  if (selected && !saved) {
    panel.append(node("p", "The saved connection is unavailable. Check that it is enabled, then refresh Administration.", "usage-alert"));
  }
  if (!connections.length) panel.append(node("p", "Start with your Microsoft admin: register a single-tenant Entra app. If you have one, add its bot below."));
  panel.append(teamsConnection({ node, input, field, button, form, active, api, post, run, reload, teams, first: !connections.length }));
  if (!connections.length) return panel;
  panel.append(node("h3", "Personal Teams app"),
    node("p", "Prepare an OpenEmployee app for personal chats. This creates a ZIP locally. It does not contact Microsoft, change your connection or install the app."));
  const connection = node("select");
  connection.required = true;
  connection.setAttribute("aria-label", "Teams connection");
  connection.add(new Option("Select a Teams connection", ""));
  for (const app of connections) connection.add(new Option(app.label + " / " + app.id.slice(0, 8), app.id));
  if (saved) connection.value = saved.id;
  else if (!selected && connections.length === 1) connection.value = connections[0].id;
  const identity = hint("teams-connection-hint", "", connection);
  identity.setAttribute("role", "status");
  function identify() {
    const app = connections.find(a => a.id === connection.value);
    identity.replaceChildren();
    if (app) identity.append(node("strong", "Local receiver saved. "), "Microsoft approval and personal installation have not been verified here.",
      node("br"), "Tenant ID: " + app.realm, node("br"), "Connection: " + app.id);
    identity.hidden = !app;
  }
  identify();
  connection.addEventListener("change", identify);
  const jump = button("Link a personal Teams chat", () => {
    if (connections.some(a => a.id === connection.value)) connect(connection.value);
  });
  const handoff = node("div", "", "chat-next");
  handoff.append(node("strong", "Already installed for this employee?"), jump);
  function updateLink() { handoff.hidden = !connection.value; }
  connection.addEventListener("change", updateLink);
  updateLink();
  const address = placeholder => input("url", { required: true, maxLength: 2048, placeholder });
  const origin = address("https://desk.example.org");
  if (location.protocol === "https:") origin.value = location.origin;
  const appId = input("text", { required: true, maxLength: 36, autocomplete: "off", spellcheck: false,
    placeholder: "UUID from your app manifest" });
  const version = input("text", { required: true, maxLength: 32, value: "1.0.0", spellcheck: false });
  const publisher = input("text", { required: true, maxLength: 32 });
  const website = address("https://example.org");
  const privacy = address("https://example.org/privacy");
  const terms = address("https://example.org/terms");
  const review = node("section", "", "teams-review");
  const generate = button("Generate app ID", () => {
    if (appId.value.trim()) return;
    appId.value = crypto.randomUUID();
    appId.dispatchEvent(new Event("input", { bubbles: true }));
    appId.focus();
  });
  const inputs = { connection, origin, app_id: appId, app_version: version, developer_name: publisher,
    website_url: website, privacy_url: privacy, terms_url: terms };
  const values = () => Object.fromEntries(Object.entries(inputs).map(([key, el]) => [key, el.value.trim()]));
  function validate() {
    appId.setCustomValidity(!appId.value || teamsId.test(appId.value.trim()) ? "" : "Enter a nonzero Teams manifest UUID, or clear this field to generate a new ID.");
    const parts = version.value.trim().split(".");
    version.setCustomValidity(!version.value || (parts.length === 3 && parts.every(n =>
      /^(0|[1-9][0-9]*)$/.test(n) && Number(n) <= 4294967295)) ? "" : "Enter a version such as 1.0.0, without leading zeros.");
    publisher.setCustomValidity(publisher.value && !publisher.value.trim() ? "Enter the publisher's name." : "");
    for (const el of [origin, website, privacy, terms]) {
      const raw = el.value.trim();
      let url;
      if (raw) {
        try { url = new URL(raw); } catch { /* Report invalid domains with the same field hint. */ }
      }
      let reason = "";
      if (raw && (!url || url.protocol !== "https:" || url.username || url.password || /[?#]/.test(raw) ||
          url.hostname === "localhost" || url.hostname.startsWith("[") || /^[0-9.]+$/.test(url.hostname))) {
        reason = "Use an HTTPS domain without sign-in details, a query string or a fragment.";
      } else if (el === origin && raw && url.pathname !== "/") {
        reason = "Use the public API origin without a path, for example https://desk.example.org.";
      }
      el.setCustomValidity(reason);
    }
  }
  let generation = 0;
  function clear() {
    generation++;
    validate();
    generate.disabled = Boolean(appId.value.trim());
    review.replaceChildren();
  }
  const setup = form(async () => {
    clear();
    const ticket = generation, snapshot = values();
    const current = () => active() && setup.isConnected && generation === ticket &&
      Object.entries(inputs).every(([key, el]) => snapshot[key] === el.value.trim());
    function focus(el) {
      setTimeout(() => { if (current() && el.isConnected) el.focus(); }, 0);
    }
    if (!setup.checkValidity()) {
      setTimeout(() => { if (current()) setup.reportValidity(); }, 0);
      return;
    }
    try {
      const app = connections.find(a => a.id === snapshot.connection);
      const request = { ...snapshot, app_id: snapshot.app_id.toLowerCase(), origin: new URL(snapshot.origin).origin };
      const result = await post("/chat-setup/teams/package", request);
      if (!current()) return;
      const zip = await checkedTeamsZip(result, request, app.realm);
      if (!current()) return;
      const heading = node("h3", "Review Teams package");
      heading.tabIndex = -1;
      const facts = node("dl", "", "hook-keys");
      for (const [name, value] of [
        ["Connection", result.connection], ["Tenant ID", result.tenant_id], ["Bot ID", result.bot_id],
        ["Teams app ID", result.app_id], ["Version", result.version],
        ["Messaging endpoint", result.messaging_endpoint], ["ZIP SHA-256", result.sha256]
      ]) facts.append(node("dt", name), node("dd", value));
      const manifest = node("details", "", "hook-detail");
      const code = node("pre", JSON.stringify(result.manifest, null, 2), "hook-proof");
      code.tabIndex = 0;
      code.setAttribute("aria-label", "Teams manifest JSON");
      manifest.append(node("summary", "Inspect Teams manifest"), code);
      const download = button("Download Teams ZIP", () => {
        if (!current() || !download.isConnected) return;
        const url = URL.createObjectURL(zip);
        const link = node("a");
        link.download = "openemployee-teams-" + result.app_id + "-" + result.version + ".zip";
        link.href = url;
        link.click();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
      }, "");
      const next = node("div", "", "chat-next");
      next.append(node("strong", "Next: give the endpoint to your Azure admin"),
        node("p", "Enable the Teams channel on the Azure Bot and submit the ZIP for Teams admin approval. Check tenant consent separately, then install the app for the employee."));
      review.append(heading, node("p", "ZIP checksum verified. Check the IDs and manifest before downloading."), facts, manifest, download, next);
      focus(heading);
    } catch (error) {
      if (!current()) return;
      const problem = node("p", error.message || "Could not prepare the Teams package.", "notice error");
      problem.tabIndex = -1;
      problem.setAttribute("role", "alert");
      review.replaceChildren(problem);
      focus(problem);
    }
  });
  setup.addEventListener("input", clear);
  setup.addEventListener("change", clear);
  function hint(id, message, ...controls) {
    const text = node("small", message);
    text.id = id;
    for (const control of controls) control.setAttribute("aria-describedby", id);
    return text;
  }
  setup.append(field("Teams connection", connection), identity, handoff, field("Public API origin", origin),
    hint("teams-origin-hint", "Use the HTTPS origin of your OpenEmployee API, without a path. The selected connection supplies the bot ID.", origin),
    field("Teams app ID", appId), generate,
    hint("teams-id-hint", "For a new app, generate an ID and keep it with the package. For an update, reuse the ID from manifest.json and increase the version.", appId, version),
    field("App version", version), field("Publisher name", publisher),
    hint("teams-url-hint", "Use your organization's public HTTPS pages without sign-in details, query strings or fragments.", website, privacy, terms),
    field("Publisher website", website), field("Privacy URL", privacy), field("Terms of use URL", terms),
    button("Prepare Teams package"));
  panel.append(setup, review);
  if (saved) setTimeout(() => { if (active() && panel.isConnected && panel.open) origin.focus(); }, 0);
  return panel;
}

async function checkedTeamsZip(result, request, tenant) {
  const { manifest, bot_id, app_id, version, connection, tenant_id, messaging_endpoint, sha256, zip_base64 } = result;
  if (connection !== request.connection || tenant_id !== tenant || !teamsId.test(bot_id) ||
      app_id !== request.app_id || version !== request.app_version ||
      messaging_endpoint !== request.origin + "/api/v1/ingress/teams/" + connection ||
      manifest?.id !== app_id || manifest.version !== version ||
      manifest.bots?.length !== 1 || manifest.bots[0]?.botId !== bot_id ||
      manifest.bots[0].scopes?.length !== 1 || manifest.bots[0].scopes[0] !== "personal" ||
      manifest.composeExtensions?.length !== 1 || manifest.composeExtensions[0]?.botId !== bot_id ||
      manifest.developer?.name !== request.developer_name ||
      manifest.developer.websiteUrl !== request.website_url ||
      manifest.developer.privacyUrl !== request.privacy_url ||
      manifest.developer.termsOfUseUrl !== request.terms_url) {
    throw new Error("The returned Teams package does not match the selected connection or app. Refresh and check the settings.");
  }
  let bytes;
  try {
    bytes = Uint8Array.from(atob(zip_base64), c => c.charCodeAt(0));
  } catch {
    throw new Error("The Teams package could not be decoded. Prepare it again.");
  }
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  const hash = Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
  if (hash !== sha256 || bytes[0] !== 0x50 || bytes[1] !== 0x4b || bytes[2] !== 3 || bytes[3] !== 4) {
    throw new Error("The Teams ZIP failed its integrity check. Prepare it again before downloading.");
  }
  return new Blob([bytes], { type: "application/zip" });
}
