// Only the employee's signed-in desk can finish a connection. The provider
// tab has no opener, and a callback alone never authorizes a source identity.
const google = {
  name:"Google", origin:"https://accounts.google.com",
  path:() => "/o/oauth2/v2/auth"
};
const providers = new Map([
  ["google.drive", {...google, label:"Google Drive",
    scopes:["openid","email","https://www.googleapis.com/auth/drive.readonly"],
    access:["Confirm your Google account and email address.", "View and download the files you can access in Drive."]}],
  ["google.gmail", {...google, label:"Gmail",
    scopes:["openid","email","https://www.googleapis.com/auth/gmail.readonly"],
    access:["Confirm your Google account and email address.", "Read messages and labels in your Gmail account."]}],
  ["microsoft.graph", {name:"Microsoft", label:"Microsoft Outlook", origin:"https://login.microsoftonline.com",
    path:tenant => "/" + encodeURIComponent(tenant) + "/oauth2/v2.0/authorize",
    scopes:["User.Read","Mail.Read","offline_access"],
    access:["Read your profile and mail.", "Keep access when you are away from the app."]}],
  ["linear", {name:"Linear", label:"Linear", origin:"https://linear.app", path:()=>"/oauth/authorize",
    scopes:["read"], access:["Read the teams, projects and issues you can access in Linear."]}]
]);
const identifier = value => typeof value === "string" &&
  /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i.test(value);

const readerStates = new Map([
  ["reconnect", ["Reconnect required", "Disconnect and sign in again to restore access."]],
  ["renewable", ["Renew on next use", "OpenEmployee will try to renew access the next time you read this source."]],
  ["renewing", ["Renewing", "Renewal in progress. Check again shortly."]],
  ["connected", ["Connected", ""]]
]);

function destination(provider, tenant, address) {
  const url = new URL(address);
  if (url.origin !== provider.origin || url.pathname !== provider.path(tenant) ||
      url.username || url.password || url.hash) throw new Error();
  return url.href;
}

export function personalSignIn({node, button, read, send, run, active, employee, verify,
    account, connection, manualAccount, manage}) {
  const provider = providers.get(connection.provider);
  const path = "sources/" + connection.id + "/oauth";
  const current = () => active() && account.isConnected;
  const note = text => node("p", text, "signin-note");
  const manual = (record = connection) => account.replaceChildren(manualAccount({
    ...connection, identity:record.identity ?? record.expired_manual_identity, expires_at:record.expires_at
  }));
  const verifyFirst = () => {
    account.replaceChildren(note("Verify your identity before connecting a personal account."),
      button("Go to My identity", verify));
  };
  if (!employee.verified) return verifyFirst();
  if (!provider) return manual();

  const region = node("section", "", "source-signin");
  region.setAttribute("aria-label", provider.label + " account");
  const header = node("div", "", "signin-head");
  const title = node("h4", "Personal reads: " + provider.label);
  title.tabIndex = -1;
  const status = node("span", "", "badge");
  status.setAttribute("role","status");
  header.append(title, status);
  const body = node("div", "", "signin-body");
  region.append(header,body);
  account.append(region);
  const actions = (...items) => {
    const bar = node("div","","signin-actions");
    bar.append(...items);
    return bar;
  };
  function state(text, tone = "") {
    status.textContent = text;
    status.dataset.tone = tone;
    body.replaceChildren();
  }
  function unavailable(changed = false) {
    state("Check connection","warning");
    body.append(note(changed
      ? "The connection or your access changed. Check the current status before continuing."
      : "We could not confirm the connection. Check its status before starting again."),
      actions(button("Check connection", () => run(()=>load(true)))));
    title.focus();
  }
  function operation(label, act, style = "secondary") {
    return button(label, () => run(async () => {
      if (!current()) return;
      state("Checking...");
      try {
        await act();
      } catch (error) {
        if (current()) unavailable([401,403,404,409].includes(error.status));
      }
    }), style);
  }
  async function load(focus = false) {
    if (!current()) return;
    state("Checking...");
    try {
      const result = await read(path);
      if (!current()) return;
      if (result.configured === false) return manual();
      if (!result.configured || result.provider !== connection.provider || result.purpose !== "personal_read") {
        return unavailable(true);
      }
      if (result.verified !== true) return verifyFirst();
      if (result.state === "manual") {
        if (!identifier(result.identity) || !Number.isFinite(Date.parse(result.expires_at))) return unavailable(true);
        return manual(result);
      }
      if (!identifier(result.registration) || !Array.isArray(result.scopes) ||
          result.scopes.length !== provider.scopes.length ||
          !provider.scopes.every(scope=>result.scopes.includes(scope))) return unavailable(true);
      render(result);
      if (focus) title.focus();
    } catch (error) {
      if (current()) unavailable([401,403,404,409].includes(error.status));
    }
  }
  function permissions(info) {
    const list = node("ul", "", "signin-scopes");
    for (const text of provider.access) list.append(node("li",text));
    const exact = node("details");
    exact.append(node("summary","Exact permissions"));
    for (const scope of info.scopes) exact.append(node("code",scope));
    body.append(node("strong","What OpenEmployee can do"), list, exact,
      note("This connection is read-only. An AI employee needs separate permission to use your access."));
  }
  function accountName(info) {
    const identity = node("div","","signin-account");
    const id = node("div","","signin-account");
    const known = info.state === "review" || readerStates.has(info.state);
    const label = info.state !== "reconnect" && known && info.account_label?.trim();
    if (label) identity.append(node("span","Account"), node("bdi",label));
    if (known && info.subject) {
      id.append(node("span","Account ID"), node("bdi",info.subject));
    }
    if (info.tenant) {
      if (identifier(info.tenant)) {
        id.append(node("span",connection.provider === "linear" ? "Workspace ID" : "Organization ID"),
          node("bdi",info.tenant));
      } else identity.append(node("span","Organization"), node("bdi",info.tenant));
    }
    if (known && info.expires_at && Number.isFinite(Date.parse(info.expires_at))) {
      identity.append(node("span","Expires"),node("time",new Date(info.expires_at).toLocaleString()));
    }
    if (identity.childElementCount) body.append(identity);
    if (id.childElementCount) {
      const identifiers = node("details", "", "signin-ids");
      identifiers.open = info.state === "review" || (known && !label);
      identifiers.append(node("summary","Account details"),id);
      body.append(identifiers);
    }
  }
  function cancel(flow) {
    return operation("Cancel sign-in", async () => {
      await send(path + "/cancel", {flow});
      await load(true);
    }, "quiet");
  }
  function pending(flow, href) {
    state("Waiting for sign-in","waiting");
    let link;
    if (href) {
      link = Object.assign(node("a","Continue to " + provider.name,"signin-link"), {
        href, target:"_blank", rel:"noopener noreferrer", referrerPolicy:"no-referrer"
      });
      body.append(note("Continue in a new tab. After signing in, return here to review the account."), link);
    } else {
      body.append(note("Finish signing in on the other tab. If you closed it, cancel this request and start again."));
    }
    body.append(actions(button("Check sign-in",()=>run(()=>load(true)),href ? "secondary" : ""),cancel(flow)));
    if (link) {
      link.focus({preventScroll:true});
      region.scrollIntoView({block:"nearest"});
    }
  }
  function disconnect(info) {
    state("Disconnect account?","warning");
    accountName(info);
    body.append(note("OpenEmployee will stop using this account for this source. To revoke the app itself, use your " +
      provider.name + " account settings."), actions(
      operation("Confirm disconnect", async () => {
        await send("identities/" + info.identity, null, "DELETE");
        if (current()) await manage(connection.id);
      }, "signin-disconnect"),
      button("Keep account",()=>{render(info); title.focus();})));
    title.focus();
  }
  function render(info) {
    if (info.state === "available") {
      state("Not connected","muted");
      accountName(info);
      permissions(info);
      const start = operation("Sign in with " + provider.name, async () => {
        const response = await send(path + "/start", {registration:info.registration});
        if (!current()) return;
        if (!identifier(response.flow)) return unavailable();
        pending(response.flow,destination(provider,info.tenant,response.url));
      }, "");
      const alternate = node("details", "", "signin-manual");
      alternate.append(node("summary","Use a manual credential instead"));
      alternate.ontoggle = () => {
        if (alternate.open && alternate.isConnected) alternate.append(manualAccount({...connection,identity:null}));
        else alternate.querySelector("div")?.remove();
      };
      body.append(actions(start),alternate);
    } else if (info.state === "pending" && identifier(info.flow)) {
      pending(info.flow);
    } else if (info.state === "review" && identifier(info.flow) && info.subject?.trim()) {
      state("Review account","waiting");
      accountName(info);
      permissions(info);
      body.append(actions(operation("Connect this account", async () => {
        await send(path + "/confirm", {flow:info.flow});
        if (current()) await manage(connection.id);
      }, ""),cancel(info.flow)));
    } else if (readerStates.has(info.state) && identifier(info.identity)) {
      const [label,help] = readerStates.get(info.state);
      state(label,info.state === "connected" ? "" : info.state === "reconnect" ? "warning" : "waiting");
      accountName(info);
      if (help) body.append(note(help));
      if (info.state !== "reconnect") permissions(info);
      body.append(actions(button("Disconnect my account",()=>disconnect(info)),
        button("Refresh status",()=>run(()=>load(true)),"quiet")));
    } else unavailable(true);
  }
  load();
}

// This list remains available when an owner stops sharing a collection.
// Only the original verified reader gets the account reference.
export function personalAccounts({node, button, read, send, run, active, results, manage}) {
  const view = node("section", "", "reader-accounts");
  const current = () => active() && view.isConnected;
  const states = new Map([
    ["unshared", ["No longer shared", "You no longer have this source. You can still disconnect your account."]],
    ["expired", ["Expired", "Disconnect before entering a replacement credential."]],
    ...readerStates
  ]);
  const date = text => new Date(text).toLocaleDateString(undefined, {year:"numeric",month:"short",day:"numeric"});
  const title = node("h2", "My connected accounts");
  title.tabIndex = -1;
  const list = node("div");
  const actions = node("div", "", "signin-actions");
  const notice = node("p", "", "signin-note");
  notice.setAttribute("role","status");
  const back = button("Back to sources", () => run(() => manage()));
  view.append(title, node("p", "Review personal accounts used to read company knowledge. Disconnecting here stops local access and private reviews using that account."), notice, list, actions);
  const load = async after => {
    const path = "identities" + (after ? "?after=" + encodeURIComponent(after) : "");
    const page = await read(path);
    if (!current()) return;
    if (!Array.isArray(page?.items) || page.items.some(item =>
      item?.purpose !== "personal_read" || !identifier(item.identity))) {
      list.replaceChildren();
      notice.textContent = "We could not verify the account list. Try again before making changes.";
      actions.replaceChildren(back, button("Try again", () => run(() => load())));
      title.focus();
      return;
    }
    if (!after) list.replaceChildren();
    const entries = page.items.map(item => entry(item));
    list.append(...entries);
    notice.textContent = list.childElementCount ? "" : "You have no connected accounts.";
    actions.replaceChildren(back);
    if (identifier(page.next_after)) actions.prepend(button("Show more accounts",
      () => run(() => load(page.next_after))));
    if (after && entries.length) entries[0].focus();
    else title.focus();
  };
  function entry(info) {
    const row = node("section", "", "source-signin");
    const head = node("div", "", "signin-head");
    const provider = providers.get(info.provider)?.label ||
      info.provider.replaceAll(".", " ").replace(/\b[a-z]/g, letter => letter.toUpperCase());
    const heading = node("h3", info.label || provider);
    const [state,help] = states.get(info.state) || ["Check status",""];
    const badge = node("span", state, "badge");
    if (info.state !== "connected") badge.dataset.tone = info.state === "unshared" ? "muted" : "warning";
    head.append(heading, badge);
    row.setAttribute("aria-label", heading.textContent);
    row.tabIndex = -1;
    const body = node("div", "", "signin-body");
    const facts = node("div", "", "signin-account");
    const method = info.method === "oauth" ? "Provider sign-in" : "Manual credential";
    const detail = (label, value) => facts.append(node("span", label), node("bdi", value));
    if (info.label) detail("Service", provider);
    if (info.account_label) detail("Account", info.account_label);
    detail("Use", "Personal reads");
    detail("Added", date(info.created_at) + " / " + method);
    if (info.consent_until) detail("Consent ends", date(info.consent_until));
    else detail("Access ends", date(info.expires_at));
    if (!info.label) detail("Reference", info.identity.slice(0,8));
    body.append(facts);
    if (help) body.append(node("p", help, "signin-note"));
    if (info.scopes?.length) {
      const exact = node("details");
      exact.append(node("summary","Exact permissions"));
      for (const scope of info.scopes) exact.append(node("code",scope));
      body.append(exact);
    }
    const buttons = node("div","","signin-actions");
    const prompt = node("p","","signin-note");
    function options() {
      prompt.hidden = true;
      buttons.replaceChildren();
      if (identifier(info.connection)) buttons.append(button("Manage source", () => run(() => manage(info.connection))));
      const disconnect = button("Disconnect", () => {
        const confirm = button("Confirm disconnect", () => run(async () => {
          if (!current() || !row.isConnected) return;
          await send("identities/" + info.identity,null,"DELETE");
          if (current()) {
            row.remove();
            await load();
          }
          return "Account disconnected.";
        }), "signin-disconnect");
        prompt.textContent = "Disconnect this account from OpenEmployee? You can withdraw the app's own permission separately in the provider settings.";
        prompt.hidden = false;
        buttons.replaceChildren(button("Keep account", () => { options().focus(); }),confirm);
        buttons.firstChild.focus();
      },"quiet");
      buttons.append(disconnect);
      return disconnect;
    }
    options();
    body.append(prompt, buttons);
    row.append(head, body);
    return row;
  }
  results.replaceChildren(view);
  actions.append(back,button("Try again",()=>run(()=>load())));
  return load();
}
